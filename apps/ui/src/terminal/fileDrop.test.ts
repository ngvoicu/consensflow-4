// @vitest-environment jsdom
import { PhysicalPosition } from "@tauri-apps/api/dpi";
import { afterEach, describe, expect, it, vi } from "vitest";
import { attachTerminalFiles, dispatchDragDrop, extractClipboardImage, formatDroppedPaths } from "./fileDrop";
import { sendOnlyThePersonsInput } from "./personsInput";

const { invoke, listen } = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("@tauri-apps/api/webview", () => ({ getCurrentWebview: () => ({ onDragDropEvent: listen }) }));

const cleanups: (() => void)[] = [];
afterEach(() => {
  for (const cleanup of cleanups.splice(0)) cleanup();
  vi.restoreAllMocks();
  vi.clearAllMocks();
  vi.unstubAllGlobals();
});

describe("paths for the terminal", () => {
  it("quotes POSIX paths individually, including apostrophes and shell punctuation", () => {
    expect(formatDroppedPaths(["~/a-B_c.1:@", "/a b/it's", "/$(run);&"], false))
      .toBe("~/a-B_c.1:@ '/a b/it'\\''s' '/$(run);&'");
  });

  it("quotes Windows paths and escapes PowerShell interpolation", () => {
    expect(formatDroppedPaths(["C:\\a.png", "D:\\a b", "C:\\a&b", "C:\\$(x)`"], true))
      .toBe('C:\\a.png "D:\\a b" "C:\\a&b" "C:\\`$(x)``"');
  });

  it("recognizes drive and UNC paths per file even on a non-Windows host", () => {
    const paths = ["C:\\My Files\\a.png", "d:/work/a&b", "\\\\server\\team share\\b.jpg"];
    const expected = '"C:\\My Files\\a.png" "d:/work/a&b" "\\\\server\\team share\\b.jpg"';
    expect(formatDroppedPaths(paths)).toBe(expected);
    expect(formatDroppedPaths([...paths, "/a b"], false)).toBe(expected + " '/a b'");
    expect(formatDroppedPaths(["relative path"], true)).toBe('"relative path"');
  });

  it("strips all C0 controls and DEL, omitting empty paths", () => {
    for (const windows of [true, false]) {
      const controls = String.fromCharCode(...Array.from({ length: 32 }, (_, i) => i), 127);
      expect(formatDroppedPaths(["/a" + controls + "b", "\r\n", "/c"], windows)).toBe("/ab /c");
    }
  });
});

function clipboard(file: File, text = "", filesOnly = false): DataTransfer {
  return {
    getData: (type: string) => type === "text/plain" ? text : "",
    items: filesOnly ? [] : [{ kind: "file", type: file.type, getAsFile: () => file }],
    files: filesOnly ? [file] : [],
  } as unknown as DataTransfer;
}

function screenshot() {
  const file = new File(["abc"], "screenshot.png", { type: "image/png" });
  return Object.assign(file, { arrayBuffer: vi.fn(async () => new Uint8Array([0x89, 0x50, 0x4e]).buffer) });
}

describe("clipboard content", () => {
  it.each([
    ["image/png", "png"], ["image/jpeg", "jpg"], ["image/webp", "webp"], ["image/gif", "gif"],
  ])("recognizes %s in items and in files", (type, ext) => {
    const file = new File(["abc"], "ignored", { type });
    expect(extractClipboardImage(clipboard(file))).toEqual({ file, ext });
    expect(extractClipboardImage(clipboard(file, "", true))).toEqual({ file, ext });
  });

  it("accepts Finder's filename alongside an image but leaves paragraph text to xterm", () => {
    const file = new File(["abc"], "shot.png", { type: "image/png" });
    for (const filesOnly of [true, false]) {
      expect(extractClipboardImage(clipboard(file, "shot.png", filesOnly))).toEqual({ file, ext: "png" });
      expect(extractClipboardImage(clipboard(file, " shot.png\n", filesOnly))).toEqual({ file, ext: "png" });
      expect(extractClipboardImage(clipboard(file, "some paragraph text", filesOnly))).toBeNull();
    }
  });

  it("leaves missing, mixed and unsupported clipboard data alone", () => {
    expect(extractClipboardImage(null)).toBeNull();
    expect(extractClipboardImage(clipboard(screenshot(), " "))).toBeNull();
    expect(extractClipboardImage(clipboard(new File([], "x.png", { type: "image/svg+xml" })))).toBeNull();
  });
});

