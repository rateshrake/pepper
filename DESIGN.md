# Pepper (`pepper/`) — Notch / Island Design System

`pepper` is a **notch / dynamic-island desktop assistant** (ported from Coucou's macOS `NotchBuddy` into `windows/` with Tauri v2). Its visual identity is built around a pure-black floating capsule anchored at the top-centre of the screen, animated with spring physics, a procedural canvas mascot (**Mochi**), dark-surface cards with subtle radial state washes, and capsule pills.

> **Preservation Rule (from [CLAUDE.md](./CLAUDE.md)):** Never restyle existing shipping views (pills, cards, Settings, chat, approval) unless explicitly asked. New views and companion-tool cards (e.g., Music Player, WhatsApp) must follow these exact tokens, geometry, and motion curves.

---

## 1. Island Shell & Geometry (`windows/src/core/layout.ts`, `closed.ts`, `style.css`)

The Tauri window is a fixed transparent `1060 × 340` logical-px panel (`PANEL_W × PANEL_H`), horizontally centred at the top of the screen. Inside it, `#island` sits at `top: 12px` (`TOP_GAP`) with pure black `#000` background and `box-shadow: 0 8px 32px rgba(0, 0, 0, 0.65), 0 0 0 1px rgba(255, 255, 255, 0.08)`.

### Island Modes (`IslandMode`)
| Mode | Width | Height | Corner Radius | Behaviour |
| :--- | :--- | :--- | :--- | :--- |
| `hidden` | `68px` (`NOTCH_W`) | `0px` | `17px` (`ROUNDED_CORNER`) | Retracts into top edge; wakes via `240 × 6px` invisible `#wake-strip`. |
| `compact` / closed | `68px` min – `280px` max (`CLOSED_MIN_W` – `CLOSED_MAX_W`) | `34px` (`NOTCH_H` / `CLOSED_H`) | `17px` | Resting black capsule at top-centre. Shows `20px` Mochi (`CLOSED_BOT_D`), time, date+time, Claude usage dot, or playing track (`16px` horizontal padding). |
| `expanded` (standard) | `448px` (`COMPACT_EXPANDED_W`) | `150–240px` (`VIEW_LAYOUTS`, chat up to `300px`) | `24px` (`EXPANDED_CORNER`) | Single-focus views: `approval` (`160`), `question` (`160` / `200` picker), `prompt` (`240–300`), `voice` (`160`, live Whisper captions), `launch` (`160`), `settings` (`160`), `upload` (`176`). |
| `expanded` (empty) | `402px` (`EMPTY_W`) | `204px` | `24px` | Two-card free state (Mochi/Cartoon card + Tools/Pills card). |
| `expanded` (overview) | `712px` (`EXPANDED_W`) | `200px` | `24px` | Three-card overview when Attention Needed or tool detail is active. |

---

## 2. Color Palette (`windows/src/style.css`, `layout.ts`)

`color-scheme: dark`. Never use light backgrounds or harsh white borders.

### Surfaces & Ink
| Token | Hex / Value | Usage |
| :--- | :--- | :--- |
| Island shell | `#000000` | `#island` background |
| `--card` | `#141518` | Primary card background |
| `--card-flat` | `#0e0f11` | Pill & recessed surface background |
| `--tab-on` | `#1d1f23` | Active header tab background |
| `--hairline` | `rgba(255, 255, 255, 0.035)` | `1px` card border |
| `--ink` | `#f5f6f8` | Primary text & primary button fill (`#0b0c0e` text on primary btn) |
| `--ink-2` | `#f1f2f4` | Secondary bright text |
| `--dim` / `--dim-2` | `#9398a1` / `#8e939c` | Muted labels & subtitles |
| `--dim-3` / `--dim-4` / `--dim-5` | `#6b7079` / `#5f646d` / `#4b5563` | Tertiary text, inactive pill labels, subtle hints |

### Semantic & State Accents
| Token / State | Hex | Usage |
| :--- | :--- | :--- |
| `--red` / `--red-text` | `#f4505e` / `#ff8d97` | Error state, destructive actions, red card wash |
| `--green` / `--green-2` | `#22c55e` / `#34d399` | Finished/success state, green card wash |
| `--amber` | `#f5a524` | Approval / attention / rate-limit state |
| `--cyan` | `#22d3ee` | Info / cyan card wash |
| `--indigo` | `#6366f1` | Searching state, indigo card wash |
| `--pink` | `#f472b6` | Pink card wash |
| Working glow | `#3B9EFF` | Mochi active working glow (`botGlowColor("working")`) |
| Thinking glow | `#A78BFA` | Mochi thinking glow (`botGlowColor("thinking")`) |

### Card Radial Washes (`.card.wash::after`)
Cards communicate state using a soft bottom-center radial glow (`radial-gradient(280px 280px at 50% 130%, var(--wash) 0%, rgba(0, 0, 0, 0) 70%)`):
- `red`: `rgba(244,80,94,0.55)` | `green`: `rgba(52,211,153,0.5)` | `pink`: `rgba(244,114,182,0.55)`
- `amber`: `rgba(245,165,36,0.42)` | `cyan`: `rgba(34,211,238,0.38)` | `indigo`: `rgba(99,102,241,0.5)` | `soft`: `rgba(255,255,255,0.08)`

---

## 3. Typography (`windows/src/style.css`)

- **UI Sans (`--font`):** `system-ui, "Segoe UI Variable Text", "Segoe UI", "Segoe UI Emoji", "Nirmala UI", "Microsoft YaHei UI", "Microsoft YaHei", "Noto Sans", ...` with `-webkit-font-smoothing: antialiased` and `user-select: none`.
- **Monospace (`--mono`):** `"Cascadia Mono", "Consolas", ui-monospace, monospace` (for diffs, code snippets, and keycaps).
- **Compact scale:** Buttons `500 12.5px`, link buttons `500 11px`, keycap hints `10.5px`, pill labels `600 10px`. Keep text concise—everything is designed to fit inside a `150–240px` tall notch card without scrolling clutter.

---

## 4. Core Components (`style.css`, `pills.ts`)

- **Cards (`.card`):** `border-radius: 20px`, `background: var(--card)`, `border: 1px solid var(--hairline)`, `overflow: hidden`.
- **Buttons (`.btn`):** Capsule-shaped (`border-radius: 999px`), `padding: 7px 13px`, `gap: 7px`, press feedback `transform: scale(0.94)`.
  - `.btn.primary`: `background: var(--ink)`, `color: #0b0c0e`.
  - `.btn.secondary`: `background: rgba(255, 255, 255, 0.09)`, `color: var(--ink-2)` (`0.15` on hover).
  - Keyboard badges (`.kbd`): `10.5px` bordered keycaps inside buttons.
- **Pills (`.pills`, `.pill`):**
  - 2-column grid (`grid-template-columns: 1fr 1fr`, `grid-auto-rows: 28px`, `gap: 4px`, `padding: 0 8px`).
  - Each `.pill` is `height: 28px`, `border-radius: 999px`, `background: var(--card-flat)`, `border: 1px solid rgba(255, 255, 255, 0.14)`, with a mini Mochi on the left (`margin-left: 7px`) and centered `10px` label. Hover scales to `1.04` with `brightness(1.06)`.
  - **Pill IDs (`PILL_CATALOG` in `core/pills.ts`) are stable contract values**—never rename an existing pill ID.
- **Voice Caption Card (`.voice-card`, `.header-mic-dot`):** `160px` view with `50px` Mochi (`botX: 58`), pulsing status dot (`#22C55E` listening, `#A78BFA` transcribing, `#34D399` final, `#F4505E` error), monospace model badge, partial caption in `--dim` with blinking green caret, final caption in `--ink` with check icon, and `audio s · decoded in X ms` timing row in `--mono`. Header shows a clickable `.header-mic-dot` while armed.

---

## 5. Motion, Mascot & Performance (`anim.ts`, `island.ts`)

- **Spring Physics (`Spring`):** Mirrors SwiftUI `.spring(response: 0.5, dampingFraction: 0.72)` (`ω₀ = 2π / response`, `ζ = damping`), sub-stepped up to `240 Hz` for frame-drop stability.
- **Close Curve (`closeCurve`):** `cubic-bezier(0.45, 0, 0.2, 1)` over `340 ms`.
- **Mochi (`BotEngine`):** Drawn procedurally on `<canvas>` (`#bot-canvas`), never static images/Lottie/Rive. Supports states (`idle`, `working`, `thinking`, `searching`, `approval`, `question`, `error`, `finished`, `ratelimit`, `sleeping`, `dizzy`) and emotes (`love`, `surprised`, `proud`, `wink`, `yawn`, `happy`, `annoyed`).
- **Glow Opacity:** `0.15` in `idle`/`sleeping`, `0` in `dizzy`, `0.65` in active states.
- **Idle CPU Rule:** `0%` CPU when hidden/collapsed (`.view:not(.on) *` pauses CSS animations; canvas loop stops when settled).
