// Settings → WhatsApp:
// - Start / Stop WAHA Docker container & Python Classifier Webhook (:8765)
// - Pair via live QR Code OR Phone Number Pairing Code
// - Stop / Logout / Remove session
// - Provision & test scoped WAHA MCP App (with Allow/Deny AI send policy)

import { Bridge, type WahaPipelineStatus, type WahaScopes, type WahaState } from "../core/bridge";
import { State } from "../core/state";
import {
  ALL_WA_CATEGORIES,
  WHATSAPP_GREEN,
  effectiveWaThreshold,
  effectiveWaVisibleCategories,
  type WaCategory,
} from "../core/whatsapp-db";
import { h, clear } from "../views/dom";
import { t } from "../i18n/i18n";

const DEFAULT_SCOPES: WahaScopes = {
  read: true,
  send: true,
  control: false,
  setting: false,
  app: false,
  delete: false,
};

function statusDot(color: string): HTMLElement {
  return h("i", { class: "dot", style: `background:${color};flex:0 0 auto` });
}

function wahaStatusColor(s: WahaState | null): string {
  if (!s || !s.containerReachable || s.unauthorized) return "#F4505E";
  switch (s.sessionStatus) {
    case "WORKING":
      return WHATSAPP_GREEN;
    case "SCAN_QR_CODE":
    case "STARTING":
      return "#F5A524";
    default:
      return "#8892A6";
  }
}

function wahaStatusText(s: WahaState | null): string {
  if (!s) return t("Checking WAHA server…");
  if (!s.containerReachable) return t("WAHA Docker offline");
  if (s.unauthorized) return t("Invalid Admin API Key (401/403)");
  if (!s.hasAdminKey) return t("Enter and save your Admin WAHA_API_KEY below");
  switch (s.sessionStatus) {
    case "WORKING":
      return s.me ? t("Connected as {me}", { me: s.me }) : t("Connected (WORKING)");
    case "SCAN_QR_CODE":
      return t("Waiting for QR scan or pairing code");
    case "STARTING":
      return t("Starting WhatsApp session…");
    case "STOPPED":
      return t("Session stopped");
    case "NONE":
      return t("Session \"{session}\" not created yet", { session: s.session });
    case "FAILED":
      return t("Session failed — try restarting or removing");
    default:
      return s.sessionStatus;
  }
}

function showNotice(target: HTMLElement, kind: "ok" | "err" | "warn", text: string) {
  clear(target);
  target.append(h("div", { class: `notice ${kind}`, text }));
}

