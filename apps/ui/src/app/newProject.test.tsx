// @vitest-environment jsdom
// The New project form, drawn for real and pressed: a worker's tier is the person's to choose,
// and the form is not sent until it is chosen; chosen, it is sent with the member.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { HostResponse } from "../bindings/HostResponse";
import type { Bridge } from "../host/bridge";
import type { BoardView } from "../bindings/BoardView";
import type { MemberView } from "../bindings/MemberView";
import { NewProjectDialog, ProjectSettingsDialog } from "./ProjectDialogs";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
// jsdom draws a dialog but does not open one as a modal.
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

const calls: BoardCall[] = [];
let reads = 0;
const bridge: Bridge = {
  onEvent: () => () => undefined,
  request: async (request): Promise<HostResponse> => {
    if (request.op !== "board") {
      return { kind: "ok" };
    }
    calls.push(request.call);
    if (request.call.call === "harnesses") {
      return {
        kind: "board",
        reply: {
          reply: "harnesses",
          harnesses: [
            { id: "pi", displayName: "Pi", installed: true, canGenerateImages: false, supportsMcp: true },
            { id: "agy", displayName: "agy", installed: true, canGenerateImages: false, supportsMcp: false },
            { id: "devin", displayName: "Devin", installed: false, canGenerateImages: false, supportsMcp: false },
          ],
        },
      };
    }
    if (request.call.call === "models") {
      reads += 1;
      if (request.call.harness === "agy") {
        return { kind: "board", reply: { reply: "models", harness: "agy", listing: { models: [], readAt: null, freshness: { state: "stale", why: "agy models: Please sign in to view available models." }, how: "" }, read: null } };
      }
      return {
        kind: "board",
        reply: {
          reply: "models",
          harness: "pi",
          listing: {
            models: [
              { id: "gpt-5.6-luna", provider: "openai", label: "GPT-5.6 Luna", efforts: ["off", "low", "high"], defaultEffort: "low", markedDefault: true },
              { id: "spark-contributor", provider: "meta", label: "Spark", efforts: [], contributor: true },
              { id: "fable", provider: "anthropic", label: "Fable", efforts: ["low", "high"] },
            ],
            readAt: 1,
            freshness: { state: "fresh" },
            how: "pi --mode rpc",
          },
          read: `r.${reads}`,
        },
      };
    }
    return { kind: "error", code: "refused", message: "not here" };
  },
};

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  calls.length = 0;
  reads = 0;
  document.body.replaceChildren();
});

