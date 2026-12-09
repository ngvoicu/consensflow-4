// Helpers for driving the window's own page through the test door (scripts/live/mac-app/door.py,
// apps/desktop/src/test_door.rs). Sent once as a piece of script; it leaves `window.__t`.
//
// Each press, field and terminal is refused where a person could not reach it: not shown,
// disabled, outside the window, or under something else at its middle. What is out of view is
// scrolled to first, as a person would scroll to it.
window.__t = (() => {
  const reachable = (el, what) => {
    el.scrollIntoView({ block: "nearest", inline: "nearest" });
    const r = el.getBoundingClientRect();
    if (r.width === 0 || r.height === 0) throw new Error(`${what} is not shown`);
    const x = r.left + r.width / 2;
    const y = r.top + r.height / 2;
    if (x < 0 || y < 0 || x > window.innerWidth || y > window.innerHeight) throw new Error(`${what} is outside the window`);
    const top = document.elementFromPoint(x, y);
    const its = top && (top === el || el.contains(top) || top.closest("label")?.control === el);
    if (!its) throw new Error(`${what} is under ${top ? top.tagName.toLowerCase() + (top.className ? "." + String(top.className).split(" ")[0] : "") : "nothing"}`);
    return el;
  };
  const root = (within) => {
    if (!within) return document;
    const found = document.querySelector(within);
    if (!found) throw new Error(`no ${within}`);
    return found;
  };
  const one = (sel) => {
    const el = document.querySelector(sel);
    if (!el) throw new Error(`no ${sel}`);
    return el;
  };
  const setter = (el) =>
    Object.getOwnPropertyDescriptor(el.tagName === "TEXTAREA" ? HTMLTextAreaElement.prototype : el.tagName === "SELECT" ? HTMLSelectElement.prototype : HTMLInputElement.prototype, "value").set;
  return {
    /** Presses the button whose words are `text`, inside `within` when given. */
    btn: (text, within) => {
      const named = [...root(within).querySelectorAll("button")].filter((b) => b.textContent.trim() === text);
      if (named.length === 0) throw new Error(`no button ${text}`);
      const why = [];
      for (const b of named) {
        if (b.disabled) {
          why.push("disabled");
          continue;
        }
        try {
          reachable(b, `button ${text}`).click();
          return text;
        } catch (e) {
          why.push(String(e.message));
        }
      }
      throw new Error(`button ${text}: ${why.join("; ")}`);
    },
    /** Presses the button whose words are `text` inside the one of `sel` whose words hold `has`. */
    btnWhere: (text, sel, has) => {
      const box = [...document.querySelectorAll(sel)].find((one) => one.textContent.includes(has));
      if (!box) throw new Error(`no ${sel} with ${has}`);
      const button = [...box.querySelectorAll("button")].find((b) => b.textContent.trim() === text && !b.disabled);
      if (!button) throw new Error(`no button ${text} in ${sel} with ${has}`);
      reachable(button, `button ${text}`).click();
      return text;
    },
    /** Fills a field, a text area or a choice, as typing or choosing it would. */
    set: (sel, value) => {
      const el = reachable(one(sel), sel);
      if (el.disabled) throw new Error(`${sel} is disabled`);
      el.focus();
      setter(el).call(el, value);
      el.dispatchEvent(new Event(el.tagName === "SELECT" ? "change" : "input", { bubbles: true }));
      return el.value;
    },
    /** Ticks or unticks a box. */
    check: (sel, on) => {
      const el = reachable(one(sel), sel);
      if (el.checked !== on) el.click();
      return el.checked;
    },
    /** Opens a task's card on the board. */
    card: (id) => {
      const card = [...document.querySelectorAll(".card")].find((c) => c.querySelector(".card-number")?.textContent === id);
      if (!card) throw new Error(`no card ${id}`);
      reachable(card, `card ${id}`).click();
      return id;
    },
    /** Types into a member's terminal: its screen must be shown, as a person clicks it to type. */
    type: (member, text) => {
      const term = one(`article[data-member="${member}"]`);
      reachable(term.querySelector(".xterm-screen") ?? term, `${member}'s terminal`);
      const input = term.querySelector(".xterm-helper-textarea");
      if (!input) throw new Error(`no input in ${member}'s terminal`);
      input.focus();
      input.dispatchEvent(new InputEvent("input", { data: text, inputType: "insertText", bubbles: true }));
      return text.length;
    },
    /** The words of everything `sel` finds. */
    text: (sel) => [...document.querySelectorAll(sel)].map((e) => e.textContent.trim()),
  };
})();
return Object.keys(window.__t);
