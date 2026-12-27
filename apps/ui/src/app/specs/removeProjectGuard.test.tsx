// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { BoardCall } from "../../bindings/BoardCall";
import type { HostResponse } from "../../bindings/HostResponse";
import type { NativeSpecSummary } from "../../bindings/NativeSpecSummary";
import type { ProjectView } from "../../bindings/ProjectView";
import type { Bridge } from "../../host/bridge";
import { RemoveProjectDialog } from "../ProjectDialogs";
import { setExportSaverForTests, type ExportPayload, type ExportSaveResult, type SaveExportOptions } from "./exportBundle";

beforeAll(() => {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  HTMLDialogElement.prototype.showModal ??= function showModal(this: HTMLDialogElement) {
    this.setAttribute("open", "");
  };
  HTMLDialogElement.prototype.close ??= function close(this: HTMLDialogElement) {
    this.removeAttribute("open");
  };
});

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
  setExportSaverForTests(null);
  vi.restoreAllMocks();
  delete (window as unknown as Record<string, unknown>).showSaveFilePicker;
});

async function flush(turns = 5): Promise<void> {
  for (let i = 0; i < turns; i += 1) {
    await act(async () => {
      await Promise.resolve();
    });
  }
}

async function mount(element: React.ReactElement): Promise<HTMLElement> {
  const page = document.createElement("div");
  document.body.append(page);
  root = createRoot(page);
  await act(async () => {
    root?.render(element);
  });
  await flush();
  return page;
}

const PROJECT: ProjectView = {
  slug: "acme",
  name: "Acme",
  dir: "/work/acme",
  description: null,
  paused: true,
};

const TWO_SPECS: NativeSpecSummary[] = [
  {
    slug: "auth",
    title: "Auth",
    status: "active",
    priority: "high",
    objective: "Auth objective",
    progress: { criteriaTotal: 2, criteriaAccepted: 1, criteriaRecheck: 0, tasksTotal: 1, tasksFinished: 0, tasksActive: 1, tasksCancelled: 0 },
    createdAtMs: 1_700_000_000_000,
    updatedAtMs: 1_700_000_000_000,
  },
  {
    slug: "billing",
    title: "Billing",
    status: "paused",
    priority: "medium",
    objective: "Billing objective",
    progress: { criteriaTotal: 1, criteriaAccepted: 0, criteriaRecheck: 0, tasksTotal: 0, tasksFinished: 0, tasksActive: 0, tasksCancelled: 0 },
    createdAtMs: 1_700_000_000_000,
    updatedAtMs: 1_700_000_000_000,
  },
];

function makeDeleteBridge({
  specs = TWO_SPECS,
  listError = null,
  exportError = null,
  exportWarnings = [],
  emptyExportFiles = false,
}: {
  specs?: NativeSpecSummary[];
  listError?: string | null;
  exportError?: string | null;
  exportWarnings?: string[];
  emptyExportFiles?: boolean;
} = {}) {
  const calls: BoardCall[] = [];
  const bridge: Bridge = {
    onEvent: () => () => undefined,
    request: async (req): Promise<HostResponse> => {
      if (req.op !== "board") return { kind: "ok" };
      calls.push(req.call);
      if (req.call.call === "nativeSpecList") {
        if (listError) return { kind: "error", code: "refused", message: listError };
        return { kind: "board", reply: { reply: "nativeSpecs", specs } };
      }
      if (req.call.call === "nativeSpecExport") {
        if (exportError) return { kind: "error", code: "export-err", message: exportError };
        return {
          kind: "board",
          reply: {
            reply: "nativeSpecExport",
            bundle: {
              projectSlug: PROJECT.slug,
              exportedAtMs: 1_700_000_000_000,
              specCount: specs.length,
              files: emptyExportFiles
                ? []
                : [
                    { path: "INDEX.md", content: "# Index\n" },
                    { path: "auth/SPEC.md", content: "# Auth\n" },
                    { path: "billing/SPEC.md", content: "# Billing\n" },
                  ],
              ...(exportWarnings.length > 0 ? { warnings: exportWarnings } : {}),
            },
          },
        };
      }
      if (req.call.call === "projectRemove") {
        return {
          kind: "board",
          reply: { reply: "projectRemoved", project: PROJECT, ended: [], all_ended: true },
        };
      }
      return { kind: "ok" };
    },
  };
  return { bridge, calls };
}

function actionLabels(page: ParentNode): string[] {
  return [...page.querySelectorAll<HTMLButtonElement>(".dialog-actions button")].map((b) => b.textContent ?? "");
}

function buttonNamed(page: ParentNode, label: string): HTMLButtonElement {
  const found = [...page.querySelectorAll<HTMLButtonElement>("button")].find((b) => b.textContent === label);
  if (!found) throw new Error(`Button "${label}" not found`);
  return found;
}

