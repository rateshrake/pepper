// Chat UI shell — preserves the Island's expandable chat card, typing dots,
// and Markdown rendering while delegating prompts to `src/core/assistant.ts`.

import { h, svg, clear } from "./dom";
import { ICONS } from "./icons";
import { renderMarkdown } from "./markdown";
import { sendAssistantPrompt } from "../core/assistant";
import { Sound } from "../core/sound";
import { State, type ChatMessage } from "../core/state";
import type { ViewHost } from "./views";
import { N_, t, tl } from "../i18n/i18n";

const STRINGS = {
  hint: N_("Ask Pepper anything"),
  placeholderFirst: N_("Ask me anything…"),
  placeholderNext: N_("Continue…"),
  send: N_("Send"),
};

let nextId = 1;

function bubble(message: ChatMessage): HTMLElement {
  if (message.role === "user") {
    return h(
      "div",
      { class: "chat-row user" },
      h("div", { class: "bubble", text: message.content }),
    );
  }
  const reply = h("div", { class: "reply" });
  renderMarkdown(reply, message.content);
  return h("div", { class: "chat-row" }, reply);
}

function typingDots(): HTMLElement {
  return h(
    "div",
    { class: "chat-row" },
    h("div", { class: "typing" }, h("i"), h("i"), h("i")),
  );
}

export function buildPrompt(onHeightChange: () => void): ViewHost {
  const log = h("div", { class: "chat-log" });
  const hint = h("div", { class: "chat-empty-hint", text: tl(STRINGS.hint) });
  const input = h("input", {
    class: "chat-input",
    type: "text",
    placeholder: tl(STRINGS.placeholderFirst),
    autocomplete: "off",
    spellcheck: "false",
  }) as HTMLInputElement;
  const send = h(
    "button",
    { class: "send-btn", type: "button", title: tl(STRINGS.send) },
    svg(ICONS.arrowUp, 13, { stroke: 2.2 }),
  ) as HTMLButtonElement;
  const bar = h("div", { class: "chat-bar" }, input, send);

  const body = h("div", { class: "chat-body is-empty" }, log, hint, bar);
  const el = h("div", { class: "view" }, h("div", { class: "card wash chat-card" }, body));
  (el.querySelector(".card") as HTMLElement).style.setProperty("--wash", "rgba(99,102,241,0.5)");

  let sending = false;
  let renderedCount = -1;

  async function submit() {
    const query = input.value.trim();
    if (!query || sending) return;
    input.value = "";
    sending = true;
    Sound.play("send");

    State.chatHistory.push({ id: nextId++, role: "user", content: query });
    State.stateOverride = "thinking";
    State.notify();
    onHeightChange();

    try {
      const answer = await sendAssistantPrompt(query);
      State.chatHistory.push({ id: nextId++, role: "assistant", content: answer });
      State.stateOverride = null;
      Sound.play("finish");
    } catch (err) {
      State.stateOverride = null;
      State.noteMessage = String(err).replace(/^Error:\s*/, "");
      State.view = "note";
      Sound.play("error");
    } finally {
      sending = false;
      renderedCount = -1;
      State.notify();
      onHeightChange();
      if (State.view === "prompt") {
        input.disabled = false;
        input.focus();
      }
    }
  }

  function updateSendState() {
    send.disabled = sending || input.value.trim().length === 0;
  }

  send.addEventListener("click", () => void submit());
  input.addEventListener("input", updateSendState);
  input.addEventListener("keydown", (e) => {
    if ((e as KeyboardEvent).key === "Enter") {
      e.preventDefault();
      void submit();
    }
    e.stopPropagation();
  });

  return {
    el,
    sync() {
      const thinking = State.stateOverride === "thinking";
      const empty = State.chatHistory.length === 0 && !thinking;
      body.classList.toggle("is-empty", empty);

      const count = State.chatHistory.length + (thinking ? 0.5 : 0);
      if (count !== renderedCount) {
        renderedCount = count;
        clear(log);
        for (const m of State.chatHistory) log.append(bubble(m));
        if (thinking) log.append(typingDots());
        log.scrollTop = log.scrollHeight;
      }
      hint.textContent = t(STRINGS.hint);
      input.placeholder = t(State.chatHistory.length === 0 ? STRINGS.placeholderFirst : STRINGS.placeholderNext);
      input.disabled = sending;
      updateSendState();
    },
    focus() {
      input.focus();
      input.select();
    },
  };
}
