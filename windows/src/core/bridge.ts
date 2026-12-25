// Thin wrapper over Tauri commands and events.
// Every call is a safe no-op when opened in a plain browser (`npm run dev`),
// allowing rapid frontend development with dev/tauri-mock.ts.

import { invoke } from "@tauri-apps/api/core";
import { emitTo, listen } from "@tauri-apps/api/event";
import type { Settings } from "./state";
import type { WaChatThreadItem, WahaDbSnapshot, WaReplyResult } from "./whatsapp-db";

export const IS_TAURI =
  typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T | null> {
  if (!IS_TAURI) return null;
  try {
    return await invoke<T>(cmd, args);
  } catch (err) {
    console.error(`[pepper] ${cmd} failed`, err);
    return null;
  }
}

async function callOrThrow<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  if (!IS_TAURI) throw new Error("not running inside desktop app");
  return invoke<T>(cmd, args);
}

export interface BootInfo {
  settings: Settings;
  screen: { x: number; y: number; width: number; height: number; scale: number };
  version: string;
  hookPath: string;
  cursorPoll: boolean;
}

export interface HookStatus {
  installed: boolean;
  planRelayInstalled: boolean;
  settingsPath: string;
  hookPath: string;
  hookReady: boolean;
}

export interface AgyApprovalsStatus {
  enabled: boolean;
  hooksReady: boolean;
}

export interface AgentHookStatus {
  id: string;
  name: string;
  installed: boolean;
  path: string;
  hookReady: boolean;
  approvals: boolean;
  note: string;
}

export interface AgentHookPlan {
  diff: string;
  backup: string;
  path: string;
  fingerprint: string;
}

export interface HookPreview {
  diff: string;
  backup: string;
  settingsPath: string;
  fingerprint: string;
}

export type ShortcutStatus =
  | "active" | "off" | "inUse" | "duplicate" | "invalid"
  | "typesCharacter" | "unsupported" | "notPorted"
  | "pending" | "refused";

export interface ShortcutsReport {
  actions: { id: string; status: ShortcutStatus; typed?: string; trigger?: string }[];
  blocked: string | null;
  command: string;
  portal?: "pending" | "active" | null;
}

export type DesktopMode = "poll" | "window" | "layer" | "off";

export interface DesktopInfo {
  mode: DesktopMode;
  onDesktop: boolean;
}

export interface WahaScopes {
  read: boolean;
  send: boolean;
  control: boolean;
  setting: boolean;
  app: boolean;
  delete: boolean;
}

export interface WahaState {
  url: string;
  session: string;
  composeDir: string;
  allowRemoteHttp: boolean;
  isLocalUrl: boolean;
  scopes: WahaScopes;
  webhookUrl: string;
  classifierUrl: string;
  dbPath: string;
  effectiveDbPath: string;
  hasAdminKey: boolean;
  hasMcpKey: boolean;
  maskedMcpKey: string | null;
  containerReachable: boolean;
  unauthorized: boolean;
  sessionStatus: string;
  me: string | null;
  qrDataUrl: string | null;
  mcpAppId: string | null;
  mcpAppEnabled: boolean;
  error: string | null;
}

export interface SaveWahaConfig {
  url: string;
  session: string;
  composeDir: string;
  allowRemoteHttp: boolean;
  scopes: WahaScopes;
  adminApiKey?: string | null;
  webhookUrl?: string;
  classifierUrl?: string;
  dbPath?: string;
}

export interface WahaPipelineStatus {
  classifierReachable: boolean;
  classifierUrl: string;
  classifierDetail: string;
  dbExists: boolean;
  dbPath: string;
  totalMessages: number;
  unreadMessages: number;
  wahaReachable: boolean;
  mcpReachable: boolean;
}

export interface WahaMcpTestResult {
  ok: boolean;
  serverName: string | null;
  serverVersion: string | null;
  detail: string;
}

