// Tool & coding-agent pill catalog (single source of truth for pill IDs, names, colors).

import type { AgentSource } from "./state";
import { N_ } from "../i18n/i18n";

export type PillCategory = "workspace" | "agent" | "service";

export const PILL_CATEGORIES: { id: PillCategory; title: string }[] = [
  { id: "workspace", title: N_("Where you code") },
  { id: "agent", title: N_("Agents") },
  { id: "service", title: N_("Services") },
];

export type PillSupport = "yes" | "windows" | "linux" | "soon" | "no";

export type PillConnect =
  | { kind: "hooks" }
  | { kind: "none" };

export interface PillDefinition {
  id: string;
  name: string;
  color: string;
  category: PillCategory;
  subtitle: string;
  source: AgentSource;
  support: PillSupport;
  connect: PillConnect;
}

export type HostOs = "windows" | "linux";

const hooks: PillConnect = { kind: "hooks" };
const none: PillConnect = { kind: "none" };

export const PILL_CATALOG: readonly PillDefinition[] = [
  // ── Where you code ─────────────────────────────────────────────────────────
  { id: "integration_claude", name: "Claude Code", color: "#F5F6F8", category: "workspace",
    subtitle: N_("Integration"), source: "claudeCode", support: "yes", connect: hooks },
  { id: "agent_antigravity", name: "Antigravity", color: "#E879F9", category: "workspace",
    subtitle: N_("Integration"), source: "agent", support: "yes", connect: hooks },
  { id: "agent_codex", name: "Codex", color: "#2DD4BF", category: "workspace",
    subtitle: N_("Integration"), source: "agent", support: "yes", connect: hooks },
  { id: "agent_cursor", name: "Cursor", color: "#C0C4CC", category: "workspace",
    subtitle: N_("Integration"), source: "agent", support: "yes", connect: hooks },
  // ── Agents ─────────────────────────────────────────────────────────────────
  { id: "agent_gemini", name: "Gemini CLI", color: "#8AB4F8", category: "agent",
    subtitle: N_("Agent"), source: "agent", support: "yes", connect: hooks },
  { id: "agent_copilot", name: "Copilot CLI", color: "#818CF8", category: "agent",
    subtitle: N_("Agent"), source: "agent", support: "yes", connect: hooks },
  { id: "agent_claude-desktop", name: "Claude Desktop", color: "#D97757", category: "agent",
    subtitle: N_("Agent"), source: "agent", support: "yes", connect: none },
  // ── Services ───────────────────────────────────────────────────────────────
  { id: "integration_whatsapp", name: "WhatsApp", color: "#25D366", category: "service",
    subtitle: N_("Integration"), source: "n8n", support: "yes", connect: none },
  { id: "integration_github", name: "GitHub", color: "#F4505E", category: "service",
    subtitle: N_("Integration"), source: "n8n", support: "yes", connect: none },
  { id: "integration_vercel", name: "Vercel", color: "#7C5CFF", category: "service",
    subtitle: N_("Integration"), source: "n8n", support: "yes", connect: none },
  { id: "integration_n8n", name: "n8n", color: "#F29B38", category: "service",
    subtitle: N_("Integration"), source: "n8n", support: "yes", connect: none },
];

export const HOST_OS: HostOs =
  typeof navigator !== "undefined" && !navigator.userAgent.includes("Windows") ? "linux" : "windows";

export const DEFAULT_MAIN_PILL = "integration_claude";
export const DEFAULT_DECLARED: readonly string[] = [
  "agent_antigravity",
  "agent_codex",
  "agent_cursor",
  "agent_gemini",
  "agent_copilot",
  "integration_whatsapp",
  "integration_github",
  "integration_vercel",
  "integration_n8n",
];
export const MAX_DECLARED = 24;

export function pillDefinition(id: string): PillDefinition | undefined {
  return PILL_CATALOG.find((p) => p.id === id);
}

export function isAvailable(def: PillDefinition, os: HostOs = HOST_OS): boolean {
  return def.support === "yes" || def.support === "soon" || def.support === os;
}

export function isComingSoon(id: string): boolean {
  return pillDefinition(id)?.support === "soon";
}

export function availablePills(os: HostOs = HOST_OS): PillDefinition[] {
  return PILL_CATALOG.filter((p) => isAvailable(p, os));
}

export function mainPillChoices(os: HostOs = HOST_OS): PillDefinition[] {
  return availablePills(os).filter((p) => p.category === "workspace");
}

export interface Declared {
  mainPill: string;
  activeIntegrations: string[];
}

export function sanitizeDeclared(d: Declared, os: HostOs = HOST_OS): Declared {
  const mains = new Set(mainPillChoices(os).map((p) => p.id));
  const mainPill = mains.has(d.mainPill) ? d.mainPill : DEFAULT_MAIN_PILL;
  const offered = new Set(availablePills(os).map((p) => p.id));
  const activeIntegrations: string[] = [];
  for (const id of d.activeIntegrations ?? []) {
    if (id !== mainPill && offered.has(id) && !activeIntegrations.includes(id)) {
      activeIntegrations.push(id);
    }
  }
  return { mainPill, activeIntegrations };
}

export function toggleDeclared(d: Declared, id: string, os: HostOs = HOST_OS): string[] | null {
  if (id === d.mainPill) return null;
  if (!availablePills(os).some((p) => p.id === id)) return null;
  if (d.activeIntegrations.includes(id)) return d.activeIntegrations.filter((x) => x !== id);
  if (d.activeIntegrations.length >= MAX_DECLARED) return null;
  return [...d.activeIntegrations, id];
}

export function chooseMainPill(d: Declared, id: string, os: HostOs = HOST_OS): Declared | null {
  if (!mainPillChoices(os).some((p) => p.id === id)) return null;
  return { mainPill: id, activeIntegrations: d.activeIntegrations.filter((x) => x !== id) };
}

export function orderPills<T extends { id: string }>(tasks: T[], mainPill: string): T[] {
  const index = new Map(PILL_CATALOG.map((p, i) => [p.id, i]));
  const rank = (t: T) => (t.id === mainPill ? -2 : index.has(t.id) ? index.get(t.id)! : -1);
  return tasks
    .map((t, i) => ({ t, i }))
    .sort((a, b) => rank(a.t) - rank(b.t) || a.i - b.i)
    .map(({ t }) => t);
}
