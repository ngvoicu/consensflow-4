// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { BoardCall } from "../../bindings/BoardCall";
import type { HostResponse } from "../../bindings/HostResponse";
import type { NativeSpecSummary } from "../../bindings/NativeSpecSummary";
import type { NativeSpecView } from "../../bindings/NativeSpecView";
import type { SpecImportCollisionPolicy } from "../../bindings/SpecImportCollisionPolicy";
import type { SpecImportItemPreview } from "../../bindings/SpecImportItemPreview";
import type { SpecImportPreview } from "../../bindings/SpecImportPreview";
import type { SpecImportResult } from "../../bindings/SpecImportResult";
import type { SpecImportSource } from "../../bindings/SpecImportSource";
import type { SpecsTreeView } from "../../bindings/SpecsTreeView";
import type { Bridge } from "../../host/bridge";
import { SpecsDialog } from "../dialogs/SpecsDialog";
import { buildZip, crc32 } from "./exportBundle";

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
  vi.restoreAllMocks();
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

const TS = Date.UTC(2026, 11, 18, 6, 0, 0);

function makeSpecView(slug: string, title: string, overrides: Partial<NativeSpecView> = {}): NativeSpecView {
  return {
    slug,
    title,
    status: "active",
    priority: "high",
    objective: `Objective for ${title}.`,
    bodyMd: `Details for ${title}.`,
    milestones: [{ id: "M1", title: "Phase 1", status: "in_progress" }],
    criteria: [{ seq: 1, text: "First criterion", accepted: false, updatedAtMs: TS }],
    linkedTasks: [],
    linkedMemory: [],
    progress: {
      criteriaTotal: 1,
      criteriaAccepted: 0,
      criteriaRecheck: 0,
      tasksTotal: 0,
      tasksFinished: 0,
      tasksActive: 0,
      tasksCancelled: 0,
    },
    createdAtMs: TS,
    updatedAtMs: TS,
    ...overrides,
  };
}

function summaryOf(spec: NativeSpecView): NativeSpecSummary {
  return {
    slug: spec.slug,
    title: spec.title,
    status: spec.status,
    priority: spec.priority,
    objective: spec.objective,
    progress: spec.progress,
    createdAtMs: spec.createdAtMs,
    updatedAtMs: spec.updatedAtMs,
  };
}

function buildZipWithSymlink(
  files: Array<{ path: string; content: string | Uint8Array }>,
  symlinkPath: string,
): Uint8Array<ArrayBuffer> {
  const encoder = new TextEncoder();
  const baseZip = buildZip(files);
  // Build a fresh ZIP including a Unix symlink entry alongside normal entries.
  interface Entry {
    nameBytes: Uint8Array;
    dataBytes: Uint8Array;
    crc: number;
    externalAttrs: number;
    offset: number;
  }
  const all: Array<{ path: string; bytes: Uint8Array; symlink?: boolean }> = [
    ...files.map((f) => ({
      path: f.path,
      bytes: typeof f.content === "string" ? encoder.encode(f.content) : f.content,
    })),
    { path: symlinkPath, bytes: encoder.encode("/etc/passwd"), symlink: true },
  ];
  // Silence unused baseZip reference while confirming exportBundle.buildZip works in test
  expect(baseZip.byteLength).toBeGreaterThan(22);

  const prepared: Entry[] = [];
  let localBytes = 0;
  let cdBytes = 0;
  for (const item of all) {
    const nameBytes = encoder.encode(item.path);
    prepared.push({
      nameBytes,
      dataBytes: item.bytes,
      crc: crc32(item.bytes),
      externalAttrs: item.symlink ? ((0o120777 << 16) >>> 0) : 0,
      offset: localBytes,
    });
    localBytes += 30 + nameBytes.byteLength + item.bytes.byteLength;
    cdBytes += 46 + nameBytes.byteLength;
  }
  const out = new Uint8Array(localBytes + cdBytes + 22);
  const view = new DataView(out.buffer);
  let cursor = 0;
  for (const item of prepared) {
    view.setUint32(cursor, 0x04034b50, true);
    view.setUint16(cursor + 4, 20, true);
    view.setUint16(cursor + 6, 0x0800, true);
    view.setUint32(cursor + 14, item.crc, true);
    view.setUint32(cursor + 18, item.dataBytes.byteLength, true);
    view.setUint32(cursor + 22, item.dataBytes.byteLength, true);
    view.setUint16(cursor + 26, item.nameBytes.byteLength, true);
    cursor += 30;
    out.set(item.nameBytes, cursor);
    cursor += item.nameBytes.byteLength;
    out.set(item.dataBytes, cursor);
    cursor += item.dataBytes.byteLength;
  }
  const cdOffset = cursor;
  for (const item of prepared) {
    view.setUint32(cursor, 0x02014b50, true);
    view.setUint16(cursor + 4, (3 << 8) | 20, true);
    view.setUint16(cursor + 6, 20, true);
    view.setUint16(cursor + 8, 0x0800, true);
    view.setUint32(cursor + 16, item.crc, true);
    view.setUint32(cursor + 20, item.dataBytes.byteLength, true);
    view.setUint32(cursor + 24, item.dataBytes.byteLength, true);
    view.setUint16(cursor + 28, item.nameBytes.byteLength, true);
    view.setUint32(cursor + 38, item.externalAttrs, true);
    view.setUint32(cursor + 42, item.offset, true);
    cursor += 46;
    out.set(item.nameBytes, cursor);
    cursor += item.nameBytes.byteLength;
  }
  view.setUint32(cursor, 0x06054b50, true);
  view.setUint16(cursor + 8, prepared.length, true);
  view.setUint16(cursor + 10, prepared.length, true);
  view.setUint32(cursor + 12, cdBytes, true);
  view.setUint32(cursor + 16, cdOffset, true);
  return out;
}

