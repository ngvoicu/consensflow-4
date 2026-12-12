import { invoke } from "@tauri-apps/api/core";
import { getCurrentWebview, type DragDropEvent } from "@tauri-apps/api/webview";
import type { Terminal } from "@xterm/xterm";
import { toBase64 } from "../host/bridge";
import { insideTheShell } from "../host/tauriShell";

/** One paste, with no control bytes from filenames and no trailing Enter. */
export function formatDroppedPaths(paths: readonly string[], windows = /^Win/i.test(globalThis.navigator?.platform)): string {
  const formatted: string[] = [];
  for (const raw of paths) {
    const path = raw.replace(/[\x00-\x1f\x7f]/g, "");
    if (!path) continue;
    if (windows || /^[A-Za-z]:[\\/]|^\\\\/.test(path)) {
      // PowerShell expands $ and treats backticks as escapes inside double quotes.
      formatted.push(/^[a-zA-Z0-9_./~:@\\-]+$/.test(path) ? path : '"' + path.replace(/[`$"“”]/g, "`$&") + '"');
    } else {
      formatted.push(/^[a-zA-Z0-9_./~:@-]+$/.test(path) ? path : "'" + path.replace(/'/g, "'\\''") + "'");
    }
  }
  return formatted.join(" ");
}

const imageTypes = new Map<string, "png" | "jpg" | "webp" | "gif">([
  ["image/png", "png"],
  ["image/jpeg", "jpg"],
  ["image/webp", "webp"],
  ["image/gif", "gif"],
]);

export function extractClipboardImage(data: DataTransfer | null) {
  if (!data) return null;
  // Finder can supply the filename as plain text alongside the copied image.
  const plain = data.getData("text/plain");
  const matches = (file: File) => plain === "" || plain.trim() === file.name;
  for (const item of data.items) {
    if (item.kind !== "file") continue;
    const ext = imageTypes.get(item.type);
    const file = ext && item.getAsFile();
    if (file && ext && matches(file)) return { file, ext };
  }
  for (const file of data.files) {
    const ext = imageTypes.get(file.type);
    if (ext && matches(file)) return { file, ext };
  }
  return null;
}

interface DropTarget {
  setHovered(over: boolean): void;
  onDrop(paths: readonly string[]): void;
}

const targets = new Map<HTMLElement, DropTarget>();
let listening = false;

/** Tauri sends one physical position for the whole webview. DOM rectangles use CSS pixels. */
export function dispatchDragDrop(event: DragDropEvent): void {
  let target: DropTarget | undefined;
  if (event.type !== "leave") {
    const scale = window.devicePixelRatio || 1;
    const x = event.position.x / scale;
    const y = event.position.y / scale;
    // A clipped pane or one behind a dialog may also contain this point.
    const top = document.elementFromPoint?.(x, y);
    for (const [element, handlers] of targets) {
      if (top && !element.contains(top)) continue;
      const rect = element.getBoundingClientRect();
      if (x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom) {
        target = handlers;
        break;
      }
    }
  }
  for (const handlers of targets.values()) {
    handlers.setHovered(event.type !== "drop" && handlers === target);
  }
  if (event.type === "drop") target?.onDrop(event.paths);
}

export function registerDropTarget(element: HTMLElement, handlers: DropTarget): () => void {
  targets.set(element, handlers);
  // One subscription for the lifetime of the webview, even as panes are replaced.
  if (!listening && insideTheShell()) {
    listening = true;
    void getCurrentWebview().onDragDropEvent(({ payload }) => dispatchDragDrop(payload)).catch(() => {
      listening = false;
    });
  }
  return () => {
    targets.delete(element);
    handlers.setHovered(false);
  };
}

/** Keep file input on the same xterm paste route as text, including bracketed paste mode. */
export function attachTerminalFiles(
  element: HTMLElement,
  terminal: Pick<Terminal, "focus" | "paste" | "onData" | "onBinary">,
  options: {
    typed(data: Uint8Array): void;
    isRemote(): boolean;
    notSent(why: string): void;
    setHovered(over: boolean): void;
  },
): () => void {
  let disposed = false;
  let pending: Promise<void> | undefined;
  let pastingImage = false;

  // Keys and the next image register on the same promise in arrival order.
  // xterm emits the saved path synchronously inside paste(), ahead of those keys.
  function typed(data: Uint8Array) {
    if (!pending || pastingImage) return options.typed(data);
    void pending.then(() => {
      if (!disposed) options.typed(data);
    });
  }
  const text = new TextEncoder();
  const input = terminal.onData((data) => typed(text.encode(data)));
  const binary = terminal.onBinary((data) => typed(Uint8Array.from(data, (char) => char.charCodeAt(0) & 0xff)));

  function pastePaths(paths: readonly string[]) {
    const formatted = formatDroppedPaths(paths);
    if (!formatted) return;
    terminal.focus();
    terminal.paste(formatted);
  }

  const unregister = registerDropTarget(element, {
    setHovered: options.setHovered,
    onDrop(paths) {
      if (options.isRemote()) {
        options.notSent("Cannot drop local files into a remote terminal.");
        return;
      }
      pastePaths(paths);
    },
  });

  async function onPaste(event: ClipboardEvent) {
    const image = extractClipboardImage(event.clipboardData);
    if (!image) return;
    event.preventDefault();
    event.stopPropagation();
    if (options.isRemote()) {
      options.notSent("Cannot paste a local clipboard image into a remote terminal.");
      return;
    }
    const { file, ext } = image;
    if (file.size > 25 * 1024 * 1024) {
      options.notSent("The clipboard image exceeds 25 MiB.");
      return;
    }
    const save = (pending ?? Promise.resolve()).then(() => saveImage(file, ext));
    pending = save;
    try {
      await save;
    } finally {
      if (pending === save) pending = undefined;
    }
  }

  async function saveImage(file: File, ext: string) {
    if (disposed || options.isRemote()) return;
    try {
      const bytes = await file.arrayBuffer();
      if (disposed || options.isRemote()) return;
      const path = await invoke<string>("save_clipboard_image", { bytesBase64: toBase64(new Uint8Array(bytes)), ext });
      if (disposed || options.isRemote()) return;
      pastingImage = true;
      pastePaths([path]);
    } catch (error) {
      if (!disposed && !options.isRemote()) {
        options.notSent(`Cannot paste the clipboard image. ${error instanceof Error ? error.message : String(error)}`);
      }
    } finally {
      pastingImage = false;
    }
  }

  element.addEventListener("paste", onPaste, true);
  return () => {
    disposed = true;
    input.dispose();
    binary.dispose();
    element.removeEventListener("paste", onPaste, true);
    unregister();
  };
}
