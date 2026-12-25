// Decluttered Settings Hub shell: a clean flat sidebar with 4 focused tabs
// (Agents & Hooks, Active Pills, General, Shortcuts) under the walking-Mochi
// hero band. Add future feature pages by appending to `PAGES`.

import "./hub.css";
import { h, clear } from "../views/dom";
import { t, onLanguageChange } from "../i18n/i18n";
import { Bridge, onEvent } from "../core/bridge";
import { hero, liveMochi, setWindowShown } from "./hero";
import { icon } from "./ui";
import { searchSettings, type SettingsSearchHit } from "./search";

export type PageId = "agents" | "pills" | "whatsapp" | "voice" | "general" | "shortcuts";

export interface PageDef {
  id: PageId;
  icon: string;
  title: () => string;
  subtitle: () => string;
}

/** Single declarative registry for all Settings tabs. */
export const PAGES: PageDef[] = [
  {
    id: "agents",
    icon: "terminal",
    title: () => t("Agents & Hooks"),
    subtitle: () => t("Antigravity, Claude Code, Codex and the other coding agents Mochi follows."),
  },
  {
    id: "pills",
    icon: "grid",
    title: () => t("Active pills"),
    subtitle: () => t("The agent pills shown in the island, their order and their colours."),
  },
  {
    id: "whatsapp",
    icon: "chat",
    title: () => t("WhatsApp"),
    subtitle: () => t("Pair your WhatsApp session, manage WAHA & webhook services, and control AI access."),
  },
  {
    id: "voice",
    icon: "mic",
    title: () => t("Voice"),
    subtitle: () => t("Wake words “Pepper” / “Pep”, voice personalization, and on-device Whisper captions."),
  },
  {
    id: "general",
    icon: "gear",
    title: () => t("General"),
    subtitle: () => t("Mochi, his sounds and how the island behaves."),
  },
  {
    id: "shortcuts",
    icon: "keyboard",
    title: () => t("Shortcuts"),
    subtitle: () => t("The keys that open the island and its actions."),
  },
];

export interface HubOptions {
  version: string;
  renderPage(page: PageId, container: HTMLElement): Promise<void>;
}

export async function startHub(root: HTMLElement, opts: HubOptions) {
  document.body.classList.add("hub-window");
  await onEvent<boolean>("hub-visible", setWindowShown);
  const shown = await Bridge.hubShown();
  if (shown !== null) setWindowShown(shown);

  let current: PageId = "agents";
  let activeAnchor: string | null = null;
  let searchHits: SettingsSearchHit[] = [];
  const navItems = new Map<PageId, HTMLElement>();
  const scroll = h("div", { class: "hub-scroll" });
  let rendering = 0;

  function updateNavHighlight() {
    for (const [id, el] of navItems) {
      el.classList.toggle("on", id === current);
    }
  }

  async function show(page: PageId, targetAnchor?: string) {
    const def = PAGES.find((p) => p.id === page) ?? PAGES[0];
    current = def.id;
    activeAnchor = targetAnchor ?? null;
    updateNavHighlight();
    const token = ++rendering;

    const wrap = h("div", { class: "hub-page" });
    wrap.append(hero(def.id, def.title(), def.subtitle()));

    const body = h("div", { id: "settings-root" });
    wrap.append(body);
    await opts.renderPage(def.id, body);

    if (token !== rendering) return;
    clear(scroll);
    scroll.append(wrap);

    if (activeAnchor) {
      const target = wrap.querySelector(`[data-anchor="${activeAnchor}"]`) as HTMLElement | null;
      if (target) target.scrollIntoView({ behavior: "smooth", block: "center" });
    } else {
      scroll.scrollTop = 0;
    }
  }

  const side = h("nav", { class: "hub-side" });
  const logo = h("canvas", {});
  side.append(h("div", { class: "hub-brand" }, logo, h("span", { text: "Pepper" })));
  liveMochi(logo as HTMLCanvasElement);

  const searchInput = h("input", {
    class: "hub-search-input",
    type: "text",
    placeholder: t("Search settings…"),
    spellcheck: "false",
  }) as HTMLInputElement;
  const searchClear = h("button", {
    class: "hub-search-clear",
    title: t("Close"),
    style: "display:none",
  }, icon("x"));
  const searchBox = h("div", { class: "hub-search" }, icon("search"), searchInput, searchClear);
  searchBox.querySelector("svg")?.classList.add("hub-search-icon");
  side.append(searchBox);

  const navList = h("div", { class: "hub-groups" });
  const resultsContainer = h("div", { class: "hub-search-results", style: "display:none" });
  side.append(navList, resultsContainer);

  for (const page of PAGES) {
    const btn = h("button", {
      class: "hub-item",
      onclick: () => void show(page.id),
    }, icon(page.icon), h("span", { class: "hub-item-label", text: page.title() }));
    navItems.set(page.id, btn);
    navList.append(btn);
  }

  function renderSearchResults() {
    clear(resultsContainer);
    const query = searchInput.value.trim();
    if (!query) {
      searchClear.style.display = "none";
      resultsContainer.style.display = "none";
      navList.style.display = "";
      searchHits = [];
      return;
    }
    searchClear.style.display = "";
    navList.style.display = "none";
    resultsContainer.style.display = "";
    searchHits = searchSettings(query, (id) => PAGES.find((p) => p.id === id)?.title() ?? id);
    if (searchHits.length === 0) {
      resultsContainer.append(h("div", { class: "hub-search-empty", text: t("No setting found") }));
      return;
    }
    for (const hit of searchHits) {
      const pageDef = PAGES.find((p) => p.id === hit.entry.page);
      const row = h("button", { class: "hub-search-row" },
        icon(pageDef?.icon ?? "gear"),
        h("div", { class: "hub-search-row-text" },
          h("div", { class: "hub-search-row-title", text: hit.label ?? t(hit.entry.title) }),
          h("div", { class: "hub-search-row-subtitle", text: pageDef?.title() ?? "" }),
        ),
      );
      row.addEventListener("click", () => void show(hit.entry.page, hit.entry.id));
      resultsContainer.append(row);
    }
  }

  searchInput.addEventListener("input", renderSearchResults);
  searchInput.addEventListener("keydown", (e) => {
    if (e.key === "Escape") {
      searchInput.value = "";
      renderSearchResults();
    } else if (e.key === "Enter" && searchHits.length > 0) {
      void show(searchHits[0].entry.page, searchHits[0].entry.id);
    }
  });
  searchClear.addEventListener("click", () => {
    searchInput.value = "";
    renderSearchResults();
    searchInput.focus();
  });

  onLanguageChange(() => {
    searchInput.placeholder = t("Search settings…");
    for (const page of PAGES) {
      const label = navItems.get(page.id)?.querySelector(".hub-item-label");
      if (label) label.textContent = page.title();
    }
  });

  side.append(h("div", { class: "spacer" }), h("div", { class: "hub-version", text: `Pepper ${opts.version}` }));

  const panel = h("main", { class: "hub-panel" }, scroll);
  clear(root);
  root.append(side, panel);
  await show(current);

  void onEvent<string>("hub-page", (page) => {
    const id = page as PageId;
    if (PAGES.some((p) => p.id === id)) void show(id);
  });

  return {
    redraw: () => {
      for (const page of PAGES) {
        const label = navItems.get(page.id)?.querySelector(".hub-item-label");
        if (label) label.textContent = page.title();
      }
      void show(current);
    },
    current: () => current,
  };
}
