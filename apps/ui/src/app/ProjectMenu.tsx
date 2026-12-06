import { type KeyboardEvent, useEffect, useLayoutEffect, useRef, useState } from "react";
import { isMenuKey, menuItemAfter, placedWithin } from "./projectForms";

/** What a project's menu offers. */
export type ProjectAction = "rename" | "describe" | "settings" | "remove";

/** Where the keyboard goes when the menu shuts: to the project at once, or unless the press that shut it put it somewhere. */
export type Back = "now" | "unlessMoved";

const ITEMS: Array<{ action: ProjectAction; label: string; danger?: boolean }> = [
  { action: "rename", label: "Rename…" },
  { action: "describe", label: "Description…" },
  { action: "settings", label: "Project settings…" },
  { action: "remove", label: "Remove project…", danger: true },
];

/**
 * The menu of a project in the list on the left. It opens on a right-click, and from the
 * keyboard on the project that has it (the context-menu key, or Shift+F10). Escape closes
 * it, and so does a press anywhere else, and the keyboard goes back to the project.
 */
export function ProjectMenu({ name, at, onChoose, onClose }: { name: string; at: { x: number; y: number }; onChoose: (action: ProjectAction) => void; onClose: (back: Back) => void }) {
  const menu = useRef<HTMLUListElement>(null);
  const [place, setPlace] = useState(at);

  // Where it was asked for, kept whole inside the window; the keyboard on its first item.
  useLayoutEffect(() => {
    const box = menu.current?.getBoundingClientRect();
    if (box) {
      setPlace({ x: placedWithin(at.x, box.width, window.innerWidth), y: placedWithin(at.y, box.height, window.innerHeight) });
    }
    menu.current?.querySelector<HTMLElement>("[role=menuitem]")?.focus();
  }, [at.x, at.y]);

  // Anywhere else shuts it: a press, Escape, the window moving on.
  const close = useRef(onClose);
  close.current = onClose;
  useEffect(() => {
    const pressed = (event: PointerEvent) => {
      if (!menu.current?.contains(event.target as Node)) {
        close.current("unlessMoved");
      }
    };
    const key = (event: globalThis.KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        close.current("now");
      }
    };
    const away = () => close.current("unlessMoved");
    document.addEventListener("pointerdown", pressed, true);
    document.addEventListener("keydown", key, true);
    window.addEventListener("blur", away);
    window.addEventListener("resize", away);
    return () => {
      document.removeEventListener("pointerdown", pressed, true);
      document.removeEventListener("keydown", key, true);
      window.removeEventListener("blur", away);
      window.removeEventListener("resize", away);
    };
  }, []);

  // The arrow keys move between the items, and Tab leaves the menu, back to the project.
  const onKey = (event: KeyboardEvent<HTMLUListElement>) => {
    const items = [...(menu.current?.querySelectorAll<HTMLElement>("[role=menuitem]") ?? [])];
    const to = menuItemAfter(event.key, items.indexOf(document.activeElement as HTMLElement), items.length);
    if (to !== null) {
      event.preventDefault();
      items[to]?.focus();
    } else if (event.key === "Tab") {
      event.preventDefault();
      onClose("now");
    } else if (isMenuKey(event)) {
      event.preventDefault();
    }
  };

  return (
    <ul
      className="project-menu"
      ref={menu}
      role="menu"
      aria-label={name}
      style={{ left: place.x, top: place.y }}
      onKeyDown={onKey}
      // The menu is no place for the browser's own.
      onContextMenu={(event) => event.preventDefault()}
    >
      {ITEMS.map((item) => (
        <li key={item.action} role="none" className={item.danger ? "project-menu-danger" : undefined}>
          <button type="button" role="menuitem" onClick={() => onChoose(item.action)}>
            {item.label}
          </button>
        </li>
      ))}
    </ul>
  );
}
