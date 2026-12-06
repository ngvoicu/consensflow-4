// @vitest-environment jsdom
// Capability-gated CF3 migration button and ImportCf3Dialog flow (`A2-19`, `#12`).

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { Link, LinkState } from "../host/link";
import { App } from "./App";
import { ImportCf3Dialog } from "./dialogs/ImportCf3Dialog";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
});

function makeLink(capabilities: string[]): { link: Link; requests: HostRequest[] } {
  const requests: HostRequest[] = [];
  const state: LinkState = {
    kind: "connected",
    hostVersion: "4.0.0-alpha.2",
    since: 1,
    host: {
      hostId: "h1",
      bootId: "b1",
      os: "macos",
      arch: "aarch64",
      hostname: "mac",
      homeDir: "/Users/test",
      pathSep: "/",
      capabilities,
    },
  };
  const link: Link = {
    state: () => state,
    onState: () => () => undefined,
    onEvent: () => () => undefined,
    request: async (req): Promise<HostResponse> => {
      requests.push(req);
      if (req.op === "board" && req.call.call === "projectList") {
        return { kind: "board", reply: { reply: "projects", projects: [] } };
      }
      if (req.op === "migrationPreviewCf3") {
        return {
          kind: "migrationPreviewCf3",
          db_path: "/Users/test/.consensflow/consensflow.db",
          projects: [
            {
              cf3Id: 1,
              name: "Alpha",
              dir: "/work/alpha",
              description: "Main",
              dirExists: true,
              alreadyExists: false,
              importable: true,
              members: [
                { name: "chief", role: "chief", tier: null, harness: "claude", model: null, effort: null, ownHands: true, backupOf: null },
                { name: "w1", role: "worker", tier: "standard", harness: "codex", model: null, effort: null, ownHands: false, backupOf: null },
              ],
              warnings: ["Flattened multi-role @w1 to primary role worker."],
            },
            {
              cf3Id: 2,
              name: "Existing",
              dir: "/work/existing",
              description: null,
              dirExists: true,
              alreadyExists: true,
              importable: false,
              members: [],
              warnings: ["A CF4 project already uses this folder; will skip without overwriting."],
            },
          ],
        };
      }
      if (req.op === "migrationImportCf3") {
        return {
          kind: "migrationImportCf3",
          imported: [
            { cf3Id: 1, slug: "alpha", name: "Alpha", dir: "/work/alpha", membersImported: 2, warnings: [] },
          ],
          skipped: [],
        };
      }
      return { kind: "ok" };
    },
  };
  return { link, requests };
}

async function mount(node: React.ReactNode) {
  const el = document.createElement("div");
  document.body.append(el);
  root = createRoot(el);
  await act(async () => root?.render(node));
  return el;
}

describe("CF3 migration UI (A2-19)", () => {
  it("hides 'Import from CF3…' when host does not advertise cf3-import capability", async () => {
    const { link } = makeLink(["range-negotiation", "fs-browse"]);
    const el = await mount(<App link={link} />);
    const buttons = [...el.querySelectorAll("button")].map((b) => b.textContent);
    expect(buttons).not.toContain("Import from CF3…");
  });

  it("shows 'Import from CF3…' ONLY when host advertises cf3-import capability", async () => {
    const { link } = makeLink(["range-negotiation", "cf3-import"]);
    const el = await mount(<App link={link} />);
    const buttons = [...el.querySelectorAll("button")].map((b) => b.textContent);
    expect(buttons).toContain("Import from CF3…");
  });

  it("previews CF3 projects, disables already-imported ones, and imports selected paused", async () => {
    const { link, requests } = makeLink(["cf3-import"]);
    let importedSummary = "";
    const el = await mount(
      <ImportCf3Dialog
        bridge={link}
        onImported={(_imported, summary) => {
          importedSummary = summary;
        }}
        onClose={() => undefined}
      />,
    );

    expect(requests.some((r) => r.op === "migrationPreviewCf3")).toBe(true);
    const checks = [...el.querySelectorAll<HTMLInputElement>("input[type='checkbox']")];
    expect(checks.length).toBe(2);
    expect(checks[0]?.checked).toBe(true);
    expect(checks[0]?.disabled).toBe(false);
    expect(checks[1]?.checked).toBe(false);
    expect(checks[1]?.disabled).toBe(true);
    expect(el.textContent).toContain("Flattened multi-role @w1");

    const importBtn = [...el.querySelectorAll("button")].find((b) => b.textContent?.startsWith("Import selected"));
    expect(importBtn?.textContent).toBe("Import selected (1)");
    await act(async () => importBtn?.click());

    const importReq = requests.find((r) => r.op === "migrationImportCf3");
    expect(importReq).toEqual({
      op: "migrationImportCf3",
      db_path: "/Users/test/.consensflow/consensflow.db",
      project_dirs: ["/work/alpha"],
    });
    expect(importedSummary).toContain("Imported 1 project from CF3 (paused).");
    expect(el.querySelector(".import-cf3-result")?.textContent).toContain("Alpha");
  });
});