export type MusicCommand =
  | { action: "play" }
  | { action: "pause" }
  | { action: "toggle" }
  | { action: "next" }
  | { action: "prev" }
  | { action: "setVolume"; volume: number }
  | { action: "toggleMute" }
  | { action: "playTrack"; id?: string; query?: string }
  | { action: "search"; query: string; requestId?: string }
  | { action: "setSurround8d"; enabled: boolean }
  | { action: "toggleSurround8d" }
  | { action: "getState" };

export interface MusicTrackSummary {
  id: string;
  title: string;
  artist: string;
  album: string;
  duration: number;
}

export interface MusicState {
  isPlaying: boolean;
  volume: number;
  isMuted: boolean;
  isShuffle: boolean;
  repeatMode: "off" | "all" | "one";
  surround8d: boolean;
  currentTime: number;
  duration: number;
  currentTrack: MusicTrackSummary | null;
  queueLength: number;
  libraryCount: number;
}

export interface VoiceModelInfo {
  id: string;
  label: string;
  sizeMb: number;
  bundled: boolean;
}

export interface VoiceStatus {
  enabled: boolean;
  state: VoicePhase;
  model: string;
  modelLoaded: boolean;
  reason: string | null;
  modelsReady: boolean;
  personalized?: boolean;
}

export type VoicePhase = "off" | "armed" | "listening" | "transcribing" | "error";

export type VoiceFlowVisual = "off" | "expanding" | "listening" | "transcribing";

export interface VoiceProfileStatus {
  personalized: boolean;
  wakeCalls: string[];
  sampleCount: number;
  consistency: number;
  updatedAtMs: number;
  learnedBpeCount: number;
}

export type VoiceEnrollStatus =
  | "waiting"
  | "capturing"
  | "analyzing"
  | "accepted"
  | "rejected"
  | "saved"
  | "cancelled"
  | "error";

export interface VoiceEnrollEvent {
  status: VoiceEnrollStatus;
  step: number;
  accepted: number;
  minSamples: number;
  targetSamples: number;
  callLabel: string;
  prompt: string;
  message: string | null;
  detectedText: string | null;
  canFinish: boolean;
  consistency: number;
}

export interface VoiceStateEvent {
  state: VoicePhase;
  model: string;
  reason: string | null;
  loaded: boolean;
}

export interface VoiceCaptionEvent {
  id: number;
  text: string;
  final: boolean;
  audioMs: number;
  decodeMs: number;
  model: string;
}

export interface VoiceLevelEvent {
  rms: number;
}

export interface ParsedToolCall {
  name: string;
  arguments: Record<string, unknown>;
}

export interface ToolExecResult {
  tool: string;
  ok: boolean;
  summary: string;
  requiresApproval: boolean;
}

export interface SlmPendingApproval {
  call: ParsedToolCall;
  summary: string;
}

export interface VoiceSlmEvent {
  captionId: number;
  phase: "thinking" | "done" | "error";
  activeWindow: string;
  backend: string;
  rawOutput: string;
  toolCalls: ParsedToolCall[];
  assistantReply: string | null;
  latencyMs: number;
  autoExecuted: boolean;
  execResults: ToolExecResult[];
  pendingApprovals: SlmPendingApproval[];
  error: string | null;
}

export interface SlmStatus {
  running: boolean;
  backend: string;
  ggufReady: boolean;
  safetensorsReady: boolean;
  llamaServerReady: boolean;
  endpoint: string;
  detail: string;
}

export interface UniversalMcpStatus {
  browserCdpOpen: boolean;
  browserMcpReachable: boolean;
  browserMcpUrl: string;
  desktopGuiMcpReachable: boolean;
  desktopGuiMcpUrl: string;
  workspaceRoot: string | null;
}