const field = (page: HTMLElement, label: string) => {
  const found = page.querySelector<HTMLInputElement | HTMLSelectElement>(`[aria-label='${label}'], [name='${label}']`);
  if (!found) throw new Error(`no ${label}`);
  return found;
};
const set = (el: HTMLInputElement | HTMLSelectElement, value: string) => {
  const proto = el instanceof HTMLSelectElement ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
  act(() => {
    Object.getOwnPropertyDescriptor(proto, "value")?.set?.call(el, value);
    el.dispatchEvent(new Event(el instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
  });
};
const press = (page: HTMLElement, words: string) => {
  const button = [...page.querySelectorAll("button")].find((one) => one.textContent === words);
  if (!button) throw new Error(`no button ${words}`);
  act(() => button.click());
};

describe("the New project form and hiring from a slot", () => {
  it("locks role and tier when hiring from an empty slot and submits them with the project", async () => {
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    await act(async () => root?.render(<NewProjectDialog bridge={bridge} onStarted={() => undefined} onClose={() => undefined} />));
    expect(page.querySelector("dialog.dialog-wide")).not.toBeNull();
    set(field(page, "directory"), "/work/p");
    set(field(page, "Harness for the Chief"), "pi");
    const hireTester = page.querySelector<HTMLButtonElement>("button[aria-label='Hire complex tester']");
    expect(hireTester).not.toBeNull();
    act(() => hireTester!.click());
    // Role and tier are locked by the clicked slot: no dropdowns, badge shown.
    expect(page.querySelector("select[aria-label='Role of worker 1']")).toBeNull();
    expect(page.querySelector("select[aria-label='Tier of worker 1']")).toBeNull();
    expect(page.querySelector(".slot-open-row .slot-badge")?.textContent).toBe("Slot: complex tester");
    set(field(page, "Harness for worker 1"), "pi");
    // Not autosaved: card does not appear and Start project waits until Save or Cancel.
    expect(page.querySelector("td[aria-label='the complex tester slot'] .slot-card")).toBeNull();
    expect([...page.querySelectorAll("button")].find((one) => one.textContent === "Start project")?.disabled).toBe(true);
    press(page, "Save");
    expect(page.querySelector(".slot-open-row")).toBeNull();
    expect(page.querySelector("td[aria-label='the complex tester slot'] .slot-card")).not.toBeNull();
    press(page, "Start project");
    await act(async () => undefined);
    const started = calls.find((call) => call.call === "projectStart");
    expect(started && started.call === "projectStart" ? started.members.map((one) => [one.name, one.role, one.tier]) : null).toEqual([
      ["chief", "chief", null],
      ["t1", "tester", "complex"],
    ]);
  });

  it("discards unsaved hire and backup drafts on Cancel and requires harness before saving", async () => {
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    await act(async () => root?.render(<NewProjectDialog bridge={bridge} onStarted={() => undefined} onClose={() => undefined} />));
    set(field(page, "directory"), "/work/p");
    set(field(page, "Harness for the Chief"), "pi");
    act(() => page.querySelector<HTMLButtonElement>("button[aria-label='Hire light worker']")!.click());
    // Saving without choosing a harness refuses inline instead of autosaving an incomplete worker.
    press(page, "Save");
    expect(page.querySelector(".slot-open-row [role='alert']")?.textContent).toContain("Choose a harness");
    expect(page.querySelector("td[aria-label='the light worker slot'] .slot-card")).toBeNull();
    // Cancelling discards the draft cleanly.
    const rowCancel = [...page.querySelectorAll<HTMLButtonElement>(".slot-open-row button")].find((b) => b.textContent === "Cancel")!;
    act(() => rowCancel.click());
    expect(page.querySelector(".slot-open-row")).toBeNull();
    expect(page.querySelector("td[aria-label='the light worker slot'] .slot-card")).toBeNull();

    // Save a worker, open Add backup, then Cancel -> backup is not attached.
    act(() => page.querySelector<HTMLButtonElement>("button[aria-label='Hire light worker']")!.click());
    set(field(page, "Harness for worker 1"), "pi");
    press(page, "Save");
    act(() => page.querySelector<HTMLButtonElement>("button[aria-label='Add a backup for w1']")!.click());
    set(field(page, "Harness for the backup of w1"), "pi");
    expect(page.querySelector("td[aria-label='the light worker slot']")?.textContent).not.toContain("backup @w1-backup");
    const backupCancel = [...page.querySelectorAll<HTMLButtonElement>(".slot-open-row button")].find((b) => b.textContent === "Cancel")!;
    act(() => backupCancel.click());
    expect(page.querySelector("td[aria-label='the light worker slot']")?.textContent).not.toContain("backup @w1-backup");

    // Edit w1, rename in draft, Cancel -> saved name stays w1; Edit again and Save -> updates.
    act(() => page.querySelector<HTMLButtonElement>("button[aria-label='Edit w1']")!.click());
    set(field(page, "Name of worker 1"), "temp-name");
    expect(page.querySelector("td[aria-label='the light worker slot'] .member-name")?.textContent).toBe("@w1");
    const editCancel = [...page.querySelectorAll<HTMLButtonElement>(".slot-open-row button")].find((b) => b.textContent === "Cancel")!;
    act(() => editCancel.click());
    expect(page.querySelector("td[aria-label='the light worker slot'] .member-name")?.textContent).toBe("@w1");
    act(() => page.querySelector<HTMLButtonElement>("button[aria-label='Edit w1']")!.click());
    set(field(page, "Name of worker 1"), "saved-name");
    press(page, "Save");
    expect(page.querySelector("td[aria-label='the light worker slot'] .member-name")?.textContent).toBe("@saved-name");
  });
});

const options = (page: HTMLElement, label: string) => [...field(page, label).querySelectorAll("option")].map((one) => one.textContent);
const said = (page: HTMLElement) => [...page.querySelectorAll("[role=status]")].map((one) => one.textContent);

describe("the New project form and each harness's models", () => {
  it("reads every installed harness as it opens, and sends a model picked from the list with its effort and its read", async () => {
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    await act(async () => root?.render(<NewProjectDialog bridge={bridge} onStarted={() => undefined} onClose={() => undefined} />));
    // Each installed harness, read side by side; one not found is not read.
    expect(calls.filter((call) => call.call === "models").map((call) => call.call === "models" && [call.harness, call.refresh])).toEqual([
      ["pi", false],
      ["agy", false],
    ]);
    set(field(page, "directory"), "/work/p");
    // No field for the harness's own arguments.
    expect(page.querySelector("textarea")).toBeNull();
    set(field(page, "Harness for the Chief"), "pi");
    // The harness's own default, at its own default effort; contributor models said so.
    expect((field(page, "Model for the Chief") as HTMLSelectElement).value).toBe("openai/gpt-5.6-luna");
    expect(options(page, "Model for the Chief")).toEqual([
      "gpt-5.6-luna (GPT-5.6 Luna) [openai] · default",
      "spark-contributor (Spark) [meta] · contributor",
      "fable (Fable) [anthropic]",
    ]);
    expect((field(page, "Effort for the Chief") as HTMLSelectElement).value).toBe("low");
    expect(options(page, "Effort for the Chief")).toEqual(["the harness's own", "off", "low · its default", "high"]);
    // Another model: its own default effort, none here.
    set(field(page, "Model for the Chief"), "anthropic/fable");
    expect((field(page, "Effort for the Chief") as HTMLSelectElement).value).toBe("");
    set(field(page, "Effort for the Chief"), "high");
    // A contributor model is warned of.
    set(field(page, "Model for the Chief"), "meta/spark-contributor");
    expect(page.textContent).toContain("Contributor model: Meta may train on what it sees");
    expect((field(page, "Effort for the Chief") as HTMLSelectElement).disabled).toBe(true);
    set(field(page, "Model for the Chief"), "anthropic/fable");
    set(field(page, "Effort for the Chief"), "high");
    press(page, "Start project");
    await act(async () => undefined);
    const started = calls.find((call) => call.call === "projectStart");
    expect(started && started.call === "projectStart" ? started.members[0] : null).toMatchObject({ harness: "pi", model: "anthropic/fable", effort: "high", read: "r.1", args: [] });
  });

  it("says why a harness's models could not be read, and reads one again on Refresh", async () => {
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    await act(async () => root?.render(<NewProjectDialog bridge={bridge} onStarted={() => undefined} onClose={() => undefined} />));
    set(field(page, "Harness for the Chief"), "agy");
    expect(said(page)).toContain("agy's models could not be read: agy models: Please sign in to view available models.");
    // No model can be picked, so the form is not sent.
    expect((field(page, "Model for the Chief") as HTMLSelectElement).validity.valueMissing).toBe(true);
    set(field(page, "Harness for the Chief"), "pi");
    await act(async () => press(page, "Refresh"));
    await act(async () => undefined);
    expect(calls.filter((call) => call.call === "models").map((call) => call.call === "models" && [call.harness, call.refresh])).toEqual([
      ["pi", false],
      ["agy", false],
      ["pi", true],
    ]);
  });
});

describe("Project settings and a member's model", () => {
  const member = (over: Partial<MemberView>): MemberView => ({ name: "w1", role: "worker", harness: "pi", model: null, effort: null, modelName: null, args: [], paneId: null, running: false, status: null, unread: 0, held: null, stopped: false, startedOn: null, restartsAtRest: false, switchingTo: null, note: null, ownHands: false, backupOf: null, terminals: [], tier: "standard", ...over });
  const board = (members: MemberView[]): BoardView => ({ project: { slug: "p", name: "P", dir: "/work/p", description: null, paused: false }, members, tasks: [], unreadForYou: 0, change: 0 });

  it("keeps a member on the harness's own model as it is, and sends it so", async () => {
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    await act(async () => root?.render(<ProjectSettingsDialog bridge={bridge} board={board([member({})])} onChanged={() => undefined} onClose={() => undefined} />));
    await act(async () => press(page, "Edit"));
    await act(async () => undefined);
    const model = field(page, "Model for w1") as HTMLSelectElement;
    // Not given the list's default behind the person's back: its own stays, and may be saved.
    expect(model.value).toBe("");
    expect(model.options[0]?.textContent).toBe("the harness's own (none named)");
    expect(model.validity.valueMissing).toBe(false);
    set(field(page, "Tier of w1"), "complex");
    await act(async () => press(page, "Save"));
    const changed = calls.find((call) => call.call === "memberChange");
    expect(changed).toMatchObject({ call: "memberChange", name: "w1", harness: "pi", model: null, effort: null });
  });

  it("shows a member's own model chosen in the list, at its effort", async () => {
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    await act(async () => root?.render(<ProjectSettingsDialog bridge={bridge} board={board([member({ model: "anthropic/fable", modelName: "anthropic/fable", effort: "high" })])} onChanged={() => undefined} onClose={() => undefined} />));
    await act(async () => press(page, "Edit"));
    await act(async () => undefined);
    expect((field(page, "Model for w1") as HTMLSelectElement).value).toBe("anthropic/fable");
    expect((field(page, "Effort for w1") as HTMLSelectElement).value).toBe("high");
  });
});