function makeImportHost({
  initialSpecs,
  legacyTree = null,
  importSupported = true,
  customPreviewHandler,
}: {
  initialSpecs: NativeSpecView[];
  legacyTree?: SpecsTreeView | null;
  importSupported?: boolean;
  customPreviewHandler?: (
    source: SpecImportSource,
    collision: SpecImportCollisionPolicy,
  ) => Promise<HostResponse>;
}) {
  const bySlug = new Map<string, NativeSpecView>(initialSpecs.map((s) => [s.slug, structuredClone(s)]));
  const calls: BoardCall[] = [];

  const legacyDiscovered = [
    {
      slug: "auth-flow",
      title: "Authentication Flow (Legacy)",
      status: "active" as const,
      priority: "high" as const,
      objective: "Legacy auth spec from disk.",
      criteriaCount: 3,
      milestonesCount: 2,
      relatedFiles: ["auth-flow/research-01.md"],
      sourcePath: ".specs/auth-flow/SPEC.md",
      warnings: ["Normalized legacy priority P0 to high."],
    },
    {
      slug: "billing-v2",
      title: "Billing Engine v2",
      status: "paused" as const,
      priority: "medium" as const,
      objective: "Usage metering and monthly invoice rollups.",
      criteriaCount: 4,
      milestonesCount: 1,
      relatedFiles: ["billing-v2/notes.md", "billing-v2/plan.md"],
      sourcePath: ".specs/billing-v2/SPEC.md",
      warnings: [],
    },
    {
      slug: "search-idx",
      title: "Search Indexing",
      status: "active" as const,
      priority: "low" as const,
      objective: "Offline incremental search index.",
      criteriaCount: 1,
      milestonesCount: 0,
      relatedFiles: [],
      sourcePath: ".specs/search-idx/SPEC.md",
      warnings: [],
    },
  ];

  function buildPreview(source: SpecImportSource, collision: SpecImportCollisionPolicy): SpecImportPreview {
    if (source.kind === "legacyFolder") {
      const specs: SpecImportItemPreview[] = legacyDiscovered.map((item) => {
        const alreadyExists = bySlug.has(item.slug);
        return {
          ...item,
          alreadyExists,
          willImport: !alreadyExists || collision === "overwriteExisting",
        };
      });
      return {
        sourceLabel: source.folder ?? ".specs",
        specs,
        unsupportedFiles: [
          { path: "auth-flow/diagram.png", reason: "Binary image attachments are not imported." },
          { path: "index.html", reason: "Interactive HTML previews are not imported." },
        ],
        warnings: ["Legacy registry.md was used for ordering only."],
        skippedPrivateHistory: true,
        totalFilesScanned: 7,
        valid: true,
      };
    }

    // Portable bundle preview
    const unsupportedFiles = source.files
      .filter((f) => !f.path.toLowerCase().endsWith(".md"))
      .map((f) => ({
        path: f.path,
        reason: f.content === "" ? "Binary attachment is not supported." : "Non-Markdown file is not supported.",
      }));

    const mdSpecs: SpecImportItemPreview[] = source.files
      .filter((f) => f.path.toLowerCase().endsWith(".md") && f.path.toLowerCase() !== "index.md")
      .map((f) => {
        const segs = f.path.split("/");
        const slug = segs.length > 1 ? segs[0]! : f.path.replace(/\.md$/i, "");
        const alreadyExists = bySlug.has(slug);
        return {
          slug,
          title: `Imported ${slug}`,
          status: "active",
          priority: "medium",
          objective: `Parsed from ${f.path}`,
          criteriaCount: 2,
          milestonesCount: 1,
          relatedFiles: [],
          sourcePath: f.path,
          alreadyExists,
          willImport: !alreadyExists || collision === "overwriteExisting",
          warnings: [],
        };
      });

    return {
      sourceLabel: "portable bundle",
      specs: mdSpecs,
      unsupportedFiles,
      warnings: [],
      skippedPrivateHistory: true,
      totalFilesScanned: source.files.length,
      valid: true,
    };
  }

  const bridge: Bridge = {
    onEvent: () => () => undefined,
    request: async (req): Promise<HostResponse> => {
      if (req.op !== "board") return { kind: "ok" };
      calls.push(req.call);
      switch (req.call.call) {
        case "nativeSpecList":
          return {
            kind: "board",
            reply: { reply: "nativeSpecs", specs: [...bySlug.values()].map(summaryOf) },
          };
        case "nativeSpecGet": {
          const found = bySlug.get(req.call.slug);
          if (!found) return { kind: "error", code: "not-found", message: `Unknown spec ${req.call.slug}` };
          return { kind: "board", reply: { reply: "nativeSpec", spec: structuredClone(found) } };
        }
        case "nativeSpecImportPreview": {
          if (!importSupported) {
            return {
              kind: "error",
              code: "unsupported",
              message: "This host does not support native specs import. Nothing was sent.",
            };
          }
          if (customPreviewHandler) {
            return customPreviewHandler(req.call.source, req.call.collision);
          }
          return {
            kind: "board",
            reply: {
              reply: "nativeSpecImportPreview",
              preview: buildPreview(req.call.source, req.call.collision),
            },
          };
        }
        case "nativeSpecImportApply": {
          if (!importSupported) {
            return {
              kind: "error",
              code: "unsupported",
              message: "This host does not support native specs import. Nothing was sent.",
            };
          }
          const preview = buildPreview(req.call.source, req.call.collision);
          const wanted = new Set(req.call.slugs ?? preview.specs.map((s) => s.slug));
          const importedSlugs: string[] = [];
          const overwrittenSlugs: string[] = [];
          const skippedSlugs: string[] = [];

          for (const item of preview.specs) {
            if (!wanted.has(item.slug)) {
              skippedSlugs.push(item.slug);
              continue;
            }
            if (item.alreadyExists && req.call.collision === "skipExisting") {
              skippedSlugs.push(item.slug);
              continue;
            }
            const nextView = makeSpecView(item.slug, item.title, {
              status: item.status,
              priority: item.priority,
              objective: item.objective,
            });
            if (item.alreadyExists) {
              overwrittenSlugs.push(item.slug);
            } else {
              importedSlugs.push(item.slug);
            }
            bySlug.set(item.slug, nextView);
          }

          const result: SpecImportResult = {
            importedSlugs,
            overwrittenSlugs,
            skippedSlugs,
            warnings: preview.warnings,
            unsupportedFiles: preview.unsupportedFiles,
          };
          return { kind: "board", reply: { reply: "nativeSpecImportApply", result } };
        }
        case "specsTree":
          return {
            kind: "board",
            reply: {
              reply: "specsTree",
              tree: legacyTree ?? {
                folder: ".specs",
                effective: { on: false, folder: ".specs", variant: "core" },
                exists: false,
                truncated: false,
                entries: [],
              },
            },
          };
        case "specsFile":
          return {
            kind: "board",
            reply: {
              reply: "specsFile",
              file: {
                folder: ".specs",
                path: req.call.path,
                content: "# Legacy Disk Spec\n\nUntouched on disk.",
                isHtml: false,
                size: 40,
                truncated: false,
              },
            },
          };
        default:
          return { kind: "ok" };
      }
    },
  };

  return { bridge, calls, bySlug };
}