export const Bridge = {
  // ── Boot & Window / Island Geometry ─────────────────────────────────────────
  boot: () => call<BootInfo>("boot"),
  setSystemLanguages: (languages: string[]) => call<void>("set_system_languages", { languages }),
  saveSettings: (settings: Settings) => call<void>("save_settings", { settings }),
  setCollapsed: (collapsed: boolean, width?: number, height?: number) =>
    call<void>("set_collapsed", { collapsed, width: width ?? null, height: height ?? null }),
  setIslandRect: (x: number, y: number, width: number, height: number) =>
    call<void>("set_island_rect", { x, y, width, height }),
  focusWindow: (focused: boolean) => call<void>("focus_window", { focused }),
  reposition: () => call<void>("reposition"),
  fitZoom: (dpr: number) => call<boolean>("fit_zoom", { dpr }),
  hubShown: () => call<boolean>("hub_shown"),
  listMonitors: () => call<{ key: string; label: string }[]>("list_monitors"),
  openSettingsWindow: (page?: string) => call<void>("open_settings_window", { page: page ?? null }),
  openMusicPlayer: () => call<void>("open_music_window"),
  musicCommand: (command: MusicCommand) => call<void>("music_command", { command }),
  setPaused: (paused: boolean) => call<void>("set_paused", { paused }),
  quit: () => call<void>("quit_app"),
  log: (message: string) => call<void>("log_line", { message }),

  // ── Shell / Editor Openers ──────────────────────────────────────────────────
  openUrl: (url: string) => call<void>("open_url", { url }),
  openInVSCode: (path: string | null) => call<boolean>("open_in_vscode", { path }),
  openSession: (sessionId: string | null, path: string | null) =>
    call<boolean>("open_session", { sessionId, path }),
  openClaudeDesktop: () => call<boolean>("open_claude_desktop"),
  openFileInVSCode: (path: string) => call<boolean>("open_file_in_vscode", { path }),

  // ── Sounds ──────────────────────────────────────────────────────────────────
  customSounds: (names: readonly string[]) => call<string[]>("custom_sounds", { names }),
  customSound: (name: string) => call<ArrayBuffer>("custom_sound", { name }),
  revealSoundsFolder: () => call<void>("reveal_sounds_folder"),
  reloadSounds: () => call<void>("reload_sounds"),

  // ── Claude Code Hooks ───────────────────────────────────────────────────────
  hooksStatus: () => call<HookStatus>("hooks_status"),
  agentHooksStatus: () => call<Record<string, boolean>>("agent_hooks_status"),
  hooksPreview: (install: boolean) => callOrThrow<HookPreview>("hooks_preview", { install }),
  hooksApply: (install: boolean, fingerprint: string) =>
    callOrThrow<string>("hooks_apply", { install, fingerprint }),

  // ── Other Agents' Hooks (Antigravity, Codex, Gemini, Cursor, Copilot) ──────
  agentHooksList: () => call<AgentHookStatus[]>("agent_hooks_list"),
  agentHooksPreview: (agent: string, install: boolean) =>
    callOrThrow<AgentHookPlan>("agent_hooks_preview", { agent, install }),
  agentHooksApply: (agent: string, install: boolean, fingerprint: string) =>
    callOrThrow<string>("agent_hooks_apply", { agent, install, fingerprint }),
  agyApprovalsStatus: () => call<AgyApprovalsStatus>("agy_approvals_status"),
  agyApprovalsSetEnabled: (enabled: boolean) =>
    callOrThrow<AgyApprovalsStatus>("agy_approvals_set_enabled", { enabled }),

  // ── Permission & Question Approvals ─────────────────────────────────────────
  approvalDecision: (requestId: string, decision: "allow" | "deny") =>
    call<void>("approval_decision", { requestId, decision }),
  approvalAck: (requestId: string) => call<void>("approval_ack", { requestId }),
  approvalAnswer: (requestId: string, answers: Record<string, string | string[]>) =>
    call<void>("approval_answer", { requestId, answers }),
  approvalDecline: (requestId: string) => call<void>("approval_decline", { requestId }),

  // ── Global Shortcuts ────────────────────────────────────────────────────────
  shortcutsStatus: () => call<ShortcutsReport>("shortcuts_status"),
  shortcutsSuspend: (suspended: boolean) => call<void>("shortcuts_suspend", { suspended }),

  // ── Mochi on Desktop ────────────────────────────────────────────────────────
  desktopInfo: () => call<DesktopInfo>("desktop_mochi_info"),
  desktopPickUp: (x: number, y: number) => call<boolean>("desktop_mochi_pick_up", { x, y }),
  desktopCarry: (x: number, y: number) => call<void>("desktop_mochi_carry", { x, y }),
  desktopCarryEnd: (x: number, y: number) => call<void>("desktop_mochi_carry_end", { x, y }),
  desktopDragBegin: () => call<[number, number] | null>("desktop_mochi_drag_begin"),
  desktopDragMove: (x: number, y: number) => call<void>("desktop_mochi_drag_move", { x, y }),
  desktopDragEnd: (x: number, y: number) => call<void>("desktop_mochi_drag_end", { x, y }),
  desktopFlyOut: (anywhere = false) => call<boolean>("desktop_mochi_fly_out", { anywhere }),
  desktopFlyHome: (forget: boolean) => call<boolean>("desktop_mochi_fly_home", { forget }),
  desktopSetAsleep: (asleep: boolean) => call<void>("desktop_mochi_set_asleep", { asleep }),

  // ── WhatsApp Classified SQLite DB ───────────────────────────────────────────
  wahaDbDashboard: (category = "all", unreadOnly = false, search?: string, limit = 40, unreadOrToday = false) =>
    call<WahaDbSnapshot>("waha_db_dashboard", { category, unreadOnly, search: search ?? null, limit, unreadOrToday }),
  wahaDbChatThread: (waChatId: string, limit = 30) =>
    call<WaChatThreadItem[]>("waha_db_chat_thread", { waChatId, limit }),
  wahaDbMarkRead: (messageId: number, syncWaha = false) =>
    call<boolean>("waha_db_mark_read", { messageId, syncWaha }),
  wahaDbMarkCategoryRead: (category: string) =>
    call<number>("waha_db_mark_category_read", { category }),
  wahaDbReclassify: (messageId: number, label: string) =>
    call<boolean>("waha_db_reclassify", { messageId, label }),
  wahaSyncClassifierThreshold: (threshold: number) =>
    call<boolean>("waha_sync_classifier_threshold", { threshold }),
  wahaDbArchive: (messageId: number) =>
    call<boolean>("waha_db_archive", { messageId }),
  wahaDbReply: (messageId: number, text: string, source = "user") =>
    call<WaReplyResult>("waha_db_reply", { messageId, text, source }),

  // ── WAHA Docker Session & MCP Management ────────────────────────────────────
  wahaGetState: () => call<WahaState>("waha_get_state"),
  wahaSaveConfig: (config: SaveWahaConfig) => callOrThrow<WahaState>("waha_save_config", { config }),
  wahaStartSession: () => callOrThrow<WahaState>("waha_start_session"),
  wahaStopSession: (logout = false) => callOrThrow<WahaState>("waha_stop_session", { logout }),
  wahaRemoveSession: () => callOrThrow<WahaState>("waha_remove_session"),
  wahaRequestPairingCode: (phoneNumber: string) =>
    callOrThrow<string>("waha_request_pairing_code", { phoneNumber }),
  wahaProvisionMcpApp: (scopes: WahaScopes) =>
    callOrThrow<WahaState>("waha_provision_mcp_app", { scopes }),
  wahaRevokeMcpApp: () => callOrThrow<WahaState>("waha_revoke_mcp_app"),
  wahaTestMcp: () => callOrThrow<WahaMcpTestResult>("waha_test_mcp"),
  wahaGetMcpClientConfig: () => callOrThrow<string>("waha_get_mcp_client_config"),
  wahaDockerComposeUp: (composeDir: string) =>
    callOrThrow<WahaState>("waha_docker_compose_up", { composeDir }),
  wahaDockerComposeDown: (composeDir: string) =>
    callOrThrow<WahaState>("waha_docker_compose_down", { composeDir }),
  wahaWebhookStart: (composeDir: string) =>
    callOrThrow<WahaPipelineStatus>("waha_webhook_start", { composeDir }),
  wahaWebhookStop: () => callOrThrow<WahaPipelineStatus>("waha_webhook_stop"),
  wahaSyncWebhook: () => callOrThrow<string>("waha_sync_webhook"),
  wahaPipelineStatus: () => call<WahaPipelineStatus>("waha_pipeline_status"),
  wahaSendTestWebhook: (sender?: string, text?: string) =>
    callOrThrow<Record<string, unknown>>("waha_send_test_webhook", { sender: sender ?? null, text: text ?? null }),
  wahaSendMessage: (chatId: string, text: string, replyTo?: string) =>
    callOrThrow<Record<string, unknown>>("waha_send_message", { chatId, text, replyTo: replyTo ?? null }),
  wahaMcpListTools: () => callOrThrow<unknown[]>("waha_mcp_list_tools"),

  // ── On-Device Voice (sherpa-onnx VAD + KWS + Whisper) ──────────────────────
  voiceStatus: () => call<VoiceStatus>("voice_status"),
  voiceListModels: () => call<VoiceModelInfo[]>("voice_list_models"),
  voiceSetEnabled: (enabled: boolean) => call<VoiceStatus>("voice_set_enabled", { enabled }),
  voiceSetModel: (model: string) => call<VoiceStatus>("voice_set_model", { model }),
  voiceSetLevelMeter: (enabled: boolean) => call<void>("voice_set_level_meter", { enabled }),
  voiceProfileStatus: () => call<VoiceProfileStatus>("voice_profile_status"),
  voiceEnrollStart: () => callOrThrow<VoiceEnrollEvent>("voice_enroll_start"),
  voiceEnrollFinish: () => call<void>("voice_enroll_finish"),
  voiceEnrollCancel: () => call<void>("voice_enroll_cancel"),
  voiceProfileReset: () => call<VoiceProfileStatus>("voice_profile_reset"),

  // ── FunctionGemma SLM & Universal Tools/MCPs ───────────────────────────────
  slmStatus: () => call<SlmStatus>("slm_status"),
  slmStart: () => callOrThrow<SlmStatus>("slm_start"),
  slmStop: () => callOrThrow<SlmStatus>("slm_stop"),
  slmRunPrompt: (prompt: string, activeWindow?: string, execute?: boolean) =>
    callOrThrow<VoiceSlmEvent>("slm_run_prompt", {
      prompt,
      activeWindow: activeWindow ?? null,
      execute: execute ?? null,
    }),
  slmExecuteCalls: (calls: ParsedToolCall[], approved = false) =>
    callOrThrow<ToolExecResult[]>("slm_execute_calls", { calls, approved }),
  slmMcpStatus: () => call<UniversalMcpStatus>("slm_mcp_status"),
  slmStartMcps: (browser?: string) => callOrThrow<UniversalMcpStatus>("slm_start_mcps", { browser: browser ?? null }),
  slmStopMcps: () => call<UniversalMcpStatus>("slm_stop_mcps"),
};

export async function emitToWindow(label: string, event: string, payload?: unknown) {
  if (!IS_TAURI) return;
  try {
    await emitTo(label, event, payload);
  } catch (err) {
    console.error(`[pepper] emit ${event} failed`, err);
  }
}

export async function onEvent<T>(name: string, handler: (payload: T) => void) {
  if (!IS_TAURI) return () => {};
  return listen<T>(name, (e) => handler(e.payload));
}
