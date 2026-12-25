// Tool pill status reader — checks coding-agent hook status and live WhatsApp SQLite updates.

import { Bridge, onEvent } from "../core/bridge";
import { availablePills } from "../core/pills";
import { State } from "../core/state";
import { Sound } from "../core/sound";
import { WHATSAPP_PILL_ID, WhatsAppDb, type ClassifiedMessage } from "../core/whatsapp-db";
import type { Island } from "./island";

let lastWaAnnounce = -Infinity;

export async function refreshWhatsAppDb() {
  const snap = await Bridge.wahaDbDashboard(WhatsAppDb.filter, WhatsAppDb.unreadOnly, undefined, 40, true);
  if (!snap) return;
  WhatsAppDb.snapshot = snap;
  const prev = State.integrations[WHATSAPP_PILL_ID] ?? { data: {}, error: null, loaded: false, configured: false };
  State.integrations[WHATSAPP_PILL_ID] = {
    ...prev,
    loaded: true,
    configured: snap.dbExists,
    data: {
      unread: snap.stats.unreadMessages,
      attention: snap.stats.attentionUnread,
      total: snap.stats.totalMessages,
    },
  };
  const task = State.tasks.find((t) => t.id === WHATSAPP_PILL_ID);
  if (task) {
    if (snap.stats.unreadMessages > 0 && State.focusId !== WHATSAPP_PILL_ID) {
      task.pillBadge = "approval";
    } else if (snap.stats.unreadMessages === 0 && task.pillBadge === "approval") {
      task.pillBadge = null;
    }
  }
  State.notify();
}

export function registerIntegrationHandlers(island: Island) {
  void refreshConfigured();
  void refreshWhatsAppDb();
  void onEvent<void>("waha-db-updated", () => {
    void refreshWhatsAppDb();
  });
  void onEvent<ClassifiedMessage>("waha-new-message", () => {
    void refreshWhatsAppDb();
    if (!State.paused) {
      const now = performance.now();
      if (now - lastWaAnnounce > 4_000) {
        lastWaAnnounce = now;
        island.emote("happy");
        Sound.play("pop");
      }
      island.reveal();
    }
  });
}

export async function refreshConfigured() {
  const hooks = (await Bridge.agentHooksStatus()) ?? null;
  for (const def of availablePills(State.os)) {
    let configured: boolean;
    switch (def.connect.kind) {
      case "hooks":
        configured = hooks?.[def.id] ??
          (def.id === "integration_claude" ? State.settings.hooksInstalled : false);
        break;
      case "none":
        configured = def.id === WHATSAPP_PILL_ID
          ? (WhatsAppDb.snapshot?.dbExists ?? true)
          : true;
        break;
    }
    const info = State.integrations[def.id] ?? { data: {}, error: null, loaded: false, configured: false };
    State.integrations[def.id] = { ...info, configured };
  }
  State.notify();
}

export async function refreshHookPills() {
  const hooks = await Bridge.agentHooksStatus();
  if (!hooks) return;
  for (const [id, present] of Object.entries(hooks)) {
    const info = State.integrations[id] ?? { data: {}, error: null, loaded: false, configured: false };
    State.integrations[id] = { ...info, configured: present };
  }
  State.notify();
}
