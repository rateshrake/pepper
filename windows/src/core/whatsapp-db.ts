// Live classified WhatsApp SQLite snapshot (waha_db.rs).
// Mirrors whatsapp_message_classifier/data/whatsapp.db categories:
// work / review -> attention, friends -> free, spam -> spam.

export const WHATSAPP_PILL_ID = "integration_whatsapp";
export const WHATSAPP_GREEN = "#25D366";

export type WaCategory = "all" | "attention" | "free" | "spam";

export interface ClassifiedMessage {
  id: number;
  waMessageId: string;
  waChatId: string;
  chatName: string;
  chatType: string;
  whatsappSenderId: string;
  displayName: string;
  messageText: string;
  messageType: string;
  predictedLabel: string;
  uiCategory: "attention" | "free" | "spam" | string;
  confidence: number | null;
  isRead: boolean;
  readAt: string | null;
  isArchived: boolean;
  createdAt: string;
  replyCount: number;
}

export interface WaDashboardStats {
  totalMessages: number;
  unreadMessages: number;
  messagesReplied: number;
  attentionUnread: number;
  freeUnread: number;
  spamUnread: number;
  unreadByLabel: Record<string, number>;
}

export interface WahaDbSnapshot {
  dbExists: boolean;
  dbPath: string;
  stats: WaDashboardStats;
  messages: ClassifiedMessage[];
}

export interface WaReplyResult {
  ok: boolean;
  replyId: number;
  sendStatus: string;
  waMessageId: string | null;
  error: string | null;
}

export interface WaChatThreadItem {
  id: string;
  messageId: number;
  direction: "in" | "out" | string;
  senderName: string;
  text: string;
  createdAt: string;
  isRead: boolean;
  sendStatus: string | null;
}

export const EMPTY_STATS: WaDashboardStats = {
  totalMessages: 0,
  unreadMessages: 0,
  messagesReplied: 0,
  attentionUnread: 0,
  freeUnread: 0,
  spamUnread: 0,
  unreadByLabel: {},
};

export const WhatsAppDb = {
  snapshot: null as WahaDbSnapshot | null,
  filter: "all" as WaCategory,
  unreadOnly: false,
};

export const DEFAULT_WA_THRESHOLD = 0.7;
export const ALL_WA_CATEGORIES: WaCategory[] = ["all", "attention", "free", "spam"];

export function effectiveWaThreshold(value?: number): number {
  if (typeof value !== "number" || !Number.isFinite(value)) return DEFAULT_WA_THRESHOLD;
  return Math.max(0.3, Math.min(0.95, Math.round(value * 100) / 100));
}

export function effectiveWaVisibleCategories(list?: string[]): WaCategory[] {
  if (!Array.isArray(list) || list.length === 0) return [...ALL_WA_CATEGORIES];
  const allowed = new Set<WaCategory>(ALL_WA_CATEGORIES);
  const filtered = list.filter((c): c is WaCategory => allowed.has(c as WaCategory));
  return filtered.length > 0 ? filtered : [...ALL_WA_CATEGORIES];
}

export function needsManualReview(msg: ClassifiedMessage, threshold: number): boolean {
  if (msg.predictedLabel.toLowerCase() === "review") return true;
  if (msg.confidence != null && msg.confidence < threshold) return true;
  return false;
}

export function categoryColor(cat: string): string {
  switch (cat) {
    case "attention":
      return "#F5A524";
    case "free":
      return "#25D366";
    case "spam":
      return "#F4505E";
    default:
      return "#8E939C";
  }
}

export function isTodayLocal(iso: string): boolean {
  const ms = Date.parse(iso);
  if (!Number.isFinite(ms)) return false;
  const d = new Date(ms);
  const now = new Date();
  return (
    d.getFullYear() === now.getFullYear() &&
    d.getMonth() === now.getMonth() &&
    d.getDate() === now.getDate()
  );
}

export function isUnreadOrToday(msg: ClassifiedMessage): boolean {
  return !msg.isRead || isTodayLocal(msg.createdAt);
}

export function shortAge(iso: string): string {
  const ms = Date.parse(iso);
  if (!Number.isFinite(ms)) return "";
  const mins = Math.max(0, Math.floor((Date.now() - ms) / 60_000));
  if (mins < 1) return "now";
  if (mins < 60) return `${mins}m`;
  const hrs = Math.floor(mins / 60);
  if (hrs < 24) return `${hrs}h`;
  return `${Math.floor(hrs / 24)}d`;
}