describe('Atomic "Export specs and delete" Permanent Project Removal Guard (`NS-04`)', () => {
  it("hides the native-specs warning and export button when the project has 0 specs or an older unsupported host", async () => {
    const zeroHost = makeDeleteBridge({ specs: [] });
    const pageZero = await mount(
      <RemoveProjectDialog bridge={zeroHost.bridge} project={PROJECT} onRemoved={vi.fn()} onClose={vi.fn()} />,
    );
    expect(pageZero.querySelector(".remove-specs-warning")).toBeNull();
    expect(actionLabels(pageZero)).toEqual(["Cancel", "Remove project"]);
    expect(buttonNamed(pageZero, "Remove project").disabled).toBe(false);

    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();

    const legacyHost = makeDeleteBridge({ listError: "This host does not support native specs. Nothing was sent." });
    const pageLegacy = await mount(
      <RemoveProjectDialog bridge={legacyHost.bridge} project={PROJECT} onRemoved={vi.fn()} onClose={vi.fn()} />,
    );
    expect(pageLegacy.querySelector(".remove-specs-warning")).toBeNull();
    expect(actionLabels(pageLegacy)).toEqual(["Cancel", "Remove project"]);
    expect(buttonNamed(pageLegacy, "Remove project").disabled).toBe(false);
  });

  it("refuses deletion with real default fallback (no showSaveFilePicker, no saveExport mock) — ZERO projectRemove calls", async () => {
    // Ensure jsdom has no showSaveFilePicker and uses the real defaultSaveExport path
    expect((window as unknown as Record<string, unknown>).showSaveFilePicker).toBeUndefined();
    const clickSpy = vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(() => undefined);
    const host = makeDeleteBridge();
    const onRemoved = vi.fn();
    const onClose = vi.fn();

    const page = await mount(
      <RemoveProjectDialog bridge={host.bridge} project={PROJECT} onRemoved={onRemoved} onClose={onClose} />,
    );

    await act(async () => {
      buttonNamed(page, "Export specs and delete").click();
    });
    await flush();

    expect(host.calls.some((c) => c.call === "nativeSpecExport")).toBe(true);
    expect(host.calls.some((c) => c.call === "projectRemove")).toBe(false);
    expect(clickSpy).not.toHaveBeenCalled();
    expect(onRemoved).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
    const alertText = page.querySelector('[role="alert"]')?.textContent ?? "";
    expect(alertText).toContain("cannot confirm");
    expect(alertText).toContain("cf4 spec export --out");
    expect(alertText).toContain("kept intact");
  });

  it("keeps Remove project disabled while nativeSpecList is pending and on timeout error, recovering cleanly on Retry", async () => {
    const calls: BoardCall[] = [];
    let attempt = 0;
    let releaseFirst!: (res: HostResponse) => void;
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req): Promise<HostResponse> => {
        if (req.op !== "board") return { kind: "ok" };
        calls.push(req.call);
        if (req.call.call === "nativeSpecList") {
          attempt += 1;
          if (attempt === 1) {
            return new Promise<HostResponse>((resolve) => {
              releaseFirst = resolve;
            });
          }
          return { kind: "board", reply: { reply: "nativeSpecs", specs: TWO_SPECS } };
        }
        return { kind: "ok" };
      },
    };

    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    await act(async () => {
      root?.render(<RemoveProjectDialog bridge={bridge} project={PROJECT} canNativeSpecs onRemoved={vi.fn()} onClose={vi.fn()} />);
    });

    // 1. Pending state: checking notice shown and Remove project disabled
    expect(page.textContent).toContain("Checking for host-stored specs…");
    const removeBtnPending = buttonNamed(page, "Remove project");
    expect(removeBtnPending.disabled).toBe(true);
    await act(async () => {
      removeBtnPending.click();
    });
    expect(calls.some((c) => c.call === "projectRemove")).toBe(false);

    // 2. Timeout error: alert + Retry + Export specs and delete; Remove project stays disabled!
    await act(async () => {
      releaseFirst({ kind: "error", code: "timeout", message: "Request timed out" });
    });
    await flush();
    expect(page.querySelector('[role="alert"]')?.textContent).toContain("Request timed out");
    expect(buttonNamed(page, "Remove project").disabled).toBe(true);
    expect(buttonNamed(page, "Export specs and delete").disabled).toBe(false);
    await act(async () => {
      buttonNamed(page, "Remove project").click();
    });
    expect(calls.some((c) => c.call === "projectRemove")).toBe(false);

    // 3. Retry recovers cleanly and reveals the 2-spec warning + unlocked controls
    await act(async () => {
      buttonNamed(page, "Retry").click();
    });
    await flush();
    expect(page.querySelector(".remove-specs-warning")?.textContent).toContain("2 host-stored native specs");
    expect(buttonNamed(page, "Remove project").disabled).toBe(false);
    expect(buttonNamed(page, "Export specs and delete").disabled).toBe(false);
  });

  it("never downgrades host/data errors containing 'Unsupported' to unsupported-host when canNativeSpecs is true or unknown", async () => {
    const storedErr = "Unsupported spec status in stored record";

    // When canNativeSpecs === true: even an error mentioning "unsupported" keeps Remove project disabled.
    const supportedHost = makeDeleteBridge({ listError: storedErr });
    const pageSupported = await mount(
      <RemoveProjectDialog
        bridge={supportedHost.bridge}
        project={PROJECT}
        canNativeSpecs
        onRemoved={vi.fn()}
        onClose={vi.fn()}
      />,
    );
    expect(pageSupported.querySelector('[role="alert"]')?.textContent).toContain(storedErr);
    expect(buttonNamed(pageSupported, "Remove project").disabled).toBe(true);
    expect(buttonNamed(pageSupported, "Retry").disabled).toBe(false);
    expect(buttonNamed(pageSupported, "Export specs and delete").disabled).toBe(false);
    await act(async () => {
      buttonNamed(pageSupported, "Remove project").click();
    });
    expect(supportedHost.calls.some((c) => c.call === "projectRemove")).toBe(false);

    // Even when canNativeSpecs is omitted/unknown, generic "Unsupported ..." data errors still gate deletion.
    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();

    const unknownHost = makeDeleteBridge({ listError: storedErr });
    const pageUnknown = await mount(
      <RemoveProjectDialog
        bridge={unknownHost.bridge}
        project={PROJECT}
        onRemoved={vi.fn()}
        onClose={vi.fn()}
      />,
    );
    expect(pageUnknown.querySelector('[role="alert"]')?.textContent).toContain(storedErr);
    expect(buttonNamed(pageUnknown, "Remove project").disabled).toBe(true);
    expect(buttonNamed(pageUnknown, "Retry").disabled).toBe(false);
    await act(async () => {
      buttonNamed(pageUnknown, "Remove project").click();
    });
    expect(unknownHost.calls.some((c) => c.call === "projectRemove")).toBe(false);
  });

  it("stops for explicit owner review when export returns warnings, saving and deleting ONLY after Continue export and delete", async () => {
    const host = makeDeleteBridge({
      exportWarnings: ["Skipped unsupported binary attachment: wireframe.psd"],
    });
    const onRemoved = vi.fn();
    const onClose = vi.fn();
    const saveExport = vi.fn(
      async (payload: ExportPayload, opts?: SaveExportOptions): Promise<ExportSaveResult> => {
        expect(opts?.requireConfirmed).toBe(true);
        return { ok: true, filename: payload.filename, confirmed: true };
      },
    );

    const page = await mount(
      <RemoveProjectDialog
        bridge={host.bridge}
        project={PROJECT}
        onRemoved={onRemoved}
        onClose={onClose}
        saveExport={saveExport}
      />,
    );

    // Step 1: Click "Export specs and delete" -> fetches bundle, STOPS for warning review!
    await act(async () => {
      buttonNamed(page, "Export specs and delete").click();
    });
    await flush();

    expect(host.calls.filter((c) => c.call === "nativeSpecExport")).toHaveLength(1);
    expect(saveExport).not.toHaveBeenCalled();
    expect(host.calls.some((c) => c.call === "projectRemove")).toBe(false);
    expect(onRemoved).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
    expect(page.querySelector(".remove-specs-warnings-list")?.textContent).toContain("wireframe.psd");
    expect(actionLabels(page)).toEqual(["Cancel", "Continue export and delete", "Remove project"]);

    // Step 2: Owner reviews warnings and clicks "Continue export and delete" -> saves & deletes
    await act(async () => {
      buttonNamed(page, "Continue export and delete").click();
    });
    await flush();

    expect(saveExport).toHaveBeenCalledOnce();
    expect(host.calls.map((c) => c.call)).toEqual(["nativeSpecList", "nativeSpecExport", "projectRemove"]);
    expect(onRemoved).toHaveBeenCalledWith(
      "Exported specs to acme-specs.zip (1 export warning) and removed Acme from ConsensFlow. Its folder on disk was not touched.",
    );
    expect(onClose).toHaveBeenCalledOnce();
  });

  it("warns clearly when native specs exist and NEVER calls projectRemove if export RPC fails", async () => {
    const host = makeDeleteBridge({ exportError: "database busy" });
    const onRemoved = vi.fn();
    const onClose = vi.fn();
    const saveExport = vi.fn(async (): Promise<ExportSaveResult> => ({ ok: true, filename: "acme-specs.zip", confirmed: true }));

    const page = await mount(
      <RemoveProjectDialog
        bridge={host.bridge}
        project={PROJECT}
        onRemoved={onRemoved}
        onClose={onClose}
        saveExport={saveExport}
      />,
    );

    expect(page.querySelector(".remove-specs-warning")?.textContent).toContain("2 host-stored native specs");
    expect(actionLabels(page)).toEqual(["Cancel", "Export specs and delete", "Remove project"]);

    await act(async () => {
      buttonNamed(page, "Export specs and delete").click();
    });
    await flush();

    expect(host.calls.some((c) => c.call === "nativeSpecExport")).toBe(true);
    expect(host.calls.some((c) => c.call === "projectRemove")).toBe(false);
    expect(saveExport).not.toHaveBeenCalled();
    expect(onRemoved).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
    expect(page.querySelector('[role="alert"]')?.textContent).toContain("kept intact");
  });

  it("NEVER calls projectRemove if the user cancels the save dialog", async () => {
    const host = makeDeleteBridge();
    const onRemoved = vi.fn();
    const onClose = vi.fn();
    const saveExport = vi.fn(async (): Promise<ExportSaveResult> => ({ ok: false, cancelled: true }));

    const page = await mount(
      <RemoveProjectDialog
        bridge={host.bridge}
        project={PROJECT}
        onRemoved={onRemoved}
        onClose={onClose}
        saveExport={saveExport}
      />,
    );

    await act(async () => {
      buttonNamed(page, "Export specs and delete").click();
    });
    await flush();

    expect(host.calls.some((c) => c.call === "nativeSpecExport")).toBe(true);
    expect(saveExport).toHaveBeenCalledOnce();
    expect(host.calls.some((c) => c.call === "projectRemove")).toBe(false);
    expect(onRemoved).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
    expect(page.querySelector('[role="status"]')?.textContent).toContain("Export was cancelled");
    expect(page.querySelector('[role="status"]')?.textContent).toContain("kept intact");
  });

  it("NEVER calls projectRemove if saving fails, throws, is unconfirmed, or export bundle is empty", async () => {
    const host = makeDeleteBridge();
    const onRemoved = vi.fn();
    const onClose = vi.fn();
    const saveExport = vi.fn(async (): Promise<ExportSaveResult> => {
      throw new Error("EACCES: read-only disk");
    });

    const page = await mount(
      <RemoveProjectDialog
        bridge={host.bridge}
        project={PROJECT}
        onRemoved={onRemoved}
        onClose={onClose}
        saveExport={saveExport}
      />,
    );

    await act(async () => {
      buttonNamed(page, "Export specs and delete").click();
    });
    await flush();

    expect(host.calls.some((c) => c.call === "projectRemove")).toBe(false);
    expect(onRemoved).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
    expect(page.querySelector('[role="alert"]')?.textContent).toContain("EACCES: read-only disk");
    expect(page.querySelector('[role="alert"]')?.textContent).toContain("kept intact");

    // Unconfirmed saver also blocks deletion
    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();

    const unconfirmedHost = makeDeleteBridge();
    const pageUnconfirmed = await mount(
      <RemoveProjectDialog
        bridge={unconfirmedHost.bridge}
        project={PROJECT}
        onRemoved={onRemoved}
        onClose={onClose}
        saveExport={async (payload) => ({ ok: true, filename: payload.filename, confirmed: false })}
      />,
    );
    await act(async () => {
      buttonNamed(pageUnconfirmed, "Export specs and delete").click();
    });
    await flush();
    expect(unconfirmedHost.calls.some((c) => c.call === "projectRemove")).toBe(false);
    expect(pageUnconfirmed.querySelector('[role="alert"]')?.textContent).toContain("kept intact");

    // Empty bundle returned by host also blocks deletion cleanly
    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();

    const emptyHost = makeDeleteBridge({ emptyExportFiles: true });
    const page2 = await mount(
      <RemoveProjectDialog bridge={emptyHost.bridge} project={PROJECT} onRemoved={onRemoved} onClose={onClose} />,
    );
    await act(async () => {
      buttonNamed(page2, "Export specs and delete").click();
    });
    await flush();
    expect(emptyHost.calls.some((c) => c.call === "projectRemove")).toBe(false);
    expect(page2.querySelector('[role="alert"]')?.textContent).toContain("kept intact");
  });

  it("calls projectRemove ONLY after both export RPC and confirmed local save succeed", async () => {
    const host = makeDeleteBridge();
    const onRemoved = vi.fn();
    const onClose = vi.fn();
    const captured: ExportPayload[] = [];
    setExportSaverForTests(async (payload, opts) => {
      captured.push(payload);
      expect(opts?.requireConfirmed).toBe(true);
      // Verify projectRemove has NOT been called yet while saving is in progress!
      expect(host.calls.some((c) => c.call === "projectRemove")).toBe(false);
      return { ok: true, filename: payload.filename, confirmed: true };
    });

    const page = await mount(
      <RemoveProjectDialog bridge={host.bridge} project={PROJECT} onRemoved={onRemoved} onClose={onClose} />,
    );

    await act(async () => {
      buttonNamed(page, "Export specs and delete").click();
    });
    await flush();

    expect(captured).toHaveLength(1);
    expect(captured[0]?.kind).toBe("zip");
    expect(captured[0]?.filename).toBe("acme-specs.zip");
    expect(host.calls.map((c) => c.call)).toEqual(["nativeSpecList", "nativeSpecExport", "projectRemove"]);
    expect(onRemoved).toHaveBeenCalledWith(
      "Exported specs to acme-specs.zip and removed Acme from ConsensFlow. Its folder on disk was not touched.",
    );
    expect(onClose).toHaveBeenCalledOnce();
  });

  it("still allows direct deletion without export when clicking Remove project", async () => {
    const host = makeDeleteBridge();
    const onRemoved = vi.fn();
    const onClose = vi.fn();

    const page = await mount(
      <RemoveProjectDialog bridge={host.bridge} project={PROJECT} onRemoved={onRemoved} onClose={onClose} />,
    );

    await act(async () => {
      buttonNamed(page, "Remove project").click();
    });
    await flush();

    expect(host.calls.map((c) => c.call)).toEqual(["nativeSpecList", "projectRemove"]);
    expect(onRemoved).toHaveBeenCalledOnce();
    expect(onClose).toHaveBeenCalledOnce();
  });
});

