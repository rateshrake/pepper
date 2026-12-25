// Browser-only Tauri mock for `npm run dev` previews (`dev/island-preview.html` & `dev/hub-preview.html`).
// Not shipped in the production desktop bundle.

const listeners = new Map<string, Set<(e: unknown) => void>>();

const defaultAnswers: Record<string, unknown> = {
  boot: {
    version: "0.5.9",
    cursorPoll: true,
    hookPath: "C:\\Users\\demo\\AppData\\Local\\Coucou\\bin\\coucou-hook.exe",
    screen: { x: 0, y: 0, width: 1920, height: 1080, scale: 1 },
    settings: {
      soundEnabled: true,
      soundVolume: 0.1,
      openOnHover: true,
      alertsFromAllPills: true,
      showClock: false,
      closedIsland: "mochi",
      autoCloseInterval: 15,
      absenceInterval: 180,
      screen: "primary",
      autostart: false,
      hooksInstalled: true,
      language: "en",
      mainPill: "integration_claude",
      activeIntegrations: ["agent_antigravity", "agent_codex"],
      pillColors: {},
      mochiOutfit: "auto",
      shortcuts: {},
    },
  },
  hub_shown: true,
  fit_zoom: false,
  hooks_status: {
    installed: true,
    planRelayInstalled: false,
    settingsPath: "C:\\Users\\demo\\.claude\\settings.json",
    hookPath: "C:\\Users\\demo\\AppData\\Local\\Coucou\\bin\\coucou-hook.exe",
    hookReady: true,
  },
  agent_hooks_list: [
    {
      id: "codex",
      name: "Codex",
      installed: true,
      path: "C:\\Users\\demo\\.codex\\hooks.json",
      hookReady: true,
      approvals: true,
      note: "Restart Codex to pick the hooks up.",
    },
    {
      id: "copilot",
      name: "GitHub Copilot CLI",
      installed: false,
      path: "C:\\Users\\demo\\.copilot\\hooks\\coucou.json",
      hookReady: true,
      approvals: true,
      note: "Start a new Copilot CLI session.",
    },
    {
      id: "gemini",
      name: "Gemini CLI",
      installed: false,
      path: "C:\\Users\\demo\\.gemini\\settings.json",
      hookReady: true,
      approvals: false,
      note: "Start a new Gemini CLI session.",
    },
    {
      id: "antigravity",
      name: "Antigravity",
      installed: true,
      path: "C:\\Users\\demo\\.gemini\\config\\hooks.json",
      hookReady: true,
      approvals: false,
      note: "Start a new Antigravity conversation.",
    },
    {
      id: "cursor",
      name: "Cursor Agent",
      installed: false,
      path: "C:\\Users\\demo\\.cursor\\hooks.json",
      hookReady: true,
      approvals: false,
      note: "Restart Cursor.",
    },
  ],
  agent_hooks_status: {
    integration_claude: true,
    agent_antigravity: true,
    agent_codex: true,
    agent_cursor: false,
    agent_gemini: false,
    agent_copilot: false,
  },
  agy_approvals_status: { enabled: true, hooksReady: true },
  shortcuts_status: { actions: [], blocked: null, command: "coucou --shortcut" },
  list_monitors: [{ key: "primary", label: "Main display (1920×1080)" }],
  custom_sounds: [],
  desktop_mochi_info: { mode: "off", onDesktop: false },
};

const customAnswers = (window as unknown as { __answers?: Record<string, unknown> }).__answers ?? {};
const answers: Record<string, unknown> = { ...defaultAnswers, ...customAnswers };

let nextCbId = 1;
const callbacks = new Map<number, (event: unknown) => void>();

(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {
  transformCallback: (fn: (event: unknown) => void) => {
    const id = nextCbId++;
    callbacks.set(id, fn);
    return id;
  },
  unregisterCallback: (id: number) => callbacks.delete(id),
  convertFileSrc: (path: string) => path,
  metadata: {
    currentWindow: { label: "island" },
    currentWebview: { label: "island" },
  },
  invoke: async (cmd: string, args?: Record<string, unknown>) => {
    if (cmd === "plugin:event|listen") {
      const eventName = String(args?.event ?? "");
      const handlerId = Number(args?.handler ?? 0);
      const cb = callbacks.get(handlerId);
      if (cb) {
        let set = listeners.get(eventName);
        if (!set) {
          set = new Set();
          listeners.set(eventName, set);
        }
        set.add((payload) => cb({ event: eventName, id: handlerId, payload }));
      }
      return handlerId;
    }
    if (cmd === "plugin:event|unlisten") return null;
    if (cmd === "open_settings_window") {
      const page = typeof args?.page === "string" ? `?page=${encodeURIComponent(args.page)}` : "";
      window.open(`/dev/hub-preview.html${page}`, "_blank");
      return null;
    }
    if (cmd === "approval_decision" || cmd === "approval_answer" || cmd === "approval_decline") {
      console.log(`[mock] ${cmd}`, args);
      return null;
    }
    if (cmd in answers) return structuredClone(answers[cmd]);
    return null;
  },
};

(window as unknown as { __emit: (name: string, payload: unknown) => void }).__emit = (name, payload) => {
  const set = listeners.get(name);
  if (!set) return;
  for (const fn of set) fn(payload);
};