export function wahaSettingsSections(): HTMLElement[] {
  let state: WahaState | null = null;
  let pipe: WahaPipelineStatus | null = null;
  let filled = false;
  let pollTimer: number | null = null;

  // ── 1. Services (Start / Stop WAHA Docker & Classifier Webhook) ─────────────
  const wahaDot = statusDot("#8892A6");
  const wahaLabel = h("span", { style: "font-size:12.5px;font-weight:500", text: t("Checking…") });
  const hookDot = statusDot("#8892A6");
  const hookLabel = h("span", { style: "font-size:12.5px;font-weight:500", text: t("Checking…") });
  const dbLabel = h("span", { class: "path", text: "—" });
  const serviceNotice = h("div", {});

  const composeInput = h("input", {
    type: "text",
    placeholder: "e:\\destop Assistant\\whatsapp_tool_mcp",
    style: "flex:1",
  }) as HTMLInputElement;

  const dockerStartBtn = h("button", { class: "primary", text: t("Start WAHA") }) as HTMLButtonElement;
  const dockerStopBtn = h("button", { text: t("Stop WAHA") }) as HTMLButtonElement;
  const hookStartBtn = h("button", { class: "primary", text: t("Start Webhook") }) as HTMLButtonElement;
  const hookStopBtn = h("button", { text: t("Stop Webhook") }) as HTMLButtonElement;
  const refreshBtn = h("button", { text: t("Refresh") }) as HTMLButtonElement;

  // ── 2. Session Pairing (QR Code + Phone Number Pairing Code) ────────────────
  const qrBox = h("div", { style: "display:flex;flex-direction:column;gap:8px" });
  const pairingNotice = h("div", {});
  const pairingCodeBox = h("div", {});
  const phoneInput = h("input", {
    type: "text",
    placeholder: "919876543210 (country code + number)",
    style: "flex:1;max-width:260px",
  }) as HTMLInputElement;
  const pairCodeBtn = h("button", { text: t("Get Pairing Code") }) as HTMLButtonElement;
  const startSessBtn = h("button", { class: "primary", text: t("Start / Pair Session") }) as HTMLButtonElement;
  const stopSessBtn = h("button", { text: t("Stop Session") }) as HTMLButtonElement;
  const logoutSessBtn = h("button", { text: t("Logout / Unlink") }) as HTMLButtonElement;
  const removeSessBtn = h("button", { class: "danger", text: t("Remove Session") }) as HTMLButtonElement;

  // ── 3. Connection Config ────────────────────────────────────────────────────
  const urlInput = h("input", { type: "text", placeholder: "http://localhost:3000", style: "flex:1" }) as HTMLInputElement;
  const sessInput = h("input", { type: "text", placeholder: "default", style: "width:140px" }) as HTMLInputElement;
  const keyInput = h("input", { type: "password", placeholder: t("WAHA_API_KEY (leave blank to keep saved)"), style: "flex:1" }) as HTMLInputElement;
  const hookUrlInput = h("input", { type: "text", placeholder: "http://host.docker.internal:8765/webhook/waha", style: "flex:1" }) as HTMLInputElement;
  const dbPathInput = h("input", { type: "text", placeholder: "e:\\destop Assistant\\whatsapp_message_classifier\\data\\whatsapp.db", style: "flex:1" }) as HTMLInputElement;
  const saveCfgBtn = h("button", { class: "primary", text: t("Save Config") }) as HTMLButtonElement;
  const cfgNotice = h("div", {});

  // ── 4. AI Access & MCP App ──────────────────────────────────────────────────
  const mcpDot = statusDot("#8892A6");
  const mcpLabel = h("span", { style: "font-size:12.5px", text: t("Not tested") });
  const mcpNotice = h("div", {});
  const syncHookBtn = h("button", { text: t("Sync Webhook") }) as HTMLButtonElement;
  const provisionBtn = h("button", { class: "primary", text: t("Register MCP App") }) as HTMLButtonElement;
  const testMcpBtn = h("button", { text: t("Test MCP") }) as HTMLButtonElement;
  const revokeMcpBtn = h("button", { class: "danger", text: t("Revoke MCP") }) as HTMLButtonElement;

  function renderQr() {
    clear(qrBox);
    if (!state?.containerReachable || !state.hasAdminKey) {
      qrBox.append(h("div", { class: "hint", text: t("Start WAHA and save your Admin API key above, then click Start / Pair Session.") }));
      return;
    }
    if (state.sessionStatus === "WORKING") {
      qrBox.append(h("div", { class: "notice ok", text: state.me ? t("WhatsApp is linked as {me}.", { me: state.me }) : t("WhatsApp session is active.") }));
      return;
    }
    if (state.qrDataUrl) {
      const img = h("img", {
        src: state.qrDataUrl,
        alt: "WhatsApp QR code",
        style: "width:200px;height:200px;border-radius:10px;background:#fff;padding:8px;align-self:flex-start",
      });
      qrBox.append(
        h("div", { class: "hint", text: t("Open WhatsApp on your phone → Linked Devices → Link a Device, and scan:") }),
        img,
      );
      return;
    }
    qrBox.append(h("div", { class: "hint", text: t("No QR code yet. Click Start / Pair Session to generate a QR code, or request a pairing code with your phone number.") }));
  }

  function paint() {
    wahaDot.style.background = wahaStatusColor(state);
    wahaLabel.textContent = wahaStatusText(state);
    hookDot.style.background = pipe?.classifierReachable ? WHATSAPP_GREEN : "#F4505E";
    hookLabel.textContent = pipe?.classifierReachable
      ? t("Webhook listening ({url})", { url: pipe.classifierUrl })
      : t("Webhook offline ({detail})", { detail: pipe?.classifierDetail ?? "—" });
    dbLabel.textContent = pipe
      ? (pipe.dbExists ? `${pipe.dbPath} (${pipe.totalMessages} msgs, ${pipe.unreadMessages} unread)` : `${pipe.dbPath} (missing)`)
      : "—";

    mcpDot.style.background = pipe?.mcpReachable ? WHATSAPP_GREEN : state?.hasMcpKey ? "#F5A524" : "#8892A6";
    mcpLabel.textContent = pipe?.mcpReachable
      ? t("MCP reachable ({id})", { id: state?.mcpAppId ?? "app_mcp" })
      : state?.hasMcpKey
        ? t("MCP key saved — click Test MCP")
        : t("MCP app not registered yet");

    if (state && !filled) {
      filled = true;
      urlInput.value = state.url || "http://localhost:3000";
      sessInput.value = state.session || "default";
      composeInput.value = state.composeDir || "e:\\destop Assistant\\whatsapp_tool_mcp";
      hookUrlInput.value = state.webhookUrl || "http://host.docker.internal:8765/webhook/waha";
      dbPathInput.value = state.dbPath || "e:\\destop Assistant\\whatsapp_message_classifier\\data\\whatsapp.db";
    }
    renderQr();
    schedulePoll();
  }

  function schedulePoll() {
    if (pollTimer != null) {
      window.clearTimeout(pollTimer);
      pollTimer = null;
    }
    if (state?.sessionStatus === "SCAN_QR_CODE" || state?.sessionStatus === "STARTING") {
      pollTimer = window.setTimeout(() => void refreshAll(), 3500);
    }
  }

  async function refreshAll() {
    const [st, pl] = await Promise.all([Bridge.wahaGetState(), Bridge.wahaPipelineStatus()]);
    if (st) state = st;
    if (pl) pipe = pl;
    paint();
  }

  async function runAction(btn: HTMLButtonElement, notice: HTMLElement, fn: () => Promise<string>) {
    btn.disabled = true;
    try {
      const msg = await fn();
      showNotice(notice, "ok", msg);
    } catch (err) {
      showNotice(notice, "err", String(err).replace(/^Error:\s*/, ""));
    } finally {
      btn.disabled = false;
    }
  }

  // Wire buttons
  refreshBtn.addEventListener("click", () => void refreshAll());

  dockerStartBtn.addEventListener("click", () =>
    void runAction(dockerStartBtn, serviceNotice, async () => {
      state = await Bridge.wahaDockerComposeUp(composeInput.value.trim());
      pipe = await Bridge.wahaPipelineStatus();
      paint();
      return t("WAHA Docker container started.");
    }),
  );

  dockerStopBtn.addEventListener("click", () =>
    void runAction(dockerStopBtn, serviceNotice, async () => {
      state = await Bridge.wahaDockerComposeDown(composeInput.value.trim());
      pipe = await Bridge.wahaPipelineStatus();
      paint();
      return t("WAHA Docker container stopped.");
    }),
  );

  hookStartBtn.addEventListener("click", () =>
    void runAction(hookStartBtn, serviceNotice, async () => {
      pipe = await Bridge.wahaWebhookStart(composeInput.value.trim());
      paint();
      return pipe.classifierReachable ? t("Classifier webhook started.") : t("Webhook launched (still starting up — click Refresh).");
    }),
  );

  hookStopBtn.addEventListener("click", () =>
    void runAction(hookStopBtn, serviceNotice, async () => {
      pipe = await Bridge.wahaWebhookStop();
      paint();
      return t("Classifier webhook stopped.");
    }),
  );

  startSessBtn.addEventListener("click", () =>
    void runAction(startSessBtn, pairingNotice, async () => {
      state = await Bridge.wahaStartSession();
      paint();
      return t("Session started ({status}).", { status: state.sessionStatus });
    }),
  );

  stopSessBtn.addEventListener("click", () =>
    void runAction(stopSessBtn, pairingNotice, async () => {
      state = await Bridge.wahaStopSession(false);
      paint();
      return t("Session stopped.");
    }),
  );

  logoutSessBtn.addEventListener("click", () =>
    void runAction(logoutSessBtn, pairingNotice, async () => {
      state = await Bridge.wahaStopSession(true);
      paint();
      return t("Logged out / unlinked from WhatsApp.");
    }),
  );

  removeSessBtn.addEventListener("click", () =>
    void runAction(removeSessBtn, pairingNotice, async () => {
      state = await Bridge.wahaRemoveSession();
      paint();
      return t("Session removed from WAHA.");
    }),
  );

  pairCodeBtn.addEventListener("click", () =>
    void runAction(pairCodeBtn, pairingNotice, async () => {
      const code = await Bridge.wahaRequestPairingCode(phoneInput.value.trim());
      clear(pairingCodeBox);
      pairingCodeBox.append(
        h("div", {
          class: "notice ok",
          style: "font-family:monospace;font-size:18px;letter-spacing:2px;font-weight:700",
          text: code,
        }),
      );
      return t("Enter this code on your phone: WhatsApp → Linked Devices → Link with phone number.");
    }),
  );

  saveCfgBtn.addEventListener("click", () =>
    void runAction(saveCfgBtn, cfgNotice, async () => {
      const typedKey = keyInput.value.trim();
      state = await Bridge.wahaSaveConfig({
        url: urlInput.value.trim() || "http://localhost:3000",
        session: sessInput.value.trim() || "default",
        composeDir: composeInput.value.trim(),
        allowRemoteHttp: false,
        scopes: state?.scopes ?? DEFAULT_SCOPES,
        adminApiKey: typedKey ? typedKey : null,
        dbPath: dbPathInput.value.trim() || undefined,
        webhookUrl: hookUrlInput.value.trim() || undefined,
      });
      keyInput.value = "";
      pipe = await Bridge.wahaPipelineStatus();
      paint();
      return t("WhatsApp configuration saved.");
    }),
  );

  syncHookBtn.addEventListener("click", () =>
    void runAction(syncHookBtn, mcpNotice, async () => Bridge.wahaSyncWebhook()),
  );

  provisionBtn.addEventListener("click", () =>
    void runAction(provisionBtn, mcpNotice, async () => {
      state = await Bridge.wahaProvisionMcpApp(DEFAULT_SCOPES);
      pipe = await Bridge.wahaPipelineStatus();
      paint();
      return t("MCP App registered and scoped key saved to OS keyring.");
    }),
  );

  testMcpBtn.addEventListener("click", () =>
    void runAction(testMcpBtn, mcpNotice, async () => {
      const res = await Bridge.wahaTestMcp();
      pipe = await Bridge.wahaPipelineStatus();
      paint();
      if (!res.ok) throw new Error(res.detail);
      return res.detail;
    }),
  );

  revokeMcpBtn.addEventListener("click", () =>
    void runAction(revokeMcpBtn, mcpNotice, async () => {
      state = await Bridge.wahaRevokeMcpApp();
      paint();
      return t("MCP App revoked.");
    }),
  );

  // Initial load
  void refreshAll();

  const secServices = h(
    "section",
    { "data-anchor": "whatsapp-services" },
    h("h2", {}, statusDot(WHATSAPP_GREEN), h("span", { text: t("WhatsApp Services") })),
    h("div", { class: "row" }, wahaDot, wahaLabel),
    h("div", { class: "row" }, hookDot, hookLabel),
    h("div", { class: "row" }, h("label", { text: "whatsapp.db" }), dbLabel),
    h("div", { class: "row" }, h("label", { text: t("Compose folder") }), composeInput),
    h("div", { class: "row" }, dockerStartBtn, dockerStopBtn, hookStartBtn, hookStopBtn, refreshBtn),
    serviceNotice,
  );

  const secPair = h(
    "section",
    { "data-anchor": "whatsapp-pairing" },
    h("h2", {}, h("span", { text: t("Link / Pair Session") })),
    h("div", { class: "row" }, startSessBtn, stopSessBtn, logoutSessBtn, removeSessBtn),
    qrBox,
    h("div", { class: "row" }, h("label", { text: t("Phone pairing") }), phoneInput, pairCodeBtn),
    pairingCodeBox,
    pairingNotice,
  );

  const secConfig = h(
    "section",
    { "data-anchor": "whatsapp-config" },
    h("h2", {}, h("span", { text: t("Connection Config") })),
    h("div", { class: "row" }, h("label", { text: t("WAHA URL") }), urlInput),
    h("div", { class: "row" }, h("label", { text: t("Session name") }), sessInput),
    h("div", { class: "row" }, h("label", { text: t("Admin API Key") }), keyInput),
    h("div", { class: "row" }, h("label", { text: t("Webhook URL") }), hookUrlInput),
    h("div", { class: "row" }, h("label", { text: t("SQLite DB") }), dbPathInput),
    h("div", { class: "row" }, saveCfgBtn),
    cfgNotice,
  );

  // ── 5. Classifier Personalizer & Visible Categories ─────────────────────────
  const classifierNotice = h("div", {});
  let currentThreshold = effectiveWaThreshold(State.settings.waConfidenceThreshold);
  let visibleCats = new Set<WaCategory>(effectiveWaVisibleCategories(State.settings.waVisibleCategories));

  const thresholdValue = h("span", {
    style: "font:600 12px var(--font);color:#F5A524;min-width:38px;text-align:right;font-variant-numeric:tabular-nums",
    text: `${Math.round(currentThreshold * 100)}%`,
  });

  const thresholdSlider = h("input", {
    type: "range",
    min: "30",
    max: "95",
    step: "5",
    value: String(Math.round(currentThreshold * 100)),
    style: "flex:1;max-width:220px;accent-color:#F5A524",
  }) as HTMLInputElement;

  const saveClassifierPrefs = async (syncThreshold = false) => {
    const ordered = ALL_WA_CATEGORIES.filter((c) => visibleCats.has(c));
    State.settings.waConfidenceThreshold = currentThreshold;
    State.settings.waVisibleCategories = ordered.length > 0 ? ordered : [...ALL_WA_CATEGORIES];
    State.notify();
    await Bridge.saveSettings(State.settings);
    if (syncThreshold) {
      const synced = await Bridge.wahaSyncClassifierThreshold(currentThreshold);
      showNotice(
        classifierNotice,
        "ok",
        synced
          ? t("Saved ({pct}%) and synced to classifier webhook.", { pct: Math.round(currentThreshold * 100) })
          : t("Saved ({pct}%). Start the webhook to sync live classification.", { pct: Math.round(currentThreshold * 100) }),
      );
    }
  };

  thresholdSlider.addEventListener("input", () => {
    const pct = Number(thresholdSlider.value);
    currentThreshold = Math.round(pct) / 100;
    thresholdValue.textContent = `${pct}%`;
  });
  thresholdSlider.addEventListener("change", () => {
    void saveClassifierPrefs(true);
  });

  const catMeta: { id: WaCategory; label: string; color?: string }[] = [
    { id: "all", label: "All" },
    { id: "attention", label: "Work", color: "#F5A524" },
    { id: "free", label: "Friends", color: "#25D366" },
    { id: "spam", label: "Spam", color: "#F4505E" },
  ];

  const catRow = h("div", { class: "row", style: "flex-wrap:wrap;gap:8px" });
  const renderCatToggles = () => {
    clear(catRow);
    for (const cat of catMeta) {
      const active = visibleCats.has(cat.id);
      const btn = h(
        "button",
        {
          type: "button",
          style: [
            "display:inline-flex;align-items:center;gap:6px;padding:4px 10px;border-radius:999px;font-size:12px;cursor:pointer",
            active
              ? "background:rgba(37,211,102,0.18);border:1px solid rgba(37,211,102,0.55);color:#fff"
              : "background:rgba(255,255,255,0.04);border:1px solid rgba(255,255,255,0.12);color:#8e939c",
          ].join(";"),
          onclick: () => {
            if (visibleCats.has(cat.id)) {
              if (visibleCats.size <= 1) {
                showNotice(classifierNotice, "warn", t("Keep at least one category visible."));
                return;
              }
              visibleCats.delete(cat.id);
            } else {
              visibleCats.add(cat.id);
            }
            renderCatToggles();
            void saveClassifierPrefs(false);
            showNotice(classifierNotice, "ok", t("Updated visible categories in the WhatsApp Island."));
          },
        },
        cat.color ? statusDot(cat.color) : null,
        h("span", { text: cat.label }),
        h("span", { style: "font-size:10px;opacity:0.8", text: active ? "✓" : "+" }),
      );
      catRow.append(btn);
    }
  };
  renderCatToggles();

  const secClassifier = h(
    "section",
    { "data-anchor": "whatsapp-classifier" },
    h("h2", {}, statusDot("#F5A524"), h("span", { text: t("Classifier & Display") })),
    h("div", {
      class: "hint",
      text: t("Messages with confidence below the threshold show a Review badge in the Island. Click the badge to classify them (Work / Friends / Spam) and teach the model."),
    }),
    h("div", { class: "row" }, h("label", { text: t("Confidence threshold") }), thresholdSlider, thresholdValue),
    h("div", { class: "row" }, h("label", { text: t("Visible Island tabs") }), catRow),
    classifierNotice,
  );

  const secAi = h(
    "section",
    { "data-anchor": "whatsapp-ai" },
    h("h2", {}, mcpDot, h("span", { text: t("AI Access & MCP App") })),
    h("div", { class: "hint", text: t("Built-in Pepper Chat uses your classified SQLite DB for reading/search and WAHA MCP for actions. Sending any AI-drafted WhatsApp message always requires Allow/Deny approval in the Island.") }),
    h("div", { class: "row" }, mcpLabel),
    h("div", { class: "row" }, provisionBtn, testMcpBtn, syncHookBtn, revokeMcpBtn),
    mcpNotice,
  );

  return [secServices, secClassifier, secPair, secConfig, secAi];
}
