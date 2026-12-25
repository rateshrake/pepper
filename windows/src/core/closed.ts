// Closed island display modes: what stays visible at the top of the screen
// when the island is folded away.

export type ClosedIsland = "mochi" | "time" | "datetime" | "empty" | "hidden";

export const CLOSED_ISLANDS: readonly ClosedIsland[] = ["mochi", "time", "datetime", "empty", "hidden"];

export function closedIsland(value: unknown): ClosedIsland {
  return CLOSED_ISLANDS.includes(value as ClosedIsland) ? (value as ClosedIsland) : "mochi";
}

export const CLOSED_H = 24;
export const CLOSED_MIN_W = 80;
export const CLOSED_BOT_D = 18;
export const CLOSED_MAX_W = 280;
export const CLOSED_PAD = 16;

export interface ClosedContent {
  text: string;
  dot: string | null;
  note: boolean;
}

export interface ClosedInputs {
  now: Date;
  locale?: string;
}

function formatTime(now: Date, locale?: string): string {
  return now.toLocaleTimeString(locale, { hour: "2-digit", minute: "2-digit" });
}

export function closedContent(style: ClosedIsland, input: ClosedInputs): ClosedContent | null {
  const plain = (text: string): ClosedContent => ({ text, dot: null, note: false });
  switch (style) {
    case "hidden":
    case "empty":
    case "mochi":
      return null;
    case "time":
      return plain(formatTime(input.now, input.locale));
    case "datetime": {
      const date = input.now.toLocaleDateString(input.locale, { weekday: "short", day: "numeric", month: "short" });
      return plain(`${date}  ${formatTime(input.now, input.locale)}`);
    }
  }
}

export function closedWidth(textWidth: number, extras = 0): number {
  if (!(textWidth > 0)) return CLOSED_MIN_W;
  const w = Math.ceil(textWidth + extras + CLOSED_PAD * 2);
  return Math.max(CLOSED_MIN_W, Math.min(CLOSED_MAX_W, w));
}