function pane(left = 0, remote = false) {
  const host = document.createElement("div");
  const input = host.appendChild(document.createElement("textarea"));
  host.getBoundingClientRect = () => new DOMRect(left, 10, 100, 40);
  let type!: (data: string) => void;
  let binary!: (data: string) => void;
  const terminal = {
    focus: vi.fn(),
    paste: vi.fn((path: string) => type(path)),
    onData(listener: typeof type) { type = listener; return { dispose: vi.fn() }; },
    onBinary(listener: typeof binary) { binary = listener; return { dispose: vi.fn() }; },
  };
  const sent: string[] = [];
  const handlers = {
    typed: (data: Uint8Array) => sent.push(String.fromCharCode(...data)),
    isRemote: vi.fn(() => remote), setHovered: vi.fn(), notSent: vi.fn(),
  };
  const detach = attachTerminalFiles(host, terminal, handlers);
  cleanups.push(detach);
  const normalPaste = vi.fn();
  input.addEventListener("paste", normalPaste);
  function pasteEvent(data: DataTransfer) {
    const event = new Event("paste", { bubbles: true, cancelable: true });
    Object.defineProperty(event, "clipboardData", { value: data });
    input.dispatchEvent(event);
    return event;
  }
  return { ...terminal, ...handlers, host, input, detach, normalPaste, pasteEvent, type, binary, sent };
}

function deferredSave() {
  let resolve!: (path: string) => void;
  let reject!: (error: Error) => void;
  invoke.mockReturnValueOnce(new Promise<string>((ok, fail) => { resolve = ok; reject = fail; }));
  return { resolve, reject };
}

describe("webview drag and drop", () => {
  it("shares one native listener and routes physical positions to one pane at a time", () => {
    vi.stubGlobal("__TAURI_INTERNALS__", {});
    listen.mockResolvedValue(vi.fn());
    vi.stubGlobal("devicePixelRatio", 2);
    const left = pane();
    const right = pane(100);
    expect(listen).toHaveBeenCalledTimes(1);
    const native = listen.mock.calls[0]![0];
    const paths = ["/one", "/two files"];
    native({ payload: { type: "enter", paths, position: new PhysicalPosition(110, 60) } });
    expect(left.setHovered).toHaveBeenLastCalledWith(true);
    expect(right.setHovered).toHaveBeenLastCalledWith(false);
    native({ payload: { type: "over", position: new PhysicalPosition(200, 60) } });
    expect(left.setHovered).toHaveBeenLastCalledWith(false);
    expect(right.setHovered).toHaveBeenLastCalledWith(true);
    native({ payload: { type: "drop", paths, position: new PhysicalPosition(250, 60) } });
    expect(right.setHovered).toHaveBeenLastCalledWith(false);
    expect(right.focus).toHaveBeenCalledOnce();
    expect(right.paste).toHaveBeenCalledExactlyOnceWith(formatDroppedPaths(paths));
    expect(left.paste).not.toHaveBeenCalled();
  });

  it("clears on leave and ignores drops outside, behind a dialog or after removal", () => {
    const local = pane();
    const position = new PhysicalPosition(20, 20);
    const drop = { type: "drop" as const, position, paths: ["/a"] };
    dispatchDragDrop({ type: "over", position });
    expect(local.setHovered).toHaveBeenLastCalledWith(true);
    dispatchDragDrop({ type: "leave" });
    expect(local.setHovered).toHaveBeenLastCalledWith(false);
    dispatchDragDrop({ ...drop, position: new PhysicalPosition(20, 80) });
    Object.defineProperty(document, "elementFromPoint", { configurable: true, value: () => document.body });
    cleanups.push(() => { Reflect.deleteProperty(document, "elementFromPoint"); });
    dispatchDragDrop(drop);
    local.detach();
    Reflect.deleteProperty(document, "elementFromPoint");
    dispatchDragDrop(drop);
    expect(local.paste).not.toHaveBeenCalled();
  });

  it("refuses a local path in a remote pane", () => {
    const remote = pane(0, true);
    dispatchDragDrop({ type: "drop", position: new PhysicalPosition(20, 20), paths: ["/secret"] });
    expect(remote.notSent).toHaveBeenCalledWith("Cannot drop local files into a remote terminal.");
    expect(remote.focus).not.toHaveBeenCalled();
    expect(remote.paste).not.toHaveBeenCalled();
  });
});

