// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { BoardCall } from "../../bindings/BoardCall";
import type { HostResponse } from "../../bindings/HostResponse";
import type { NativeSpecSummary } from "../../bindings/NativeSpecSummary";
import type { NativeSpecView } from "../../bindings/NativeSpecView";
import type { ProjectView } from "../../bindings/ProjectView";
import type { SpecExportBundle } from "../../bindings/SpecExportBundle";
import type { SpecsTreeView } from "../../bindings/SpecsTreeView";
import type { Bridge } from "../../host/bridge";
import { SpecsDialog } from "../dialogs/SpecsDialog";
import { setMermaidLoaderForTests } from "../specDiagrams";
import type { ExportPayload, ExportSaveResult } from "./exportBundle";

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
  setMermaidLoaderForTests(null);
  vi.restoreAllMocks();
});

async function flush(turns = 5): Promise<void> {
  for (let i = 0; i < turns; i += 1) {
    await act(async () => {
      await Promise.resolve();
    });
  }
}

async function flushMacrotasks(count = 4): Promise<void> {
  for (let i = 0; i < count; i += 1) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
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

/** A project's Main, a thread named apart, and the one being looked at. */
const THREADS: ProjectView[] = [["pantry", "Pantry"], ["pantry-billing", "Billing"], ["acme", "reminders"]].map(([slug, name]) => ({
  slug: slug!, name: name!, dir: "/work/pantry", description: null, paused: false, workspace: { id: 1, name: "Pantry" }, storeId: 1,
}));

const TS = Date.UTC(2026, 11, 17, 12, 0, 0);

function makeAuthSpec(overrides: Partial<NativeSpecView> = {}): NativeSpecView {
  return {
    slug: "auth-flow",
    title: "Authentication & Session Flow",
    status: "active",
    priority: "high",
    objective: "Deliver **token-rotated** session auth with explicit owner acceptance.",
    revision: 1,
    bodyMd: [
      "## Architecture",
      "",
      "```mermaid",
      "flowchart LR",
      "  Client --> Host",
      "```",
      "",
      "- Zero external CDN requests.",
    ].join("\n"),
    milestones: [
      { id: "M1", title: "Token Rotation", status: "completed", summary: "Rotating refresh tokens shipped." },
      { id: "M2", title: "Audit Trail", status: "in_progress", summary: "Streaming verification records." },
    ],
    criteria: [
      {
        seq: 1,
        text: "Refresh tokens rotate on every use",
        accepted: true,
        acceptedBy: "owner",
        acceptedAtMs: TS,
        updatedAtMs: TS,
      },
      {
        seq: 2,
        text: "Revoked sessions invalidate immediately across tabs",
        accepted: false,
        needsRecheck: true,
        updatedAtMs: TS,
      },
    ],
    linkedTasks: [
      { id: "T-12", title: "Implement rotation store", state: "finished", assignee: "be1", outcome: "success" },
      { id: "T-15", title: "Cross-tab revocation sync", state: "queued", assignee: "fe1", blockedByPausedSpec: true },
      { id: "T-19", title: "Hardware token fallback", state: "waiting", assignee: "be2", outcome: "blocked" },
    ],
    linkedMemory: [
      {
        handle: "M-4",
        kind: "decision",
        topic: "choice",
        author: "chief",
        authorRole: "chief",
        createdAtMs: TS,
        summary: "Use opaque rotated refresh handles rather than stateless JWTs.",
        basis: "reported",
        limitation: "none_stated",
      },
      {
        handle: "M-7",
        kind: "verification",
        topic: "test",
        author: "qa1",
        authorRole: "qa",
        createdAtMs: TS,
        summary: "Verified revocation clears all active browser contexts in 40ms.",
        basis: "observed",
        limitation: "partial",
        verdict: "pass",
      },
    ],
    progress: {
      criteriaTotal: 2,
      criteriaAccepted: 1,
      criteriaRecheck: 1,
      tasksTotal: 3,
      tasksFinished: 1,
      tasksActive: 2,
      tasksCancelled: 0,
    },
    createdAtMs: TS,
    updatedAtMs: TS,
    ...overrides,
  };
}

function makeBillingSpec(overrides: Partial<NativeSpecView> = {}): NativeSpecView {
  return {
    slug: "billing-v2",
    title: "Usage Metering & Invoices",
    status: "paused",
    priority: "medium",
    objective: "Track metered API usage cleanly.",
    revision: 1,
    bodyMd: "Invoice generation runs nightly.",
    milestones: [],
    criteria: [
      { seq: 1, text: "Monthly rollups are idempotent", accepted: false, updatedAtMs: TS },
    ],
    linkedTasks: [
      { id: "T-24", title: "Rollup cron", state: "queued", assignee: "be1", blockedByPausedSpec: true },
    ],
    linkedMemory: [],
    progress: {
      criteriaTotal: 1,
      criteriaAccepted: 0,
      criteriaRecheck: 0,
      tasksTotal: 1,
      tasksFinished: 0,
      tasksActive: 1,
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

function makeNativeHost({
  initialSpecs,
  legacyTree = null,
  exportWarnings = [],
  failExport = null,
}: {
  initialSpecs: NativeSpecView[];
  legacyTree?: SpecsTreeView | null;
  exportWarnings?: string[];
  failExport?: string | null;
}) {
  const bySlug = new Map<string, NativeSpecView>(initialSpecs.map((s) => [s.slug, structuredClone(s)]));
  const calls: BoardCall[] = [];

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
        case "nativeSpecSetStatus": {
          const nextStatus = req.call.status;
          const found = bySlug.get(req.call.slug);
          if (!found) return { kind: "error", code: "not-found", message: `Unknown spec ${req.call.slug}` };
          const updated: NativeSpecView = {
            ...found,
            status: nextStatus,
            linkedTasks: found.linkedTasks.map((t) => ({
              ...t,
              blockedByPausedSpec: nextStatus === "paused",
            })),
          };
          bySlug.set(updated.slug, updated);
          return { kind: "board", reply: { reply: "nativeSpec", spec: structuredClone(updated) } };
        }
        case "nativeSpecCriterionAccept": {
          const targetSeq = req.call.seq;
          const accepted = req.call.accepted;
          const found = bySlug.get(req.call.slug);
          if (!found) return { kind: "error", code: "not-found", message: `Unknown spec ${req.call.slug}` };
          const nextCriteria = found.criteria.map((c) => {
            if (c.seq !== targetSeq) return c;
            const next = { ...c, accepted, needsRecheck: false };
            if (accepted) {
              next.acceptedBy = "you";
              next.acceptedAtMs = TS;
            } else {
              delete next.acceptedBy;
              delete next.acceptedAtMs;
            }
            return next;
          });
          const updated: NativeSpecView = {
            ...found,
            criteria: nextCriteria,
            progress: {
              ...found.progress,
              criteriaAccepted: nextCriteria.filter((c) => c.accepted).length,
              criteriaRecheck: nextCriteria.filter((c) => c.needsRecheck).length,
            },
          };
          bySlug.set(updated.slug, updated);
          return { kind: "board", reply: { reply: "nativeSpec", spec: structuredClone(updated) } };
        }
        case "nativeSpecExport": {
          if (failExport) {
            return { kind: "error", code: "export-failed", message: failExport };
          }
          const slug = req.call.slug;
          const selected = slug ? [bySlug.get(slug)].filter((s): s is NativeSpecView => Boolean(s)) : [...bySlug.values()];
          const files =
            slug && selected.length === 1
              ? [{ path: `${selected[0]!.slug}/SPEC.md`, content: `# ${selected[0]!.title}\n\n${selected[0]!.bodyMd}\n` }]
              : [
                  { path: "INDEX.md", content: `# Specs\n${selected.map((s) => `- ${s.slug}`).join("\n")}\n` },
                  ...selected.map((s) => ({ path: `${s.slug}/SPEC.md`, content: `# ${s.title}\n` })),
                ];
          const bundle: SpecExportBundle = {
            projectSlug: "acme",
            exportedAtMs: TS,
            specCount: selected.length,
            files,
            ...(exportWarnings.length > 0 ? { warnings: exportWarnings } : {}),
          };
          return { kind: "board", reply: { reply: "nativeSpecExport", bundle } };
        }
        case "specsTree":
          if (!legacyTree) {
            return {
              kind: "board",
              reply: {
                reply: "specsTree",
                tree: {
                  folder: ".specs",
                  effective: { on: false, folder: ".specs" },
                  exists: false,
                  truncated: false,
                  entries: [],
                },
              },
            };
          }
          return { kind: "board", reply: { reply: "specsTree", tree: legacyTree } };
        case "specsFile":
          return {
            kind: "board",
            reply: {
              reply: "specsFile",
              file: {
                folder: ".specs",
                path: req.call.path,
                content: "# Legacy File\n\nStill readable on disk.",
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
  /** Another thread wrote this spec. */
  const put = (spec: NativeSpecView) => void bySlug.set(spec.slug, spec);
  return { bridge, calls, put };
}

describe("Owner Read-First Native Specs UI (`NS-03`)", () => {
  it("displays multiple active/paused specs, status filters, derived progress, offline Mermaid, criteria, milestones, blockers, Board tasks, and CF4 Memory", async () => {
    setMermaidLoaderForTests(async () => ({
      initialize() {},
      async render() {
        return { svg: '<svg xmlns="http://www.w3.org/2000/svg"><text>Client to Host</text></svg>' };
      },
    }));

    const secondActive = makeBillingSpec({ slug: "search-idx", title: "Live Search Index", status: "active", priority: "low" });
    const host = makeNativeHost({ initialSpecs: [makeAuthSpec(), secondActive, makeBillingSpec()] });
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
    await flushMacrotasks(4);

    // No manual spec creation/editing inputs exist
    expect(page.querySelector("input, textarea")).toBeNull();
    // No legacy tab when no legacy files exist on disk
    expect(page.querySelector('[role="tablist"]')).toBeNull();

    // Multiple active specs coexist cleanly in list
    const cards = [...page.querySelectorAll<HTMLButtonElement>("button.ns-card")];
    expect(cards.map((c) => c.dataset.specSlug)).toEqual(["auth-flow", "search-idx", "billing-v2"]);
    expect(cards[0]?.textContent).toContain("1/2 criteria");
    expect(cards[0]?.textContent).toContain("1/3 tasks");
    expect(cards[0]?.textContent).toContain("Needs recheck · 1");

    // Offline Mermaid rendered locally inside body Markdown
    const diagram = page.querySelector<HTMLElement>("figure.spec-diagram");
    expect(diagram?.dataset.state).toBe("drawn");
    expect(diagram?.querySelector("svg text")?.textContent).toBe("Client to Host");

    // Criteria: explicit accepted provenance + needs recheck highlight
    const criteria = [...page.querySelectorAll<HTMLElement>(".ns-criterion")];
    expect(criteria).toHaveLength(2);
    expect(criteria[0]?.textContent).toContain("Accepted");
    expect(criteria[0]?.textContent).toContain("by owner");
    expect(criteria[1]?.dataset.recheck).toBe("true");
    expect(criteria[1]?.textContent).toContain("Needs recheck");

    // Milestones & derived blockers (paused-spec hold, blocked task, recheck criterion)
    const milestones = [...page.querySelectorAll(".ns-milestone")];
    expect(milestones).toHaveLength(2);
    expect(milestones[0]?.textContent).toContain("M1");
    expect(milestones[0]?.textContent).toContain("Token Rotation");
    const blockers = [...page.querySelectorAll<HTMLElement>(".ns-blocker")];
    expect(blockers.map((b) => b.dataset.kind)).toEqual(["paused-spec", "blocked-task", "criterion-recheck"]);

    // Linked Board tasks & assignees + Held by paused spec pill
    const tasks = [...page.querySelectorAll<HTMLElement>(".ns-task-row")];
    expect(tasks).toHaveLength(3);
    expect(tasks[1]?.textContent).toContain("T-15");
    expect(tasks[1]?.textContent).toContain("@fe1");
    expect(tasks[1]?.textContent).toContain("Held by paused spec");
    expect(tasks[2]?.textContent).toContain("Blocked");

    // Linked CF4 Memory decisions & verification evidence (author observed, never host verified)
    const memories = [...page.querySelectorAll<HTMLElement>(".ns-memory-row")];
    expect(memories).toHaveLength(2);
    expect(memories[0]?.textContent).toContain("M-4");
    expect(memories[0]?.textContent).toContain("Decision");
    expect(memories[0]?.textContent).toContain("reported");
    expect(memories[1]?.textContent).toContain("M-7");
    expect(memories[1]?.textContent).toContain("Verification");
    expect(memories[1]?.textContent).toContain("Pass");
    expect(memories[1]?.textContent).toContain("author observed");
    expect(memories[1]?.textContent).toContain("Partial scope");
    expect(page.textContent).not.toContain("host verified");

    // Status filter pills filter list cleanly
    const pausedFilter = page.querySelector<HTMLButtonElement>('button.ns-filter-pill[data-filter="paused"]')!;
    await act(async () => {
      pausedFilter.click();
    });
    await flush();
    expect([...page.querySelectorAll<HTMLButtonElement>("button.ns-card")].map((c) => c.dataset.specSlug)).toEqual([
      "billing-v2",
    ]);
    expect(page.querySelector(".ns-detail-title")?.textContent).toBe("Usage Metering & Invoices");

    // Empty filter bucket shows Show all reset button
    const archivedFilter = page.querySelector<HTMLButtonElement>('button.ns-filter-pill[data-filter="archived"]')!;
    await act(async () => {
      archivedFilter.click();
    });
    await flush();
    expect(page.textContent).toContain("No archived specs.");
    const resetBtn = page.querySelector<HTMLButtonElement>("button.ns-reset-filter")!;
    await act(async () => {
      resetBtn.click();
    });
    await flush();
    expect(page.querySelectorAll("button.ns-card")).toHaveLength(3);
  });

  it("toggles Quick Pause/Resume and explicit criterion Accept/Unaccept, refreshing list, detail, and board", async () => {
    const host = makeNativeHost({ initialSpecs: [makeAuthSpec()] });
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

    // Pause active spec
    const pauseBtn = page.querySelector<HTMLButtonElement>("button.ns-pause-btn")!;
    expect(pauseBtn.textContent).toBe("Pause");
    await act(async () => {
      pauseBtn.click();
    });
    await flush();
    expect(host.calls).toContainEqual({ call: "nativeSpecSetStatus", slug: "auth-flow", status: "paused" });
    expect(page.querySelector<HTMLButtonElement>("button.ns-pause-btn")?.textContent).toBe("Resume");
    expect(page.querySelector('.ns-card[data-spec-slug="auth-flow"]')?.getAttribute("data-status")).toBe("paused");
    expect(onChanged).toHaveBeenCalledTimes(1);

    // Resume paused spec
    await act(async () => {
      page.querySelector<HTMLButtonElement>("button.ns-pause-btn")?.click();
    });
    await flush();
    expect(host.calls).toContainEqual({ call: "nativeSpecSetStatus", slug: "auth-flow", status: "active" });
    expect(page.querySelector<HTMLButtonElement>("button.ns-pause-btn")?.textContent).toBe("Pause");
    expect(onChanged).toHaveBeenCalledTimes(2);

    // Accept criterion #2 (clears Needs recheck and updates progress bar to 2/2)
    const accept2 = page.querySelector<HTMLButtonElement>('button[aria-label="Accept criterion 2"]')!;
    await act(async () => {
      accept2.click();
    });
    await flush();
    expect(host.calls).toContainEqual({ call: "nativeSpecCriterionAccept", slug: "auth-flow", seq: 2, accepted: true });
    expect(page.querySelector('.ns-card[data-spec-slug="auth-flow"]')?.textContent).toContain("2/2 criteria");
    expect(page.querySelector('.ns-card[data-spec-slug="auth-flow"] .ns-recheck-pill')).toBeNull();
    expect(onChanged).toHaveBeenCalledTimes(3);

    // Unaccept criterion #1
    const unaccept1 = page.querySelector<HTMLButtonElement>('button[aria-label="Unaccept criterion 1"]')!;
    await act(async () => {
      unaccept1.click();
    });
    await flush();
    expect(host.calls).toContainEqual({ call: "nativeSpecCriterionAccept", slug: "auth-flow", seq: 1, accepted: false });
    expect(page.querySelector('.ns-card[data-spec-slug="auth-flow"]')?.textContent).toContain("1/2 criteria");
  });

  it("gates Pause/Resume and criterion acceptance as read-only when thread is archived", async () => {
    const host = makeNativeHost({ initialSpecs: [makeAuthSpec()] });

    const page = await mount(
      <SpecsDialog
        bridge={host.bridge}
        projectSlug="acme"
        projectName="Acme"
        archived
        onClose={() => undefined}
      />,
    );

    expect(page.querySelector(".ns-archived-banner")?.textContent).toContain("thread is archived");
    const pauseBtn = page.querySelector<HTMLButtonElement>("button.ns-pause-btn")!;
    expect(pauseBtn.disabled).toBe(true);
    const criterionButtons = [...page.querySelectorAll<HTMLButtonElement>("button.ns-criterion-btn")];
    expect(criterionButtons.length).toBeGreaterThan(0);
    expect(criterionButtons.every((btn) => btn.disabled)).toBe(true);

    // Clicking disabled buttons emits zero mutation calls
    await act(async () => {
      pauseBtn.click();
      criterionButtons[0]?.click();
    });
    await flush();
    expect(host.calls.some((c) => c.call === "nativeSpecSetStatus" || c.call === "nativeSpecCriterionAccept")).toBe(false);
  });

  it("exports single spec and all specs with transparent bundle warnings, and handles cancel cleanly", async () => {
    const host = makeNativeHost({
      initialSpecs: [makeAuthSpec(), makeBillingSpec()],
      exportWarnings: ["Skipped unsupported binary attachment: diagram.psd"],
    });
    const savedPayloads: ExportPayload[] = [];
    let nextResult: ExportSaveResult = { ok: true, filename: "auth-flow.md", confirmed: true };
    const saveExport = vi.fn(async (payload: ExportPayload) => {
      savedPayloads.push(payload);
      return nextResult;
    });

    const page = await mount(
      <SpecsDialog
        bridge={host.bridge}
        projectSlug="acme"
        projectName="Acme"
        saveExport={saveExport}
        onClose={() => undefined}
      />,
    );

    // 1. Export current spec (.md) + transparent warning display
    await act(async () => {
      page.querySelector<HTMLButtonElement>("button.ns-export-btn")?.click();
    });
    await flush();
    expect(host.calls).toContainEqual({ call: "nativeSpecExport", slug: "auth-flow" });
    expect(savedPayloads[0]?.kind).toBe("markdown");
    expect(savedPayloads[0]?.filename).toBe("auth-flow.md");
    expect(page.querySelector(".ns-export-feedback")?.textContent).toContain("Exported spec to auth-flow.md.");
    expect(page.querySelector(".ns-export-warnings")?.textContent).toContain("Skipped unsupported binary attachment");

    // 2. Export all specs (.zip)
    nextResult = { ok: true, filename: "acme-specs.zip", confirmed: false };
    const exportAllBtn = [...page.querySelectorAll<HTMLButtonElement>(".specs-viewer-actions button")].find(
      (b) => b.textContent === "Export all",
    )!;
    await act(async () => {
      exportAllBtn.click();
    });
    await flush();
    expect(host.calls).toContainEqual({ call: "nativeSpecExport" });
    expect(savedPayloads[1]?.kind).toBe("zip");
    expect(savedPayloads[1]?.filename).toBe("acme-specs.zip");
    expect(page.querySelector(".ns-export-feedback")?.textContent).toContain("Exported 2 specs to acme-specs.zip.");

    // 3. Cancel save shows neutral cancelled notice
    nextResult = { ok: false, cancelled: true };
    await act(async () => {
      exportAllBtn.click();
    });
    await flush();
    expect(page.querySelector(".ns-export-feedback")?.textContent).toContain("Export cancelled.");
  });

  it("shows each CF4 Memory entry once, saying whether it was linked, came from a linked task, or both", async () => {
    const base = makeAuthSpec().linkedMemory[0]!;
    const spec = makeAuthSpec({
      linkedMemory: [
        { ...base, handle: "M-2", kind: "finding", explicitLink: true },
        { ...base, handle: "M-4", viaTaskId: "T-1807" },
        { ...base, handle: "M-7", explicitLink: true, viaTaskId: "T-1807" },
        { ...base, handle: "M-9" },
      ],
    });
    const host = makeNativeHost({ initialSpecs: [spec] });

    const page = await mount(
      <SpecsDialog bridge={host.bridge} projectSlug="acme" projectName="Acme" onClose={() => undefined} />,
    );
    await flushMacrotasks(4);

    const rows = [...page.querySelectorAll<HTMLElement>(".ns-memory-row")];
    expect(rows.map((row) => row.dataset.handle)).toEqual(["M-2", "M-4", "M-7", "M-9"]);
    const provenance = rows.map((row) =>
      [...row.querySelectorAll<HTMLElement>("[data-provenance]")].map((chip) => [chip.dataset.provenance, chip.textContent]),
    );
    expect(provenance).toEqual([
      [["linked", "Linked"]],
      [["task", "via T-1807"]],
      [
        ["linked", "Linked"],
        ["task", "via T-1807"],
      ],
      [],
    ]);
  });

  it("shows what other threads that share the spec have of it: their unfinished tasks, their memory, and what Pause holds", async () => {
    const base = makeAuthSpec().linkedMemory[0]!;
    const shared = makeAuthSpec({ tasksElsewhere: 3, linkedMemory: [
      { ...base, handle: "M-2", originThread: "Billing" },
      { ...base, handle: "M-4" },
      { ...base, handle: "M-5", originThread: "Pantry" },
      { ...base, handle: "M-6", originThread: "Removed since" },
    ] });
    const elsewhereOnly = makeBillingSpec({ tasksElsewhere: 1, linkedTasks: [] });
    const host = makeNativeHost({ initialSpecs: [shared, elsewhereOnly] });
    const page = await mount(
      <SpecsDialog bridge={host.bridge} projectSlug="acme" projectName="Acme" projects={THREADS} onClose={() => undefined} />,
    );
    await flushMacrotasks(4);

    const tasks = () => page.querySelector<HTMLElement>('[aria-labelledby="ns-sec-tasks"]')!;
    expect([...tasks().querySelectorAll(".ns-section-count")].map((one) => one.textContent)).toEqual(["3", "+3 in other threads"]);
    expect(
      [...page.querySelectorAll<HTMLElement>(".ns-memory-row")].map((row) => [row.dataset.handle, row.querySelector('[data-provenance="thread"]')?.textContent]),
    ).toEqual([["M-2", "from Billing"], ["M-4", undefined], ["M-5", "from Main"], ["M-6", "from Removed since"]]);
    expect(page.querySelector(".ns-pause-btn")?.getAttribute("title")).toBe(
      "Pause this spec to hold new and queued linked tasks, in every thread that shares it.",
    );

    await act(async () => page.querySelector<HTMLElement>('.ns-card[data-spec-slug="billing-v2"]')!.click());
    await flushMacrotasks(4);
    expect(tasks().textContent).toContain("+1 in other threads");
    expect(tasks().textContent).toContain("No Board tasks of this thread linked to this spec yet.");
  });

  it("says nothing of other threads where none has unfinished tasks on the spec", async () => {
    const host = makeNativeHost({ initialSpecs: [makeAuthSpec()] });
    const page = await mount(
      <SpecsDialog bridge={host.bridge} projectSlug="acme" projectName="Acme" onClose={() => undefined} />,
    );
    await flushMacrotasks(4);
    expect(page.querySelector(".ns-detail")?.textContent).not.toContain("other threads");
    expect(page.querySelector('[data-provenance="thread"]')).toBeNull();
  });

  it("renders crisp empty state and preserves Legacy .specs/ tab access when legacy files exist on disk", async () => {
    const legacyTree: SpecsTreeView = {
      folder: ".specs",
      effective: { on: true, folder: ".specs" },
      exists: true,
      truncated: false,
      entries: [{ name: "legacy.md", path: "legacy.md", kind: "file", size: 40, entries: [] }],
    };
    const host = makeNativeHost({ initialSpecs: [], legacyTree });

    const page = await mount(
      <SpecsDialog
        bridge={host.bridge}
        projectSlug="acme"
        projectName="Acme"
        onClose={() => undefined}
      />,
    );

    // Defaults to Native Specs empty state explaining specs are always available
    expect(page.querySelector(".ns-empty-title")?.textContent).toBe("No specs yet");
    expect(page.textContent).toContain("always available in every thread");
    expect(page.textContent).toContain("Ask your Chief in");

    // Source toggle tablist present with Specs selected by default
    const tabs = [...page.querySelectorAll<HTMLButtonElement>('[role="tab"]')];
    expect(tabs.map((t) => [t.textContent, t.getAttribute("aria-selected")])).toEqual([
      ["Specs", "true"],
      ["Legacy .specs/", "false"],
    ]);

    // Switch to Legacy .specs/ via keyboard ArrowRight
    await act(async () => {
      tabs[0]?.focus();
      tabs[0]?.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
    });
    await flush();
    expect(tabs[1]?.getAttribute("aria-selected")).toBe("true");
    expect(page.textContent).toContain("Still readable on disk.");
  });

  it("hides stale spec detail immediately when switching to a slow-loading spec and prevents stale mutation races", async () => {
    const auth = makeAuthSpec();
    const billing = makeBillingSpec();
    const calls: BoardCall[] = [];
    let resolveBillingGet!: (res: HostResponse) => void;
    let resolveAuthPause!: (res: HostResponse) => void;
    let holdBillingGet = true;
    let holdAuthPause = false;
    let authStatus: "active" | "paused" = "active";

    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req): Promise<HostResponse> => {
        if (req.op !== "board") return { kind: "ok" };
        calls.push(req.call);
        if (req.call.call === "nativeSpecList") {
          return {
            kind: "board",
            reply: {
              reply: "nativeSpecs",
              specs: [summaryOf({ ...auth, status: authStatus }), summaryOf(billing)],
            },
          };
        }
        if (req.call.call === "nativeSpecGet") {
          if (req.call.slug === "auth-flow") {
            return { kind: "board", reply: { reply: "nativeSpec", spec: { ...auth, status: authStatus } } };
          }
          if (req.call.slug === "billing-v2") {
            if (holdBillingGet) {
              return new Promise<HostResponse>((resolve) => {
                resolveBillingGet = resolve;
              });
            }
            return { kind: "board", reply: { reply: "nativeSpec", spec: billing } };
          }
        }
        if (req.call.call === "nativeSpecSetStatus" && req.call.slug === "auth-flow") {
          const next = req.call.status === "paused" ? "paused" : "active";
          if (holdAuthPause) {
            return new Promise<HostResponse>((resolve) => {
              resolveAuthPause = (res) => {
                authStatus = next;
                resolve(res);
              };
            });
          }
          authStatus = next;
          return { kind: "board", reply: { reply: "nativeSpec", spec: { ...auth, status: next } } };
        }
        return { kind: "ok" };
      },
    };

    const page = await mount(
      <SpecsDialog
        bridge={bridge}
        projectSlug="acme"
        projectName="Acme"
        onClose={() => undefined}
      />,
    );

    // Spec A is initially loaded
    expect(page.querySelector(".ns-detail-title")?.textContent).toBe("Authentication & Session Flow");

    // 1. Switch to slow-loading Spec B: Spec A's detail & Pause/Accept/Export buttons MUST disappear immediately!
    const billingCard = page.querySelector<HTMLButtonElement>('button.ns-card[data-spec-slug="billing-v2"]')!;
    await act(async () => {
      billingCard.click();
    });
    expect(page.querySelector(".ns-detail-title")).toBeNull();
    expect(page.querySelector("button.ns-pause-btn")).toBeNull();
    expect(page.querySelector("button.ns-criterion-btn")).toBeNull();
    expect(page.querySelector("button.ns-export-btn")).toBeNull();
    expect(page.querySelector(".ns-detail")?.textContent).toContain("Loading spec billing-v2");
    expect(calls.some((c) => c.call === "nativeSpecSetStatus")).toBe(false);

    // Resolve Spec B load -> Spec B renders cleanly
    await act(async () => {
      resolveBillingGet({ kind: "board", reply: { reply: "nativeSpec", spec: billing } });
    });
    await flush();
    expect(page.querySelector(".ns-detail-title")?.textContent).toBe("Usage Metering & Invoices");

    // 2. In-flight mutation race: switch back to A, click Pause (held), switch to B immediately, then resolve A's Pause
    holdBillingGet = false;
    holdAuthPause = true;
    await act(async () => {
      page.querySelector<HTMLButtonElement>('button.ns-card[data-spec-slug="auth-flow"]')?.click();
    });
    await flush();
    expect(page.querySelector(".ns-detail-title")?.textContent).toBe("Authentication & Session Flow");

    await act(async () => {
      page.querySelector<HTMLButtonElement>("button.ns-pause-btn")?.click();
    });
    await act(async () => {
      page.querySelector<HTMLButtonElement>('button.ns-card[data-spec-slug="billing-v2"]')?.click();
    });
    await flush();
    expect(page.querySelector(".ns-detail-title")?.textContent).toBe("Usage Metering & Invoices");

    // Resolve earlier Pause reply for A -> MUST NOT overwrite Spec B's detail, while A's card status updates to paused
    await act(async () => {
      resolveAuthPause({ kind: "board", reply: { reply: "nativeSpec", spec: { ...auth, status: "paused" } } });
    });
    await flush();
    expect(page.querySelector(".ns-detail-title")?.textContent).toBe("Usage Metering & Invoices");
    expect(page.querySelector('.ns-card[data-spec-slug="auth-flow"]')?.getAttribute("data-status")).toBe("paused");
  });

  describe("as the board changes, which a thread that shares the specs does too", () => {
    const at = (bridge: Bridge, change: number) => (
      <SpecsDialog bridge={bridge} projectSlug="acme" projectName="Acme" change={change} onClose={() => undefined} />
    );
    const changeTo = async (bridge: Bridge, change: number) => {
      await act(async () => root?.render(at(bridge, change)));
      await flush();
    };
    const title = (page: ParentNode) => page.querySelector(".ns-detail-title")?.textContent;
    const button = (page: ParentNode, selector: string) => page.querySelector<HTMLButtonElement>(selector)!;

    it("reads the list and the spec shown again in place, and nothing where the board is as it was", async () => {
      const specs = [makeAuthSpec(), makeBillingSpec()];
      const host = makeNativeHost({ initialSpecs: specs });
      const page = await mount(at(host.bridge, 1));
      await act(async () => button(page, '.ns-card[data-spec-slug="billing-v2"]').click());
      await flush();
      const pane = page.querySelector<HTMLElement>(".ns-detail")!;
      pane.scrollTop = 120;
      host.calls.length = 0;

      await changeTo(host.bridge, 1);
      expect(host.calls).toEqual([]);

      host.put(makeBillingSpec({ title: "Invoices, renamed elsewhere", tasksElsewhere: 2 }));
      host.put(makeAuthSpec({ slug: "search", title: "Search" }));
      await changeTo(host.bridge, 2);
      expect(host.calls).toEqual([{ call: "nativeSpecList" }, { call: "nativeSpecGet", slug: "billing-v2" }]);
      expect(title(page)).toBe("Invoices, renamed elsewhere");
      expect([...page.querySelectorAll(".ns-card")].map((card) => card.getAttribute("data-spec-slug"))).toEqual(["auth-flow", "billing-v2", "search"]);
      expect(page.querySelector(".ns-detail")).toBe(pane);
      expect(pane.scrollTop).toBe(120);
    });

    it("keeps what is shown, and every button, until the answers come", async () => {
      const host = makeNativeHost({ initialSpecs: [makeBillingSpec()] });
      const page = await mount(at(host.bridge, 1));
      const before = page.innerHTML;
      const request = host.bridge.request;
      let answer = () => {};
      const held = new Promise<void>((resolve) => { answer = resolve; });
      host.bridge.request = async (req) => { await held; return request(req); };
      host.put(makeBillingSpec({ title: "Renamed elsewhere" }));
      await changeTo(host.bridge, 2);
      expect(page.innerHTML).toBe(before);
      await act(async () => answer());
      await flush();
      expect(title(page)).toBe("Renamed elsewhere");
    });

    it("still says how an action under way came out, and keeps its refusal", async () => {
      const host = makeNativeHost({ initialSpecs: [makeAuthSpec()] });
      const request = host.bridge.request;
      let refuse = () => {};
      host.bridge.request = (req) => req.op === "board" && req.call.call === "nativeSpecSetStatus"
        ? new Promise((resolve) => { refuse = () => resolve({ kind: "error", code: "refused", message: "Not while a round is open." }); })
        : request(req);
      const page = await mount(at(host.bridge, 1));
      await act(async () => button(page, ".ns-pause-btn").click());
      await changeTo(host.bridge, 2);
      await act(async () => refuse());
      expect(page.querySelector("[role=alert]")?.textContent).toContain("Not while a round is open.");
      await changeTo(host.bridge, 3);
      expect(page.querySelector("[role=alert]")?.textContent).toContain("Not while a round is open.");
    });

    it("reads once more when the board changed while the list was first loading", async () => {
      const host = makeNativeHost({ initialSpecs: [makeAuthSpec()] });
      const request = host.bridge.request;
      let first = () => {};
      let lists = 0;
      host.bridge.request = async (req) => {
        const answer = await request(req);
        if (req.op === "board" && req.call.call === "nativeSpecList" && (lists += 1) === 1) await new Promise<void>((resolve) => { first = resolve; });
        return answer;
      };
      const page = await mount(at(host.bridge, 1));
      host.put(makeAuthSpec({ title: "Renamed elsewhere" }));
      await changeTo(host.bridge, 2);
      expect(lists).toBe(1);
      await act(async () => first());
      await flush();
      expect(lists).toBe(2);
      expect(page.querySelector(".ns-card")?.textContent).toContain("Renamed elsewhere");
    });
  });
});
