// @vitest-environment jsdom
// SafeMarkdown's lists: a numbered list goes on counting where it starts, and items indented
// under an item are nested in it. Briefs are written that way: numbered sections, each with its
// own bullets, a blank line between.

import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { SafeMarkdown } from "./markdown";

function drawn(text: string): HTMLElement {
  const at = document.createElement("div");
  at.innerHTML = renderToStaticMarkup(<SafeMarkdown text={text} />);
  return at.querySelector(".md-root")!;
}
/** Each list as its tag, its start, and its items' own words, with what is nested under them. */
function shape(list: Element): unknown {
  return {
    tag: list.tagName.toLowerCase(),
    ...(list.hasAttribute("start") ? { start: list.getAttribute("start") } : {}),
    items: [...list.children].map((item) => {
      const own = [...item.childNodes]
        .filter((node) => !(node instanceof HTMLElement && (node.tagName === "UL" || node.tagName === "OL")))
        .map((node) => node.textContent)
        .join("");
      const nested = [...item.children].filter((child) => child.tagName === "UL" || child.tagName === "OL").map(shape);
      return nested.length > 0 ? { text: own, nested } : own;
    }),
  };
}
const lists = (root: HTMLElement) => [...root.children].filter((one) => one.tagName === "UL" || one.tagName === "OL").map(shape);

describe("SafeMarkdown's lists", () => {
  it("numbers sections on where a blank line and bullets break them, and nests the bullets under them", () => {
    const root = drawn(
      [
        "Requirements:",
        "",
        "1. **Show terminal** in the header:",
        "   - Show it whenever:",
        "     - the holder has a task terminal",
        "     - or leads it",
        "   - Then close the drawer.",
        "",
        "2. **Tabs**:",
        "   - Details",
        "   - Messages",
        "3. **Markdown**",
      ].join("\n"),
    );
    expect(lists(root)).toEqual([
      {
        tag: "ol",
        items: [
          {
            text: "Show terminal in the header:",
            nested: [{ tag: "ul", items: [{ text: "Show it whenever:", nested: [{ tag: "ul", items: ["the holder has a task terminal", "or leads it"] }] }, "Then close the drawer."] }],
          },
        ],
      },
      { tag: "ol", start: "2", items: [{ text: "Tabs:", nested: [{ tag: "ul", items: ["Details", "Messages"] }] }, "Markdown"] },
    ]);
    // Inline Markdown still works in an item: the section's name is bold.
    expect(root.querySelector("ol > li > strong")?.textContent).toBe("Show terminal");
  });

  it("starts an ordered list at its first number, and says nothing of a list from 1", () => {
    expect(lists(drawn("3. third\n4. fourth"))).toEqual([{ tag: "ol", start: "3", items: ["third", "fourth"] }]);
    expect(lists(drawn("1. one\n2. two"))).toEqual([{ tag: "ol", items: ["one", "two"] }]);
    // The first number counts; later ones are only words of the source, as in CommonMark.
    expect(lists(drawn("5. five\n1. six"))).toEqual([{ tag: "ol", start: "5", items: ["five", "six"] }]);
  });

  it("puts bullets and numbers side by side at one indent, and either under the other when indented", () => {
    expect(lists(drawn("- a\n- b\n1. c\n2. d"))).toEqual([
      { tag: "ul", items: ["a", "b"] },
      { tag: "ol", items: ["c", "d"] },
    ]);
    expect(lists(drawn("- step\n  1. first\n  2. second\n- next"))).toEqual([{ tag: "ul", items: [{ text: "step", nested: [{ tag: "ol", items: ["first", "second"] }] }, "next"] }]);
    // Bullets and numbers swapping at a nested indent stay under the same item.
    expect(lists(drawn("- parent\n  - x\n  1. y"))).toEqual([{ tag: "ul", items: [{ text: "parent", nested: [{ tag: "ul", items: ["x"] }, { tag: "ol", items: ["y"] }] }] }]);
    // Tabs indent as four spaces.
    expect(lists(drawn("- a\n\t- b"))).toEqual([{ tag: "ul", items: [{ text: "a", nested: [{ tag: "ul", items: ["b"] }] }] }]);
  });

  it("keeps task-list checkboxes, nested ones too", () => {
    const root = drawn("- [x] done\n  - [ ] part left\n- [ ] left");
    const boxes = [...root.querySelectorAll<HTMLInputElement>("li.md-task > input[type='checkbox']")];
    expect(boxes.map((box) => box.hasAttribute("checked"))).toEqual([true, false, false]);
    expect(root.querySelector("li.md-task > ul > li.md-task > span")?.textContent).toBe("part left");
  });

  it("leaves a list line that is not at a list's start to the paragraph above it", () => {
    // A paragraph runs on until a block starts; a list line starts one.
    const root = drawn("Some words\n- then a list");
    expect(root.querySelector("p")?.textContent).toBe("Some words");
    expect(lists(root)).toEqual([{ tag: "ul", items: ["then a list"] }]);
  });
});