describe("image paste on the terminal host", () => {
  it("captures an image before xterm and pastes the saved path once", async () => {
    const local = pane();
    invoke.mockResolvedValue("/my folder/a.png");
    expect(local.pasteEvent(clipboard(screenshot())).defaultPrevented).toBe(true);
    expect(local.normalPaste).not.toHaveBeenCalled();
    await vi.waitFor(() => expect(local.paste).toHaveBeenCalledExactlyOnceWith(formatDroppedPaths(["/my folder/a.png"])));
    expect(invoke).toHaveBeenCalledExactlyOnceWith("save_clipboard_image", { bytesBase64: "iVBO", ext: "png" });
    expect(local.focus).toHaveBeenCalledBefore(local.paste);
  });

  it("never intercepts Ctrl+V or a paste with plain text", () => {
    const local = pane();
    const file = screenshot();
    const key = new KeyboardEvent("keydown", { bubbles: true, cancelable: true, key: "v", ctrlKey: true });
    expect(local.input.dispatchEvent(key)).toBe(true);
    local.type("\x16");
    expect(local.sent).toEqual(["\x16"]);
    expect(local.pasteEvent(clipboard(file, "text")).defaultPrevented).toBe(false);
    expect(local.normalPaste).toHaveBeenCalledOnce();
    expect(file.arrayBuffer).not.toHaveBeenCalled();
    expect(local.paste).not.toHaveBeenCalled();
  });

  it("refuses remote and oversized images before reading any bytes", () => {
    const file = screenshot();
    const remote = pane(0, true);
    expect(remote.pasteEvent(clipboard(file)).defaultPrevented).toBe(true);
    expect(remote.notSent).toHaveBeenCalledWith("Cannot paste a local clipboard image into a remote terminal.");
    Object.defineProperty(file, "size", { value: 25 * 1024 * 1024 + 1 });
    const local = pane();
    expect(local.pasteEvent(clipboard(file)).defaultPrevented).toBe(true);
    expect(local.notSent).toHaveBeenCalledWith(expect.stringContaining("25 MiB"));
    expect(file.arrayBuffer).not.toHaveBeenCalled();
    local.type("\r");
    expect(local.sent).toEqual(["\r"]);
  });

  it("reports a failed save and releases buffered and future input", async () => {
    const save = deferredSave();
    const local = pane();
    local.pasteEvent(clipboard(screenshot()));
    local.type("fallback\r");
    await vi.waitFor(() => expect(invoke).toHaveBeenCalledOnce());
    expect(local.sent).toEqual([]);
    save.reject(new Error("disk full"));
    await vi.waitFor(() => expect(local.notSent).toHaveBeenCalledWith(expect.stringContaining("disk full")));
    expect(local.paste).not.toHaveBeenCalled();
    local.type("next");
    expect(local.sent).toEqual(["fallback\r", "next"]);
  });

  it.each([false, true])("sends consecutive images and intervening input in order (binary between: %s)", async (between) => {
    const first = deferredSave();
    const second = deferredSave();
    const local = pane();
    local.pasteEvent(clipboard(screenshot()));
    if (between) local.binary("\xff");
    local.pasteEvent(clipboard(screenshot()));
    local.type("\r");
    await vi.waitFor(() => expect(invoke).toHaveBeenCalledOnce());
    expect(local.sent).toEqual([]);
    first.resolve("/one.png");
    await vi.waitFor(() => expect(invoke).toHaveBeenCalledTimes(2));
    const beforeSecond = between ? ["/one.png", "\xff"] : ["/one.png"];
    expect(local.sent).toEqual(beforeSecond);
    second.resolve("/two.png");
    await vi.waitFor(() => expect(local.sent).toEqual([...beforeSecond, "/two.png", "\r"]));
  });

  it("discards the pending path and queued keys on disposal", async () => {
    const save = deferredSave();
    const local = pane();
    local.pasteEvent(clipboard(screenshot()));
    local.type("\r");
    await vi.waitFor(() => expect(invoke).toHaveBeenCalledOnce());
    local.detach();
    save.resolve("/late.png");
    // Let the save and all its queued input callbacks settle before checking absence.
    await new Promise<void>((done) => setImmediate(done));
    expect(local.sent).toEqual([]);
    expect(local.paste).not.toHaveBeenCalled();
  });

  it.each(["removed", "remote"])("ignores a late save when the pane is %s", async (change) => {
    const local = pane();
    invoke.mockImplementation(async () => {
      if (change === "removed") local.detach();
      else local.isRemote.mockReturnValue(true);
      return "/secret";
    });
    local.pasteEvent(clipboard(screenshot()));
    await vi.waitFor(() => expect(invoke).toHaveBeenCalledOnce());
    expect(local.paste).not.toHaveBeenCalled();
    expect(local.focus).not.toHaveBeenCalled();
  });
});

async function xterm() {
  // Supply just the textarea used by xterm's paste function without starting a renderer.
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  const { Terminal } = await import("@xterm/xterm");
  const term = new Terminal();
  cleanups.push(() => term.dispose());
  (term as unknown as { _core: { textarea: HTMLTextAreaElement } })._core.textarea = document.createElement("textarea");
  sendOnlyThePersonsInput(term);
  return term;
}

it.each([false, true])("sends the saved path before typing and Enter (bracketed: %s)", async (bracketed) => {
  const term = await xterm();
  const local = pane();
  term.onData(local.type);
  local.paste.mockImplementation((path) => term.paste(path));
  if (bracketed) await new Promise<void>((done) => term.write("\x1b[?2004h", done));
  const save = deferredSave();
  local.pasteEvent(clipboard(screenshot()));
  term.input("check this", true);
  term.input("\r", true);
  await vi.waitFor(() => expect(invoke).toHaveBeenCalledOnce());
  expect(local.sent).toEqual([]);
  const path = "/tmp/paste-1.png";
  save.resolve(path);
  const expected = bracketed ? "\x1b[200~" + path + "\x1b[201~" : path;
  await vi.waitFor(() => expect(local.sent).toEqual([expected, "check this", "\r"]));
});

it("xterm 6 forwards terminal.paste as user input and honors bracketed paste mode", async () => {
  const term = await xterm();
  const sent: string[] = [];
  term.onData((data) => sent.push(data));
  term.paste("/one");
  await new Promise<void>((done) => term.write("\x1b[?2004h", done));
  term.paste("/two");
  expect(sent).toEqual(["/one", "\x1b[200~/two\x1b[201~"]);
});