/** Extracts entry paths and UTF-8 contents from a STORE ZIP payload produced by `exportBundle.ts`. */
function readZipEntries(bytes: Uint8Array): Array<{ path: string; text: string }> {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const decoder = new TextDecoder();
  const eocdOffset = bytes.length - 22;
  expect(view.getUint32(eocdOffset, true)).toBe(0x06054b50);
  const totalEntries = view.getUint16(eocdOffset + 10, true);
  const cdOffset = view.getUint32(eocdOffset + 16, true);
  const out: Array<{ path: string; text: string }> = [];
  let cursor = cdOffset;
  for (let i = 0; i < totalEntries; i += 1) {
    expect(view.getUint32(cursor, true)).toBe(0x02014b50);
    const uncompSize = view.getUint32(cursor + 24, true);
    const nameLen = view.getUint16(cursor + 28, true);
    const extraLen = view.getUint16(cursor + 30, true);
    const commentLen = view.getUint16(cursor + 32, true);
    const localOffset = view.getUint32(cursor + 42, true);
    const path = decoder.decode(bytes.subarray(cursor + 46, cursor + 46 + nameLen));
    const localNameLen = view.getUint16(localOffset + 26, true);
    const localExtraLen = view.getUint16(localOffset + 28, true);
    const dataStart = localOffset + 30 + localNameLen + localExtraLen;
    out.push({ path, text: decoder.decode(bytes.subarray(dataStart, dataStart + uncompSize)) });
    cursor += 46 + nameLen + extraLen + commentLen;
  }
  return out;
}