describe("Owner Preview-First Native Specs Import Modal (`[NS-05]`)", () => {
  it("runs full legacy .specs/ preview -> selective checkboxes -> skip vs overwrite -> upfront warnings -> explicit apply -> Native Specs refresh", async () => {
    const legacyTree: SpecsTreeView = {
      folder: ".specs",
      effective: { on: true, folder: ".specs", variant: "core" },
      exists: true,
      truncated: false,
      entries: [{ name: "legacy.md", path: "legacy.md", kind: "file", size: 40, entries: [] }],
    };
    const host = makeImportHost({
      initialSpecs: [makeSpecView("auth-flow", "Existing Auth Spec")],
      legacyTree,
    });
    const onChanged = vi.fn();

    const page = await mount(
      <SpecsDialog
        bridge={host.bridge}
        projectSlug="acme"
        projectName="Acme"
        onChanged={onChanged}
        onClose={() => undefined}
      />,
    );

    // Open Import modal from Native Specs header toolbar
    const triggerBtn = page.querySelector<HTMLButtonElement>("button.ns-import-trigger")!;
    expect(triggerBtn.textContent).toBe("Import specs…");
    await act(async () => {
      triggerBtn.click();
    });
    await flush();

    const modal = page.querySelector(".ns-import-modal")!;
    expect(modal).not.toBeNull();

    // Auto-previewed Legacy `.specs/` folder with default `skipExisting`
    expect(host.calls).toContainEqual({
      call: "nativeSpecImportPreview",
      source: { kind: "legacyFolder", folder: ".specs" },
      collision: "skipExisting",
    });

    // Permanent notice states original `.specs/` files remain untouched & private Board/Memory excluded
    const notice = modal.querySelector(".ns-import-notice")!;
    expect(notice.textContent).toContain("Original .specs/ files on disk remain completely untouched");
    expect(notice.textContent).toContain("Private Board tasks and CF4 Memory history are excluded by default");

    // Upfront unsupported files rendered with exact path & reason
    const unsupportedBox = modal.querySelector(".ns-import-unsupported-box")!;
    expect(unsupportedBox.textContent).toContain("auth-flow/diagram.png");
    expect(unsupportedBox.textContent).toContain("Binary image attachments are not imported.");
    expect(unsupportedBox.textContent).toContain("index.html");
    expect(unsupportedBox.textContent).toContain("Interactive HTML previews are not imported.");

    // Discovered spec cards show badges, counts, relatedFiles, per-spec warnings, New/Exists & Will skip/Will import
    const authCard = modal.querySelector<HTMLElement>('.ns-import-spec-card[data-spec-slug="auth-flow"]')!;
    expect(authCard.textContent).toContain("Exists");
    expect(authCard.textContent).toContain("Will skip");
    expect(authCard.textContent).toContain("3 criteria · 2 milestones");
    expect(authCard.textContent).toContain("auth-flow/research-01.md");
    expect(authCard.textContent).toContain("Normalized legacy priority P0 to high.");
    const authCheckbox = authCard.querySelector<HTMLInputElement>('input[type="checkbox"]')!;
    expect(authCheckbox.disabled).toBe(true);
    expect(authCheckbox.checked).toBe(false);

    const billingCard = modal.querySelector<HTMLElement>('.ns-import-spec-card[data-spec-slug="billing-v2"]')!;
    expect(billingCard.textContent).toContain("New");
    expect(billingCard.textContent).toContain("Will import");
    expect(billingCard.textContent).toContain("billing-v2/notes.md");
    expect(billingCard.textContent).toContain("billing-v2/plan.md");

    const searchCard = modal.querySelector<HTMLElement>('.ns-import-spec-card[data-spec-slug="search-idx"]')!;
    const searchCheckbox = searchCard.querySelector<HTMLInputElement>('input[type="checkbox"]')!;
    expect(searchCheckbox.checked).toBe(true);

    // Uncheck `search-idx` selectively -> badge flips to Excluded and selected count drops from 2 to 1
    await act(async () => {
      searchCheckbox.click();
    });
    await flush();
    expect(searchCard.dataset.action).toBe("excluded");
    expect(searchCard.textContent).toContain("Excluded");
    expect(modal.querySelector<HTMLButtonElement>("button.ns-import-apply-btn")?.textContent).toBe(
      "Import selected (1)",
    );

    // Toggle collision policy to `Overwrite existing` -> re-previews cleanly!
    const overwriteRadio = modal.querySelector<HTMLInputElement>('input[type="radio"][value="overwriteExisting"]')!;
    await act(async () => {
      overwriteRadio.click();
    });
    await flush();

    expect(host.calls).toContainEqual({
      call: "nativeSpecImportPreview",
      source: { kind: "legacyFolder", folder: ".specs" },
      collision: "overwriteExisting",
    });

    // Existing spec `auth-flow` is now importable (`Will overwrite`), while explicit uncheck of `search-idx` is preserved!
    const authCardAfter = modal.querySelector<HTMLElement>('.ns-import-spec-card[data-spec-slug="auth-flow"]')!;
    expect(authCardAfter.textContent).toContain("Will overwrite");
    expect(authCardAfter.querySelector<HTMLInputElement>('input[type="checkbox"]')?.checked).toBe(true);
    expect(
      modal.querySelector<HTMLInputElement>('.ns-import-spec-card[data-spec-slug="search-idx"] input[type="checkbox"]')
        ?.checked,
    ).toBe(false);

    const applyBtn = modal.querySelector<HTMLButtonElement>("button.ns-import-apply-btn")!;
    expect(applyBtn.disabled).toBe(false);
    expect(applyBtn.textContent).toBe("Import selected (2)");

    // Explicit Import applies ONLY the 2 selected slugs (`auth-flow` + `billing-v2`)
    await act(async () => {
      applyBtn.click();
    });
    await flush();

    expect(host.calls).toContainEqual({
      call: "nativeSpecImportApply",
      source: { kind: "legacyFolder", folder: ".specs" },
      collision: "overwriteExisting",
      slugs: ["auth-flow", "billing-v2"],
    });

    // Outcome banner displays exact counts + slugs + warnings/unsupported files
    const resultBanner = modal.querySelector(".ns-import-result")!;
    expect(resultBanner.textContent).toContain("Import complete");
    expect(resultBanner.textContent).toContain("billing-v2");
    expect(resultBanner.textContent).toContain("auth-flow");
    expect(resultBanner.textContent).toContain("search-idx");
    expect(resultBanner.textContent).toContain("auth-flow/diagram.png");
    expect(onChanged).toHaveBeenCalledTimes(1);

    // Close modal via Done -> Native Specs list refreshed with newly imported `billing-v2`!
    const doneBtn = [...modal.querySelectorAll<HTMLButtonElement>("button")].find((b) => b.textContent === "Done")!;
    await act(async () => {
      doneBtn.click();
    });
    await flush();
    expect(page.querySelector(".ns-import-modal")).toBeNull();
    const specSlugs = [...page.querySelectorAll<HTMLButtonElement>("button.ns-card")].map((c) => c.dataset.specSlug);
    expect(specSlugs).toEqual(["auth-flow", "billing-v2"]);

    // Legacy `.specs/` read-only tab still works intact!
    const legacyTab = [...page.querySelectorAll<HTMLButtonElement>('[role="tab"]')].find((t) =>
      t.textContent?.includes("Legacy .specs/"),
    )!;
    await act(async () => {
      legacyTab.click();
    });
    await flush();
    expect(page.textContent).toContain("Untouched on disk.");
  });

  it("uploads a portable .zip offline, merges local symlink rejections with host unsupported binary files, and applies cleanly", async () => {
    const host = makeImportHost({ initialSpecs: [] });
    const page = await mount(
      <SpecsDialog
        bridge={host.bridge}
        projectSlug="acme"
        projectName="Acme"
        onClose={() => undefined}
      />,
    );

    await act(async () => {
      page.querySelector<HTMLButtonElement>("button.ns-import-trigger")?.click();
    });
    await flush();

    const modal = page.querySelector(".ns-import-modal")!;
    const bundleTab = [...modal.querySelectorAll<HTMLButtonElement>('[role="tab"]')].find((t) =>
      t.textContent?.includes("Portable export"),
    )!;
    await act(async () => {
      bundleTab.click();
    });
    await flush();

    // Import button is disabled before choosing files
    expect(modal.querySelector<HTMLButtonElement>("button.ns-import-apply-btn")?.disabled).toBe(true);

    // Upload ZIP containing 1 valid spec, 1 binary .png, and 1 Unix symlink entry
    const pngBytes = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x00, 0xff]);
    const zipBytes = buildZipWithSymlink(
      [
        { path: "payments/SPEC.md", content: "# Payments\n\nHandle checkout cleanly.\n" },
        { path: "payments/flow.png", content: pngBytes },
      ],
      "payments/secret-link.md",
    );
    const zipFile = new File([zipBytes], "portable-specs.zip", { type: "application/zip" });
    const fileInput = modal.querySelector<HTMLInputElement>('input[type="file"]')!;
    Object.defineProperty(fileInput, "files", { value: [zipFile], configurable: true });

    await act(async () => {
      fileInput.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await flush(8);

    // Host preview received both Markdown and binary placeholder (zero silent omissions!)
    const portablePreviewCall = host.calls.find(
      (c) => c.call === "nativeSpecImportPreview" && c.source.kind === "portableBundle",
    );
    expect(portablePreviewCall).toEqual({
      call: "nativeSpecImportPreview",
      collision: "skipExisting",
      source: {
        kind: "portableBundle",
        files: [
          { path: "payments/SPEC.md", content: "# Payments\n\nHandle checkout cleanly.\n" },
          { path: "payments/flow.png", content: "" },
        ],
      },
    });

    // Both host-flagged `.png` AND locally-flagged symlink appear upfront in the warning box!
    const unsupportedText = modal.querySelector(".ns-import-unsupported-box")?.textContent ?? "";
    expect(unsupportedText).toContain("payments/flow.png");
    expect(unsupportedText).toContain("Binary attachment is not supported.");
    expect(unsupportedText).toContain("payments/secret-link.md");
    expect(unsupportedText).toContain("Symbolic link entries are not allowed");

    // Apply import -> result keeps both unsupported entries visible and refreshes Native Specs
    await act(async () => {
      modal.querySelector<HTMLButtonElement>("button.ns-import-apply-btn")?.click();
    });
    await flush();

    const resultText = modal.querySelector(".ns-import-result")?.textContent ?? "";
    expect(resultText).toContain("payments");
    expect(resultText).toContain("payments/flow.png");
    expect(resultText).toContain("payments/secret-link.md");
  });

  it("shows a clear non-crashing refusal message on older hosts without nativeSpecImportPreview support", async () => {
    const host = makeImportHost({
      initialSpecs: [makeSpecView("auth-flow", "Auth Spec")],
      importSupported: false,
    });
    const page = await mount(
      <SpecsDialog
        bridge={host.bridge}
        projectSlug="acme"
        projectName="Acme"
        onClose={() => undefined}
      />,
    );

    await act(async () => {
      page.querySelector<HTMLButtonElement>("button.ns-import-trigger")?.click();
    });
    await flush();

    const modal = page.querySelector(".ns-import-modal")!;
    const refusal = modal.querySelector(".ns-import-host-refusal")!;
    expect(refusal.textContent).toContain("Import is not available on this host");
    expect(refusal.textContent).toContain("This host does not support native specs import");
    expect(modal.querySelector<HTMLButtonElement>("button.ns-import-apply-btn")?.disabled).toBe(true);
  });

  it("guards against stale async preview responses and disables apply when folder input changes without re-preview", async () => {
    let resolveFirst!: (res: HostResponse) => void;
    let callCount = 0;

    const host = makeImportHost({
      initialSpecs: [makeSpecView("auth-flow", "Auth Spec")],
      customPreviewHandler: async (source, collision) => {
        callCount += 1;
        if (callCount === 1) {
          return new Promise<HostResponse>((resolve) => {
            resolveFirst = resolve;
          });
        }
        return {
          kind: "board",
          reply: {
            reply: "nativeSpecImportPreview",
            preview: {
              sourceLabel: source.kind === "legacyFolder" ? (source.folder ?? ".specs") : "bundle",
              specs: [
                {
                  slug: "auth-flow",
                  title: "Fresh Overwrite Preview",
                  status: "active",
                  priority: "high",
                  objective: "Overwrite spec.",
                  criteriaCount: 2,
                  milestonesCount: 1,
                  relatedFiles: [],
                  sourcePath: ".specs/auth-flow/SPEC.md",
                  alreadyExists: true,
                  willImport: collision === "overwriteExisting",
                  warnings: [],
                },
              ],
              unsupportedFiles: [],
              warnings: [],
              skippedPrivateHistory: true,
              totalFilesScanned: 1,
              valid: true,
            },
          },
        };
      },
    });

    const page = await mount(
      <SpecsDialog
        bridge={host.bridge}
        projectSlug="acme"
        projectName="Acme"
        onClose={() => undefined}
      />,
    );

    await act(async () => {
      page.querySelector<HTMLButtonElement>("button.ns-import-trigger")?.click();
    });
    await flush(2);

    const modal = page.querySelector(".ns-import-modal")!;
    // First preview is still pending: collision radios must be disabled while previewLoading is true.
    const overwriteRadio = modal.querySelector<HTMLInputElement>('input[type="radio"][value="overwriteExisting"]')!;
    const skipRadio = modal.querySelector<HTMLInputElement>('input[type="radio"][value="skipExisting"]')!;
    expect(overwriteRadio.disabled).toBe(true);
    expect(skipRadio.disabled).toBe(true);

    // Switch to Portable export tab and back to Legacy to cancel preview #1 and start preview #2 (resolves immediately).
    const tabs = [...modal.querySelectorAll<HTMLButtonElement>('[role="tab"]')];
    const legacyTab = tabs.find((t) => t.textContent?.includes("Legacy .specs/"))!;
    const bundleTab = tabs.find((t) => t.textContent?.includes("Portable export"))!;
    await act(async () => {
      bundleTab.click();
    });
    await flush();
    await act(async () => {
      legacyTab.click();
    });
    await flush();

    // Preview #2 finished: collision controls re-enabled; switch to `overwriteExisting` cleanly.
    expect(overwriteRadio.disabled).toBe(false);
    await act(async () => {
      overwriteRadio.click();
    });
    await flush();
    expect(modal.textContent).toContain("Fresh Overwrite Preview");
    expect(modal.textContent).toContain("Will overwrite");

    // Now resolve the stale first preview -> MUST be ignored!
    await act(async () => {
      resolveFirst({
        kind: "board",
        reply: {
          reply: "nativeSpecImportPreview",
          preview: {
            sourceLabel: ".specs",
            specs: [
              {
                slug: "stale-spec",
                title: "STALE RESPONSE SHOULD NEVER RENDER",
                status: "active",
                priority: "low",
                objective: "Stale",
                criteriaCount: 0,
                milestonesCount: 0,
                relatedFiles: [],
                sourcePath: ".specs/stale/SPEC.md",
                alreadyExists: false,
                willImport: true,
                warnings: [],
              },
            ],
            unsupportedFiles: [],
            warnings: [],
            skippedPrivateHistory: true,
            totalFilesScanned: 1,
            valid: true,
          },
        },
      });
    });
    await flush();

    expect(modal.textContent).toContain("Fresh Overwrite Preview");
    expect(modal.textContent).not.toContain("STALE RESPONSE SHOULD NEVER RENDER");

    // Editing folder path without clicking Preview disables Import selected until re-previewed
    const folderInput = modal.querySelector<HTMLInputElement>("input.ns-import-text-input")!;
    const setInput = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
    await act(async () => {
      setInput?.call(folderInput, "docs/specs");
      folderInput.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await flush();

    expect(modal.querySelector(".ns-import-dirty-hint")?.textContent).toContain("docs/specs");
    expect(modal.querySelector<HTMLButtonElement>("button.ns-import-apply-btn")?.disabled).toBe(true);
  });

  it("hides Import specs on archived projects while preserving read-only Native Specs and Legacy .specs/", async () => {
    const legacyTree: SpecsTreeView = {
      folder: ".specs",
      effective: { on: true, folder: ".specs", variant: "core" },
      exists: true,
      truncated: false,
      entries: [{ name: "legacy.md", path: "legacy.md", kind: "file", size: 40, entries: [] }],
    };
    const host = makeImportHost({
      initialSpecs: [makeSpecView("auth-flow", "Archived Auth Spec")],
      legacyTree,
    });

    const page = await mount(
      <SpecsDialog
        bridge={host.bridge}
        projectSlug="acme"
        projectName="Acme"
        archived
        onClose={() => undefined}
      />,
    );

    expect(page.querySelector("button.ns-import-trigger")).toBeNull();
    expect(page.textContent).not.toContain("Import specs…");
    expect(page.querySelector(".ns-detail-title")?.textContent).toBe("Archived Auth Spec");

    // Legacy tab still readable on archived projects
    const legacyTab = [...page.querySelectorAll<HTMLButtonElement>('[role="tab"]')].find((t) =>
      t.textContent?.includes("Legacy .specs/"),
    )!;
    await act(async () => {
      legacyTab.click();
    });
    await flush();
    expect(page.textContent).toContain("Untouched on disk.");
  });

  it("supports multi-.md file upload via keyboard-switched Portable tab, Select none/all, and blocks apply when preview.valid is false", async () => {
    let invalidPreview = false;
    const host = makeImportHost({
      initialSpecs: [],
      customPreviewHandler: async (source, collision) => {
        if (invalidPreview) {
          return {
            kind: "board",
            reply: {
              reply: "nativeSpecImportPreview",
              preview: {
                sourceLabel: "portable bundle",
                specs: [
                  {
                    slug: "broken-spec",
                    title: "Broken Spec",
                    status: "active",
                    priority: "high",
                    objective: "Invalid",
                    criteriaCount: 0,
                    milestonesCount: 0,
                    relatedFiles: [],
                    sourcePath: "broken-spec.md",
                    alreadyExists: false,
                    willImport: true,
                    warnings: ["Duplicate slug detected."],
                  },
                ],
                unsupportedFiles: [],
                warnings: ["Bundle failed schema validation."],
                skippedPrivateHistory: true,
                totalFilesScanned: 1,
                valid: false,
              },
            },
          };
        }
        const files = source.kind === "portableBundle" ? source.files : [];
        return {
          kind: "board",
          reply: {
            reply: "nativeSpecImportPreview",
            preview: {
              sourceLabel: source.kind === "legacyFolder" ? (source.folder ?? ".specs") : "portable bundle",
              specs: files
                .filter((f) => f.path.endsWith(".md"))
                .map((f) => ({
                  slug: f.path.replace(/\.md$/, ""),
                  title: `Spec ${f.path}`,
                  status: "active" as const,
                  priority: "medium" as const,
                  objective: "",
                  criteriaCount: 1,
                  milestonesCount: 0,
                  relatedFiles: [],
                  sourcePath: f.path,
                  alreadyExists: false,
                  willImport: collision === "skipExisting" || collision === "overwriteExisting",
                  warnings: [],
                })),
              unsupportedFiles: [],
              warnings: [],
              skippedPrivateHistory: true,
              totalFilesScanned: files.length,
              valid: true,
            },
          },
        };
      },
    });

    const page = await mount(
      <SpecsDialog
        bridge={host.bridge}
        projectSlug="acme"
        projectName="Acme"
        onClose={() => undefined}
      />,
    );

    await act(async () => {
      page.querySelector<HTMLButtonElement>("button.ns-import-trigger")?.click();
    });
    await flush();

    const modal = page.querySelector(".ns-import-modal")!;
    // Switch to Portable export via keyboard ArrowRight on source tablist
    const legacyTab = modal.querySelector<HTMLButtonElement>('[role="tab"][aria-selected="true"]')!;
    await act(async () => {
      legacyTab.focus();
      legacyTab.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
    });
    await flush();
    expect(modal.querySelector<HTMLButtonElement>('[role="tab"][aria-selected="true"]')?.textContent).toContain(
      "Portable export",
    );

    // Upload multiple Markdown files directly
    const md1 = new File(["# Alpha\n"], "alpha.md", { type: "text/markdown" });
    const md2 = new File(["# Beta\n"], "beta.md", { type: "text/markdown" });
    const fileInput = modal.querySelector<HTMLInputElement>('input[type="file"]')!;
    Object.defineProperty(fileInput, "files", { value: [md1, md2], configurable: true });
    await act(async () => {
      fileInput.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await flush(6);

    const applyBtn = modal.querySelector<HTMLButtonElement>("button.ns-import-apply-btn")!;
    expect(applyBtn.disabled).toBe(false);
    expect(applyBtn.textContent).toBe("Import selected (2)");

    // Select none disables Import selected; Select all re-enables it
    const selectNoneBtn = [...modal.querySelectorAll<HTMLButtonElement>("button.ns-import-bulk-btn")].find(
      (b) => b.textContent === "Select none",
    )!;
    const selectAllBtn = [...modal.querySelectorAll<HTMLButtonElement>("button.ns-import-bulk-btn")].find(
      (b) => b.textContent === "Select all",
    )!;
    await act(async () => {
      selectNoneBtn.click();
    });
    await flush();
    expect(applyBtn.disabled).toBe(true);
    expect(applyBtn.textContent).toBe("Import selected");

    await act(async () => {
      selectAllBtn.click();
    });
    await flush();
    expect(applyBtn.disabled).toBe(false);
    expect(applyBtn.textContent).toBe("Import selected (2)");

    // Invalid preview (`valid: false`) keeps Import selected disabled and surfaces validation banner
    invalidPreview = true;
    await act(async () => {
      modal.querySelector<HTMLInputElement>('input[type="radio"][value="overwriteExisting"]')?.click();
    });
    await flush();
    expect(modal.querySelector(".ns-import-invalid-banner")?.textContent).toContain("Preview validation failed");
    expect(modal.querySelector(".ns-import-warnings-box")?.textContent).toContain("Bundle failed schema validation.");
    expect(modal.querySelector<HTMLButtonElement>("button.ns-import-apply-btn")?.disabled).toBe(true);
  });

  it("disables collision controls during deferred async file reads, cancels stale reads on tab switch or new pick, and applies exact previewed collision", async () => {
    function makeDeferredFile(name: string, content: string) {
      let resolveBuf!: (buf: ArrayBuffer) => void;
      const bytes = new TextEncoder().encode(content);
      const file = new File([bytes], name, { type: "text/markdown" });
      vi.spyOn(file, "arrayBuffer").mockImplementation(
        () =>
          new Promise<ArrayBuffer>((resolve) => {
            resolveBuf = resolve;
          }),
      );
      return {
        file,
        resolve: () => {
          const buf = new ArrayBuffer(bytes.byteLength);
          new Uint8Array(buf).set(bytes);
          resolveBuf(buf);
        },
      };
    }

    const host = makeImportHost({
      initialSpecs: [makeSpecView("second", "Existing Second Spec")],
    });
    const page = await mount(
      <SpecsDialog
        bridge={host.bridge}
        projectSlug="acme"
        projectName="Acme"
        onClose={() => undefined}
      />,
    );

    await act(async () => {
      page.querySelector<HTMLButtonElement>("button.ns-import-trigger")?.click();
    });
    await flush();

    const modal = page.querySelector(".ns-import-modal")!;
    const tabs = [...modal.querySelectorAll<HTMLButtonElement>('[role="tab"]')];
    const legacyTab = tabs.find((t) => t.textContent?.includes("Legacy .specs/"))!;
    const bundleTab = tabs.find((t) => t.textContent?.includes("Portable export"))!;
    const skipRadio = modal.querySelector<HTMLInputElement>('input[type="radio"][value="skipExisting"]')!;
    const overwriteRadio = modal.querySelector<HTMLInputElement>('input[type="radio"][value="overwriteExisting"]')!;
    const collisionFieldset = modal.querySelector<HTMLFieldSetElement>("fieldset.ns-import-collision")!;

    // Switch to Portable export tab and complete an initial upload so a previous `pickedBundle` exists.
    await act(async () => {
      bundleTab.click();
    });
    await flush();

    const firstFile = new File(["# First\n"], "first.md", { type: "text/markdown" });
    const fileInput = modal.querySelector<HTMLInputElement>('input[type="file"]')!;
    Object.defineProperty(fileInput, "files", { value: [firstFile], configurable: true });
    await act(async () => {
      fileInput.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await flush(6);
    expect(modal.textContent).toContain("Imported first");

    // 1. Start a deferred read for `second.md`: collision controls must be disabled while `readingFiles` is true
    //    and attempting to toggle collision cannot restart the old bundle preview or cause a policy mismatch.
    const deferredSecond = makeDeferredFile("second.md", "# Second\n");
    const previewCountBeforeSecond = host.calls.filter((c) => c.call === "nativeSpecImportPreview").length;
    Object.defineProperty(fileInput, "files", { value: [deferredSecond.file], configurable: true });
    await act(async () => {
      fileInput.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await flush(2);

    expect(modal.querySelector(".ns-import-loading")?.textContent).toContain("Reading selected files offline");
    expect(collisionFieldset.disabled).toBe(true);
    expect(skipRadio.disabled).toBe(true);
    expect(overwriteRadio.disabled).toBe(true);
    expect(modal.querySelector<HTMLButtonElement>("button.ns-import-apply-btn")?.disabled).toBe(true);

    // Clicking disabled overwrite radio while reading must be a no-op (no old bundle preview restarted).
    await act(async () => {
      overwriteRadio.click();
    });
    await flush(2);
    expect(skipRadio.checked).toBe(true);
    expect(overwriteRadio.checked).toBe(false);
    expect(host.calls.filter((c) => c.call === "nativeSpecImportPreview")).toHaveLength(previewCountBeforeSecond);

    // Resolve `second.md` -> finishes reading, previews under `skipExisting`, re-enables collision controls.
    await act(async () => {
      deferredSecond.resolve();
    });
    await flush(6);

    expect(modal.querySelector(".ns-import-loading")).toBeNull();
    expect(collisionFieldset.disabled).toBe(false);
    expect(overwriteRadio.disabled).toBe(false);
    expect(modal.textContent).toContain("Imported second");
    expect(modal.textContent).toContain("Will skip");

    // Switch to `overwriteExisting` now that controls are enabled, verify preview updates, then apply -> exact policy sent!
    await act(async () => {
      overwriteRadio.click();
    });
    await flush(6);
    expect(modal.textContent).toContain("Will overwrite");
    const applyBtn = modal.querySelector<HTMLButtonElement>("button.ns-import-apply-btn")!;
    expect(applyBtn.disabled).toBe(false);

    await act(async () => {
      applyBtn.click();
    });
    await flush(6);

    const applyCalls = host.calls.filter((c) => c.call === "nativeSpecImportApply");
    expect(applyCalls).toHaveLength(1);
    expect(applyCalls[0]).toEqual({
      call: "nativeSpecImportApply",
      source: { kind: "portableBundle", files: [{ path: "second.md", content: "# Second\n" }] },
      collision: "overwriteExisting",
      slugs: ["second"],
    });

    // Reset after apply to test tab-switch cancellation and newer-pick cancellation.
    const importAnotherBtn = [...modal.querySelectorAll<HTMLButtonElement>("button")].find(
      (b) => b.textContent === "Import another",
    )!;
    await act(async () => {
      importAnotherBtn.click();
    });
    await flush(6);

    // 2. Start deferred read `stale-tab.md`, then switch to Legacy tab before it resolves.
    const deferredTab = makeDeferredFile("stale-tab.md", "# Stale Tab\n");
    const fileInput2 = modal.querySelector<HTMLInputElement>('input[type="file"]')!;
    Object.defineProperty(fileInput2, "files", { value: [deferredTab.file], configurable: true });
    await act(async () => {
      fileInput2.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await flush(2);
    expect(modal.querySelector(".ns-import-loading")?.textContent).toContain("Reading selected files offline");

    await act(async () => {
      legacyTab.click();
    });
    await flush(6);

    // Reading state is cleared immediately and Legacy preview renders cleanly.
    expect(modal.querySelector(".ns-import-loading")).toBeNull();
    expect(modal.textContent).toContain("Authentication Flow (Legacy)");
    expect(overwriteRadio.disabled).toBe(false);

    const portablePreviewsBeforeTabResolve = host.calls.filter(
      (c) => c.call === "nativeSpecImportPreview" && c.source.kind === "portableBundle",
    ).length;

    // Resolving the cancelled read MUST NOT trigger a stale preview or strand `readingFiles = true`.
    await act(async () => {
      deferredTab.resolve();
    });
    await flush(6);
    expect(
      host.calls.filter((c) => c.call === "nativeSpecImportPreview" && c.source.kind === "portableBundle"),
    ).toHaveLength(portablePreviewsBeforeTabResolve);
    expect(modal.querySelector(".ns-import-loading")).toBeNull();
    expect(modal.textContent).toContain("Authentication Flow (Legacy)");

    // 3. Switch back to Portable export tab and pick `stale-pick.md` (deferred #1), then supersede with
    //    `fresh-pick.md` (deferred #2) before #1 resolves.
    await act(async () => {
      bundleTab.click();
    });
    await flush(6);

    const deferredStalePick = makeDeferredFile("stale-pick.md", "# Stale Pick\n");
    const deferredFreshPick = makeDeferredFile("fresh-pick.md", "# Fresh Pick\n");
    const fileInput3 = modal.querySelector<HTMLInputElement>('input[type="file"]')!;

    Object.defineProperty(fileInput3, "files", { value: [deferredStalePick.file], configurable: true });
    await act(async () => {
      fileInput3.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await flush(2);
    expect(modal.querySelector(".ns-import-loading")?.textContent).toContain("Reading selected files offline");

    Object.defineProperty(fileInput3, "files", { value: [deferredFreshPick.file], configurable: true });
    await act(async () => {
      fileInput3.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await flush(2);

    const previewsBeforeSupersedeResolve = host.calls.filter((c) => c.call === "nativeSpecImportPreview").length;

    // Resolve stale #1 FIRST while fresh #2 is still pending -> ignored, still reading #2.
    await act(async () => {
      deferredStalePick.resolve();
    });
    await flush(4);
    expect(host.calls.filter((c) => c.call === "nativeSpecImportPreview")).toHaveLength(previewsBeforeSupersedeResolve);
    expect(modal.querySelector(".ns-import-loading")?.textContent).toContain("Reading selected files offline");

    // Resolve fresh #2 -> finishes reading and previews ONLY `fresh-pick.md`.
    await act(async () => {
      deferredFreshPick.resolve();
    });
    await flush(6);

    expect(modal.querySelector(".ns-import-loading")).toBeNull();
    expect(modal.textContent).toContain("Imported fresh-pick");
    expect(modal.textContent).not.toContain("stale-pick");

    // 4. Reverse resolution order: pick slow `stale-late.md`, supersede with immediate `instant-final.md`,
    //    then resolve `stale-late.md` AFTER `instant-final.md` has already previewed -> stale read must be ignored.
    const deferredLateStale = makeDeferredFile("stale-late.md", "# Stale Late\n");
    const instantFinal = new File(["# Instant Final\n"], "instant-final.md", { type: "text/markdown" });

    Object.defineProperty(fileInput3, "files", { value: [deferredLateStale.file], configurable: true });
    await act(async () => {
      fileInput3.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await flush(2);
    expect(modal.querySelector(".ns-import-loading")?.textContent).toContain("Reading selected files offline");

    Object.defineProperty(fileInput3, "files", { value: [instantFinal], configurable: true });
    await act(async () => {
      fileInput3.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await flush(6);

    expect(modal.querySelector(".ns-import-loading")).toBeNull();
    expect(modal.textContent).toContain("Imported instant-final");

    const previewsBeforeLateResolve = host.calls.filter((c) => c.call === "nativeSpecImportPreview").length;
    await act(async () => {
      deferredLateStale.resolve();
    });
    await flush(6);

    expect(host.calls.filter((c) => c.call === "nativeSpecImportPreview")).toHaveLength(previewsBeforeLateResolve);
    expect(modal.textContent).toContain("Imported instant-final");
    expect(modal.textContent).not.toContain("stale-late");

    // Apply verifies `nativeSpecImportApply` sends `instant-final.md` with exact verified policy (`overwriteExisting`).
    await act(async () => {
      modal.querySelector<HTMLButtonElement>("button.ns-import-apply-btn")?.click();
    });
    await flush(6);

    const latestApply = host.calls.filter((c) => c.call === "nativeSpecImportApply").at(-1);
    expect(latestApply).toEqual({
      call: "nativeSpecImportApply",
      source: { kind: "portableBundle", files: [{ path: "instant-final.md", content: "# Instant Final\n" }] },
      collision: "overwriteExisting",
      slugs: ["instant-final"],
    });
  });
});
