// @vitest-environment jsdom
// Targeted RM-07 / RM-08 UI regressions: remote FolderPickerDialog browsing/validation and
// ephemeral LoginTerminalDialog spawn & cleanup.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { HostRequest } from "../bindings/HostRequest";
import type { Bridge } from "../host/bridge";
import { FolderPickerDialog } from "./dialogs/FolderPickerDialog";
import { LoginTerminalDialog } from "./dialogs/LoginTerminalDialog";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};
window.matchMedia ??= (() =>
  ({
    matches: false,
    media: "",
    onchange: null,
    addListener: () => undefined,
    removeListener: () => undefined,
    addEventListener: () => undefined,
    removeEventListener: () => undefined,
    dispatchEvent: () => false,
  }) as MediaQueryList);
globalThis.ResizeObserver ??= class {
  observe() {}
  unobserve() {}
  disconnect() {}
};

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
});

describe("Remote Machines Phase 2 dialogs (RM-07, RM-08)", () => {
  it("FolderPickerDialog browses remote host directories and validates via fsCheck", async () => {
    const seen: HostRequest[] = [];
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req) => {
        seen.push(req);
        if (req.op === "fsRoots") {
          return { kind: "fsRoots", home: "/home/alice", path_sep: "/", roots: [{ label: "Home", path: "/home/alice" }] };
        }
        if (req.op === "fsList") {
          if (req.path === "~" || req.path === "/home/alice") {
            return {
              kind: "fsList",
              path: "/home/alice",
              parent: "/home",
              entries: [
                { name: "work", path: "/home/alice/work", isDir: true },
                { name: "notes.txt", path: "/home/alice/notes.txt", isDir: false },
              ],
              next_cursor: null,
              error: null,
            };
          }
          return { kind: "fsList", path: req.path, parent: "/home/alice", entries: [], next_cursor: null, error: null };
        }
        if (req.op === "fsCheck") {
          return { kind: "fsCheck", path: req.path, exists: true, is_dir: true, readable: true, writable: true, error: null };
        }
        return { kind: "ok" };
      },
    };
    const picked: string[] = [];
    const at = document.createElement("div");
    document.body.append(at);
    root = createRoot(at);
    await act(async () => {
      root?.render(
        <FolderPickerDialog
          bridge={bridge}
          hostLabel="linux-box"
          onPick={(p) => picked.push(p)}
          onClose={() => undefined}
        />,
      );
    });
    // Only directories are listed (notes.txt hidden from folder picker).
    const workBtn = [...at.querySelectorAll("button")].find((b) => b.textContent === "work");
    expect(workBtn).toBeTruthy();
    expect(at.textContent).not.toContain("notes.txt");
    await act(async () => workBtn?.click());
    const useBtn = [...at.querySelectorAll("button")].find((b) => b.textContent === "Use this folder");
    await act(async () => useBtn?.click());
    expect(picked).toEqual(["/home/alice/work"]);
    expect(seen.some((r) => r.op === "fsCheck" && r.path === "/home/alice/work")).toBe(true);
  });

  it("LoginTerminalDialog spawns a private login pane and kills it on unmount", async () => {
    const seen: HostRequest[] = [];
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req) => {
        seen.push(req);
        if (req.op === "loginPaneSpawn") {
          return { kind: "paneSpawned", pane_id: "login-1" };
        }
        if (req.op === "paneAttach") {
          return {
            kind: "paneAttached",
            pane: { paneId: "login-1", alive: true, exitCode: null, cols: 100, rows: 28, seq: 0, rootStatus: null, subStatuses: [] },
            replay_base64: "",
            replay_end_seq: 0,
            truncated: false,
            attach: 1,
            replay_chunked: false,
          };
        }
        return { kind: "ok" };
      },
    };
    const at = document.createElement("div");
    document.body.append(at);
    root = createRoot(at);
    await act(async () => {
      root?.render(<LoginTerminalDialog bridge={bridge} harnessId="codex" hostLabel="zeewin2" onClose={() => undefined} />);
    });
    expect(seen.some((r) => r.op === "loginPaneSpawn" && r.harness === "codex" && r.cols === 120 && r.rows === 36)).toBe(true);
    expect(at.querySelector("dialog.login-terminal")).not.toBeNull();
    expect(at.querySelector("button[aria-label='Close sign-in terminal']")).not.toBeNull();
    await act(async () => {
      root?.unmount();
      root = null;
    });
    expect(seen.some((r) => r.op === "paneKill" && r.pane_id === "login-1")).toBe(true);
  });
});