describe("Multi-thread parent RemoveProjectDialog export-before-remove", () => {
  const WS = { id: 7, name: "Pantry" };
  const T1: ProjectView = { slug: "pantry", name: "Pantry", dir: "/work/pantry", description: null, paused: true, workspace: WS };
  const T2: ProjectView = { slug: "pantry-billing", name: "Billing", dir: "/work/pantry", description: null, paused: true, workspace: WS };
  const T3: ProjectView = { slug: "pantry-docs", name: "Docs", dir: "/work/pantry", description: null, paused: true, workspace: WS };

  function makeMultiBridge(opts: { failRemoveSlug?: string } = {}) {
    const events: string[] = [];
    const extraFilesBySlug = new Map<string, Array<{ path: string; content: string }>>();
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req): Promise<HostResponse> => {
        if (req.op !== "board") return { kind: "ok" };
        const slug = req.project ?? "";
        events.push(`${req.call.call}:${slug}`);
        if (req.call.call === "nativeSpecList") {
          const hasExtra = (extraFilesBySlug.get(slug)?.length ?? 0) > 0;
          const specs = slug === "pantry-docs" && !hasExtra ? [] : [TWO_SPECS[0]!];
          return { kind: "board", reply: { reply: "nativeSpecs", specs } };
        }
        if (req.call.call === "nativeSpecExport") {
          const extra = extraFilesBySlug.get(slug);
          if (slug === "pantry-docs" && (!extra || extra.length === 0)) {
            return {
              kind: "board",
              reply: {
                reply: "nativeSpecExport",
                bundle: {
                  projectSlug: slug,
                  exportedAtMs: 1_700_000_000_000,
                  specCount: 0,
                  files: [],
                },
              },
            };
          }
          const files =
            extra && extra.length > 0
              ? extra
              : [
                  { path: "INDEX.md", content: `# ${slug}\n` },
                  { path: "auth/SPEC.md", content: `# Auth (${slug})\n` },
                ];
          return {
            kind: "board",
            reply: {
              reply: "nativeSpecExport",
              bundle: {
                projectSlug: slug,
                exportedAtMs: 1_700_000_000_000,
                specCount: 1,
                files,
              },
            },
          };
        }
        if (req.call.call === "projectRemove") {
          if (opts.failRemoveSlug === slug) {
            return { kind: "error", code: "refused", message: "terminal busy" };
          }
          const target = [T1, T2, T3].find((one) => one.slug === slug) ?? T1;
          return { kind: "board", reply: { reply: "projectRemoved", project: target, ended: [], all_ended: true } };
        }
        return { kind: "ok" };
      },
    };
    return {
      bridge,
      events,
      addExportFiles(slug: string, files: Array<{ path: string; content: string }>) {
        extraFilesBySlug.set(slug, files);
      },
    };
  }

  it("saves ONCE with a combined ZIP containing each thread's <slug>/... entries BEFORE removing the first thread", async () => {
    const host = makeMultiBridge();
    const onRemoved = vi.fn();
    const onClose = vi.fn();
    const savedPayloads: ExportPayload[] = [];
    const saveExport = vi.fn(async (payload: ExportPayload, opts?: SaveExportOptions): Promise<ExportSaveResult> => {
      // No projectRemove may happen until the single combined export is confirmed saved.
      expect(opts?.requireConfirmed).toBe(true);
      expect(host.events.some((e) => e.startsWith("projectRemove:"))).toBe(false);
      savedPayloads.push(payload);
      host.events.push(`save:${payload.filename}`);
      return { ok: true, filename: payload.filename, confirmed: true };
    });

    const page = await mount(
      <RemoveProjectDialog
        bridge={host.bridge}
        targets={[T1, T2, T3]}
        parentName="Pantry"
        projects={[T1, T2, T3]}
        canNativeSpecs
        onRemoved={onRemoved}
        onClose={onClose}
        saveExport={saveExport}
      />,
    );

    expect(page.querySelector(".remove-specs-warning")?.textContent).toContain("2 host-stored native specs across 3 threads");
    expect(page.querySelector(".shared-folder-note")).toBeNull();

    await act(async () => {
      buttonNamed(page, "Export specs and delete").click();
    });
    await flush();

    // ONE save call for the entire parent project, combining non-empty threads under <slug>/...
    expect(saveExport).toHaveBeenCalledOnce();
    expect(savedPayloads).toHaveLength(1);
    expect(savedPayloads[0]?.kind).toBe("zip");
    expect(savedPayloads[0]?.filename).toBe("pantry-specs.zip");
    const entries = readZipEntries(savedPayloads[0]!.bytes);
    expect(entries.map((one) => one.path)).toEqual([
      "pantry/INDEX.md",
      "pantry/auth/SPEC.md",
      "pantry-billing/INDEX.md",
      "pantry-billing/auth/SPEC.md",
    ]);
    expect(entries.find((one) => one.path === "pantry-billing/auth/SPEC.md")?.text).toBe("# Auth (pantry-billing)\n");

    expect(host.events).toEqual([
      "nativeSpecList:pantry",
      "nativeSpecList:pantry-billing",
      "nativeSpecList:pantry-docs",
      "nativeSpecExport:pantry",
      "nativeSpecExport:pantry-billing",
      "nativeSpecExport:pantry-docs",
      "save:pantry-specs.zip",
      "projectRemove:pantry",
      "projectRemove:pantry-billing",
      "projectRemove:pantry-docs",
    ]);
    expect(onRemoved).toHaveBeenCalledWith(
      "Exported specs to pantry-specs.zip and removed Pantry (3 threads) from ConsensFlow. Its folder on disk was not touched.",
      ["pantry", "pantry-billing", "pantry-docs"],
    );
    expect(onClose).toHaveBeenCalledOnce();
  });

  it("exports a spec added to a previously 0-spec thread AFTER the dialog opened before deleting", async () => {
    const host = makeMultiBridge();
    const onRemoved = vi.fn();
    const onClose = vi.fn();
    const savedPayloads: ExportPayload[] = [];
    const saveExport = vi.fn(async (payload: ExportPayload): Promise<ExportSaveResult> => {
      expect(host.events.some((e) => e.startsWith("projectRemove:"))).toBe(false);
      savedPayloads.push(payload);
      return { ok: true, filename: payload.filename, confirmed: true };
    });

    const page = await mount(
      <RemoveProjectDialog
        bridge={host.bridge}
        targets={[T1, T2, T3]}
        parentName="Pantry"
        projects={[T1, T2, T3]}
        canNativeSpecs
        onRemoved={onRemoved}
        onClose={onClose}
        saveExport={saveExport}
      />,
    );

    // At open time pantry-docs had 0 specs; now a spec is added while the dialog stays open!
    expect(page.querySelector(".remove-specs-warning")?.textContent).toContain("2 host-stored native specs across 3 threads");
    host.addExportFiles("pantry-docs", [
      { path: "INDEX.md", content: "# Docs\n" },
      { path: "fresh/SPEC.md", content: "# Fresh Spec\n" },
    ]);

    await act(async () => {
      buttonNamed(page, "Export specs and delete").click();
    });
    await flush();

    expect(saveExport).toHaveBeenCalledOnce();
    const entries = readZipEntries(savedPayloads[0]!.bytes);
    expect(entries.map((one) => one.path)).toEqual([
      "pantry/INDEX.md",
      "pantry/auth/SPEC.md",
      "pantry-billing/INDEX.md",
      "pantry-billing/auth/SPEC.md",
      "pantry-docs/INDEX.md",
      "pantry-docs/fresh/SPEC.md",
    ]);
    expect(entries.find((one) => one.path === "pantry-docs/fresh/SPEC.md")?.text).toBe("# Fresh Spec\n");
    expect(onRemoved).toHaveBeenCalledOnce();
    expect(onClose).toHaveBeenCalledOnce();
  });

  it("removes ZERO threads if the combined export save is cancelled", async () => {
    const host = makeMultiBridge();
    const onRemoved = vi.fn();
    const onClose = vi.fn();
    const saveExport = vi.fn(async (): Promise<ExportSaveResult> => ({ ok: false, cancelled: true }));

    const page = await mount(
      <RemoveProjectDialog
        bridge={host.bridge}
        targets={[T1, T2, T3]}
        parentName="Pantry"
        projects={[T1, T2, T3]}
        canNativeSpecs
        onRemoved={onRemoved}
        onClose={onClose}
        saveExport={saveExport}
      />,
    );

    await act(async () => {
      buttonNamed(page, "Export specs and delete").click();
    });
    await flush();

    expect(saveExport).toHaveBeenCalledOnce();
    expect(host.events.some((e) => e.startsWith("projectRemove:"))).toBe(false);
    expect(onRemoved).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
    expect(page.querySelector('[role="status"]')?.textContent).toContain("Export was cancelled");
  });

  it.each(["missing files", "wrong project"])("refuses an export with %s even if the host also reports warnings", async (fault) => {
    const host = makeMultiBridge();
    const request = host.bridge.request;
    host.bridge.request = async (req) => {
      const answer = await request(req);
      if (answer.kind === "board" && answer.reply.reply === "nativeSpecExport") {
        const bundle = answer.reply.bundle;
        bundle.warnings = ["Check this export"];
        if (fault === "missing files") bundle.files = [];
        else bundle.projectSlug = "different";
      }
      return answer;
    };
    const saveExport = vi.fn();
    const page = await mount(
      <RemoveProjectDialog bridge={host.bridge} targets={[T1, T2]} parentName="Pantry" saveExport={saveExport} onRemoved={vi.fn()} onClose={vi.fn()} />,
    );
    await act(async () => buttonNamed(page, "Export specs and delete").click());
    expect(page.querySelector("[role=alert]")?.textContent).toContain("Could not export specs");
    expect(actionLabels(page)).not.toContain("Continue export and delete");
    expect(saveExport).not.toHaveBeenCalled();
    expect(host.events.some((event) => event.startsWith("projectRemove"))).toBe(false);
  });

  it("counts only confirmed removals when a later reply is the wrong kind", async () => {
    const host = makeMultiBridge();
    const request = host.bridge.request;
    host.bridge.request = async (req) => {
      const answer = await request(req);
      return req.op === "board" && req.project === T2.slug
        ? { kind: "board", reply: { reply: "projects", projects: [T2, T3] } }
        : answer;
    };
    const onRemoved = vi.fn();
    const page = await mount(
      <RemoveProjectDialog bridge={host.bridge} targets={[T1, T2, T3]} parentName="Pantry" canNativeSpecs={false} onRemoved={onRemoved} onClose={vi.fn()} />,
    );
    await act(async () => buttonNamed(page, "Remove project").click());
    expect(host.events).toEqual(["projectRemove:pantry", "projectRemove:pantry-billing"]);
    expect(onRemoved).toHaveBeenCalledWith(expect.stringContaining("Removed 1 of 3 threads"), ["pantry"]);
  });

  it("keeps removal disabled after a target disappears and returns while a save is pending", async () => {
    const host = makeMultiBridge();
    let finish!: () => void;
    const saved = new Promise<void>((resolve) => { finish = resolve; });
    const saveExport = vi.fn(async (payload: ExportPayload): Promise<ExportSaveResult> => {
      await saved;
      return { ok: true, filename: payload.filename, confirmed: true };
    });
    const dialog = (projects: ProjectView[]) => (
      <RemoveProjectDialog bridge={host.bridge} project={T2} projects={projects} saveExport={saveExport} onRemoved={vi.fn()} onClose={vi.fn()} />
    );
    const page = await mount(dialog([T1, T2]));
    await act(async () => buttonNamed(page, "Export specs and delete").click());
    expect(saveExport).toHaveBeenCalledOnce();
    await act(async () => root?.render(dialog([T1])));
    await act(async () => root?.render(dialog([T1, { ...T2, description: "Replacement" }])));
    await act(async () => finish());
    expect(buttonNamed(page, "Remove thread").disabled).toBe(true);
    expect(page.querySelector("[role=alert]")?.textContent).toContain("no longer in the original project");
    expect(host.events.some((event) => event.startsWith("projectRemove"))).toBe(false);
  });

  it.each([undefined, 42])("refuses an unknown or changed desktop generation (opened with %s)", async (initial) => {
    const host = makeMultiBridge();
    const dialog = (connectionGen: number | undefined) => (
      <RemoveProjectDialog
        bridge={host.bridge} project={T1}
        session={{ scope: "a", hasShell: true, connectionGen, active: () => true }}
        onRemoved={vi.fn()} onClose={vi.fn()}
      />
    );
    const page = await mount(dialog(initial));
    if (initial !== undefined) await act(async () => root?.render(dialog(initial + 1)));
    expect(buttonNamed(page, "Remove thread").disabled).toBe(true);
    expect(page.querySelector("[role=alert]")?.textContent).toContain("desktop connection");
    expect(host.events).toEqual(initial === undefined ? [] : ["nativeSpecList:pantry"]);
  });

  it.each(["export", "save"])("stops a batch when the host changes during %s", async (step) => {
    const host = makeMultiBridge();
    const request = host.bridge.request;
    let active = true;
    host.bridge.request = async (req) => {
      if (req.op === "board" && req.call.call === "projectList") {
        return { kind: "board", reply: { reply: "projects", projects: [T1, T2] } };
      }
      const answer = await request(req);
      if (step === "export" && req.op === "board" && req.call.call === "nativeSpecExport") active = false;
      return answer;
    };
    const saveExport = vi.fn(async (): Promise<ExportSaveResult> => {
      active = false;
      return { ok: true, filename: "pantry.zip", confirmed: true };
    });
    const page = await mount(
      <RemoveProjectDialog
        bridge={host.bridge}
        session={{ scope: "a", hasShell: true, connectionGen: 1, active: () => active }}
        targets={[T1, T2]}
        parentName="Pantry"
        projects={[T1, T2]}
        canNativeSpecs
        onRemoved={vi.fn()}
        onClose={vi.fn()}
        saveExport={saveExport}
      />,
    );
    await act(async () => buttonNamed(page, "Export specs and delete").click());
    expect(page.querySelector("[role=alert]")?.textContent).toContain("original host");
    expect(host.events.filter((event) => event.startsWith("nativeSpecExport"))).toHaveLength(step === "export" ? 1 : 2);
    expect(saveExport).toHaveBeenCalledTimes(step === "save" ? 1 : 0);
    expect(host.events.some((event) => event.startsWith("projectRemove"))).toBe(false);
  });

  it("freezes its target snapshot so shrinking live props mid-removal never changes counts or skips threads", async () => {
    const host = makeMultiBridge();
    const request = host.bridge.request;
    let finish!: () => void;
    const first = new Promise<void>((resolve) => { finish = resolve; });
    host.bridge.request = async (req) => {
      const response = await request(req);
      if (req.op === "board" && req.project === T1.slug) await first;
      return response;
    };
    const onRemoved = vi.fn();
    const onClose = vi.fn();
    const page = await mount(
      <RemoveProjectDialog
        bridge={host.bridge}
        targets={[T1, T2, T3]}
        parentName="Pantry"
        projects={[T1, T2, T3]}
        canNativeSpecs={false}
        onRemoved={onRemoved}
        onClose={onClose}
      />,
    );

    expect(page.textContent).toContain("all 3 of its threads");
    await act(async () => buttonNamed(page, "Remove project").click());
    expect(host.events).toEqual(["projectRemove:pantry"]);
    // The host's list update can arrive before the first removal reply.
    await act(async () => {
      root?.render(
        <RemoveProjectDialog
          bridge={host.bridge}
          targets={[T2, T3]}
          parentName="Pantry"
          projects={[T2, T3]}
          canNativeSpecs={false}
          onRemoved={onRemoved}
          onClose={onClose}
        />,
      );
    });
    expect(page.textContent).toContain("all 3 of its threads");

    await act(async () => finish());
    await flush();
    expect(host.events).toEqual(["projectRemove:pantry", "projectRemove:pantry-billing", "projectRemove:pantry-docs"]);
    expect(onRemoved).toHaveBeenCalledWith(
      "Removed Pantry (3 threads) from ConsensFlow. Its folder on disk was not touched.",
      ["pantry", "pantry-billing", "pantry-docs"],
    );
  });

  it("stops sequential removal on first error and reports partial completion clearly", async () => {
    const host = makeMultiBridge({ failRemoveSlug: "pantry-billing" });
    const onRemoved = vi.fn();
    const onClose = vi.fn();

    const page = await mount(
      <RemoveProjectDialog
        bridge={host.bridge}
        targets={[T1, T2, T3]}
        parentName="Pantry"
        projects={[T1, T2, T3]}
        canNativeSpecs={false}
        onRemoved={onRemoved}
        onClose={onClose}
      />,
    );

    await act(async () => {
      buttonNamed(page, "Remove project").click();
    });
    await flush();

    expect(host.events).toEqual(["projectRemove:pantry", "projectRemove:pantry-billing"]);
    expect(onRemoved).toHaveBeenCalledWith(
      "Removed 1 of 3 threads. Billing was not removed: terminal busy",
      ["pantry"],
    );
    expect(onClose).toHaveBeenCalledOnce();
  });
});
