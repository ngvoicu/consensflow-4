// @vitest-environment jsdom
// A member's model, picked in the form against its harness's list as the host reads it: a new
// member waits for a usable list, a Refresh checks every pick on that harness against the new
// list, and a member's own model as it is on the board is sent as it is.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { HarnessView } from "../bindings/HarnessView";
import type { HostResponse } from "../bindings/HostResponse";
import type { MemberView } from "../bindings/MemberView";
import type { ModelChoice } from "../bindings/ModelChoice";
import type { Bridge } from "../host/bridge";
import { NewProjectDialog, ProjectSettingsDialog, SwitchDialog } from "./ProjectDialogs";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

const luna: ModelChoice = { id: "gpt-5.6-luna", provider: "openai", label: "GPT-5.6 Luna", efforts: ["off", "low", "high"], defaultEffort: "low", markedDefault: true };
const fable: ModelChoice = { id: "fable", provider: "anthropic", label: "Fable", efforts: ["low", "high"] };
const nova: ModelChoice = { id: "nova", provider: "openai", label: "Nova", efforts: [] };

/** A read of Pi's models: what it lists, or why it could not be read. */
type Listed = ModelChoice[] | { failed: string };

const PI: HarnessView = { id: "pi", displayName: "Pi", installed: true, canGenerateImages: false, supportsMcp: true };

/**
 * A host whose Pi lists `lists[n]` on its n-th read (the last again after them), each read
 * answered when the test lets it go, or at once; its harnesses likewise, when `harnessesHeld`.
 */
function host(
  lists: Listed[],
  { held = false, harnesses = [PI], harnessesHeld = false }: { held?: boolean; harnesses?: HarnessView[]; harnessesHeld?: boolean } = {},
) {
  const calls: BoardCall[] = [];
  const waiting: Array<() => void> = [];
  const harnessesWaiting: Array<() => void> = [];
  let reads = 0;
  const bridge: Bridge = {
    onEvent: () => () => undefined,
    request: async (request): Promise<HostResponse> => {
      if (request.op !== "board") {
        return { kind: "ok" };
      }
      calls.push(request.call);
      if (request.call.call === "harnesses") {
        if (harnessesHeld) {
          await new Promise<void>((go) => harnessesWaiting.push(go));
        }
        return { kind: "board", reply: { reply: "harnesses", harnesses } };
      }
      if (request.call.call === "models") {
        reads += 1;
        const n = reads;
        const listed = lists[Math.min(n, lists.length) - 1] ?? [];
        if (held) {
          await new Promise<void>((go) => waiting.push(go));
        }
        const listing =
          "failed" in listed
            ? { models: [], readAt: null, freshness: { state: "stale" as const, why: listed.failed }, how: "" }
            : { models: listed, readAt: n, freshness: { state: "fresh" as const }, how: "pi --mode rpc" };
        return { kind: "board", reply: { reply: "models", harness: request.call.harness, listing, read: "failed" in listed ? null : `r.${n}` } };
      }
      if (request.call.call === "projectStart") {
        return { kind: "error", code: "refused", message: "seen" };
      }
      if (request.call.call === "memberAdd" || request.call.call === "memberChange") {
        return { kind: "error", code: "refused", message: "seen" };
      }
      return { kind: "error", code: "refused", message: "not here" };
    },
  };
  return {
    bridge,
    calls,
    /** Lets every read asked for so far be answered. */
    answer: async () => {
      await act(async () => {
        for (const go of waiting.splice(0)) {
          go();
        }
      });
    },
    /** Lets every ask for the host's harnesses so far be answered. */
    answerHarnesses: async () => {
      await act(async () => {
        for (const go of harnessesWaiting.splice(0)) {
          go();
        }
      });
    },
  };
}

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
});

const page = async (draw: () => React.ReactNode) => {
  const at = document.createElement("div");
  document.body.append(at);
  root = createRoot(at);
  await act(async () => root?.render(draw()));
  return at;
};
const field = (at: HTMLElement, label: string) => {
  const found = at.querySelector<HTMLInputElement | HTMLSelectElement>(`[aria-label='${label}'], [name='${label}']`);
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
const button = (at: HTMLElement, words: string) => {
  const found = [...at.querySelectorAll("button")].find((one) => one.textContent === words || one.getAttribute("aria-label") === words);
  if (!found) throw new Error(`no button ${words}`);
  return found;
};
/** Sends the form as Enter in a field would, whether its button is enabled or not. */
const send = async (at: HTMLElement) => {
  await act(async () => at.querySelector("form")?.requestSubmit());
};
const said = (at: HTMLElement) => [...at.querySelectorAll("[role=status]")].map((one) => one.textContent);
const sent = (calls: BoardCall[], call: BoardCall["call"]) => calls.filter((one) => one.call === call);
const value = (at: HTMLElement, label: string) => (field(at, label) as HTMLSelectElement).value;

const neon: ModelChoice = { provider: "provimux", id: "google/neon-2", label: "Astra", efforts: ["low", "high"], defaultEffort: "high" };
const catalog = [luna, fable, nova, neon, { ...neon, provider: "openrouter" }, { ...neon, id: "google/star" }, { ...neon, id: "google/neon-3", label: "Glow", disabled: true }];

describe("filtering a member's models", () => {
  const press = (filter: HTMLElement, key: string) => {
    const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
    act(() => filter.dispatchEvent(event));
    expect(event.defaultPrevented).toBe(true);
  };

  it("offers a filter above six models, matching every word across provider, id and label without counting the kept pick", async () => {
    const pi = host([catalog.slice(0, 6), catalog]);
    const at = await page(() => <NewProjectDialog bridge={pi.bridge} onStarted={() => undefined} onClose={() => undefined} />);
    set(field(at, "Harness for the Chief"), "pi");
    const model = field(at, "Model for the Chief") as HTMLSelectElement;
    expect(model.options).toHaveLength(6);
    expect(at.querySelector("input[type=search]")).toBeNull();
    await act(async () => button(at, "Refresh the models for the Chief").click());
    const filter = field(at, "Filter models for the Chief");
    const options = () => [...model.options].map((one) => [one.value, one.textContent, one.disabled]);
    const all = options();
    expect(all).toHaveLength(7);

    set(filter, "  NEON   ProviMux  ");
    expect(said(at)).toContain("2 of 7");
    expect([...model.options].map((one) => one.value)).toEqual(["openai/gpt-5.6-luna", "provimux/google/neon-2", "provimux/google/neon-3"]);
    expect(model.options[2]?.disabled).toBe(true);
    set(filter, "aStRa  neon PROVIMUX/google");
    expect(said(at)).toContain("1 of 7");
    expect([...model.options].map((one) => one.value)).toEqual(["openai/gpt-5.6-luna", "provimux/google/neon-2"]);
    set(filter, "  ");
    expect(options()).toEqual(all);
    set(filter, "");
    expect(options()).toEqual(all);
  });

  it("keeps the pick and effort with no matches, clears on Escape and takes Enter to the menu for multiple matches", async () => {
    const pi = host([catalog]);
    let closed = false;
    const bubbled: string[] = [];
    const at = await page(() => (
      <div onKeyDown={(event) => bubbled.push(event.key)}>
        <NewProjectDialog bridge={pi.bridge} onStarted={() => undefined} onClose={() => (closed = true)} />
      </div>
    ));
    set(field(at, "directory"), "/work/p");
    set(field(at, "Harness for the Chief"), "pi");
    set(field(at, "Effort for the Chief"), "high");
    const model = field(at, "Model for the Chief") as HTMLSelectElement;
    const filter = field(at, "Filter models for the Chief");
    filter.focus();
    set(filter, "absent");
    expect(said(at)).toContain("No models match");
    expect(model.options).toHaveLength(1);
    expect(model.value).toBe("openai/gpt-5.6-luna");
    expect(model.required).toBe(true);
    expect(model.validity.valueMissing).toBe(false);
    expect(value(at, "Effort for the Chief")).toBe("high");
    press(filter, "Enter");
    expect(document.activeElement).toBe(filter);
    press(filter, "Escape");
    expect(filter.value).toBe("");
    expect(model.options).toHaveLength(7);
    expect(at.querySelector("dialog")?.open).toBe(true);
    expect(closed).toBe(false);

    set(filter, "astra");
    press(filter, "Enter");
    expect(document.activeElement).toBe(model);
    expect(bubbled).toEqual([]);
    expect(sent(pi.calls, "projectStart")).toEqual([]);
    await send(at);
    expect(sent(pi.calls, "projectStart")).toMatchObject([{ members: [{ model: "openai/gpt-5.6-luna", effort: "high", read: "r.1" }] }]);
  });

  it("uses Enter for the only enabled match without submitting or overriding an effort already picked", async () => {
    const pi = host([catalog]);
    const at = await page(() => <NewProjectDialog bridge={pi.bridge} onStarted={() => undefined} onClose={() => undefined} />);
    set(field(at, "directory"), "/work/p");
    set(field(at, "Harness for the Chief"), "pi");
    const filter = field(at, "Filter models for the Chief");
    filter.focus();
    set(filter, "Glow");
    press(filter, "Enter");
    expect(value(at, "Model for the Chief")).toBe("openai/gpt-5.6-luna");
    set(filter, "provimux neon");
    press(filter, "Enter");
    expect(value(at, "Model for the Chief")).toBe("provimux/google/neon-2");
    expect(value(at, "Effort for the Chief")).toBe("high");
    expect(document.activeElement).toBe(filter);
    set(field(at, "Effort for the Chief"), "low");
    press(filter, "Enter");
    expect(value(at, "Effort for the Chief")).toBe("low");
    expect(sent(pi.calls, "projectStart")).toEqual([]);
    await act(async () => button(at, "Refresh the models for the Chief").click());
    expect(value(at, "Filter models for the Chief")).toBe("");
    await send(at);
    expect(sent(pi.calls, "projectStart")).toMatchObject([{ members: [{ model: "provimux/google/neon-2", effort: "low", read: "r.2" }] }]);
  });

  it("hires in Project settings with the filtered choice's full launch value, default effort and read", async () => {
    const pi = host([catalog]);
    const board: BoardView = { project: { slug: "p", name: "P", dir: "/work/p", description: null, paused: false }, members: [], tasks: [], unreadForYou: 0, change: 0 };
    const at = await page(() => <ProjectSettingsDialog bridge={pi.bridge} board={board} onChanged={() => undefined} onClose={() => undefined} />);
    await act(async () => button(at, "Hire light worker").click());
    set(field(at, "Harness for the new team member"), "pi");
    set(field(at, "Filter models for the new team member"), "google astra");
    set(field(at, "Model for the new team member"), "openrouter/google/neon-2");
    expect(value(at, "Effort for the new team member")).toBe("high");
    await send(at);
    expect(sent(pi.calls, "memberAdd")).toMatchObject([{ harness: "pi", model: "openrouter/google/neon-2", effort: "high", read: "r.1" }]);
  });
});

describe("a new member waits for a usable list of its harness's models", () => {
  it("is not sent while its harness's models are being read, and is sent with the default once they are", async () => {
    const pi = host([[luna, fable]], { held: true });
    const at = await page(() => <NewProjectDialog bridge={pi.bridge} onStarted={() => undefined} onClose={() => undefined} />);
    set(field(at, "directory"), "/work/p");
    set(field(at, "Harness for the Chief"), "pi");
    expect(said(at)).toContain("The Chief: waiting for Pi's models…");
    expect(button(at, "Start project").disabled).toBe(true);
    await send(at);
    expect(sent(pi.calls, "projectStart")).toEqual([]);

    await pi.answer();
    expect(value(at, "Model for the Chief")).toBe("openai/gpt-5.6-luna");
    expect(button(at, "Start project").disabled).toBe(false);
    await send(at);
    expect(sent(pi.calls, "projectStart")).toMatchObject([{ members: [{ name: "chief", model: "openai/gpt-5.6-luna", effort: "low", read: "r.1" }] }]);
  });

  it("is not sent where its harness's models could not be read, nor where none can be run", async () => {
    for (const listed of [{ failed: "pi: no provider is signed in" }, [{ ...luna, disabled: true }]] as Listed[]) {
      const pi = host([listed]);
      const at = await page(() => <NewProjectDialog bridge={pi.bridge} onStarted={() => undefined} onClose={() => undefined} />);
      set(field(at, "directory"), "/work/p");
      set(field(at, "Harness for the Chief"), "pi");
      expect(said(at)).toContain("The Chief: no model of Pi's can be picked: Refresh reads its list again.");
      await send(at);
      expect(sent(pi.calls, "projectStart")).toEqual([]);
      act(() => root?.unmount());
    }
  });

  it("is not added in Project settings while its list is read, and a member's own model is saved meanwhile", async () => {
    const board = (members: MemberView[]): BoardView => ({ project: { slug: "p", name: "P", dir: "/work/p", description: null, paused: false }, members, tasks: [], unreadForYou: 0, change: 0 });
    const w1: MemberView = { name: "w1", role: "worker", harness: "pi", model: null, effort: null, modelName: null, args: [], paneId: null, running: false, status: null, unread: 0, held: null, stopped: false, startedOn: null, restartsAtRest: false, switchingTo: null, atRest: false, note: null, availability: { state: "available" }, terminals: [], tier: "standard" };
    const pi = host([[luna]], { held: true });
    const at = await page(() => <ProjectSettingsDialog bridge={pi.bridge} board={board([w1])} onChanged={() => undefined} onClose={() => undefined} />);
    await act(async () => button(at, "Hire light worker").click());
    set(field(at, "Harness for the new team member"), "pi");
    expect(said(at)).toContain("Waiting for Pi's models…");
    await send(at);
    expect(sent(pi.calls, "memberAdd")).toEqual([]);
    await act(async () => button(at, "Cancel").click());

    // Its own model, as it is on the board, waits on no list: its slot's Edit.
    await act(async () => button(at, "Edit w1").click());
    await send(at);
    expect(sent(pi.calls, "memberChange")).toMatchObject([{ name: "w1", model: null, effort: null }]);
  });

  it("saves effort-only edit on an imported member (modelName null) even after re-clicking Edit", async () => {
    const board: BoardView = {
      project: { slug: "p", name: "P", dir: "/work/p", description: null, paused: false },
      members: [
        {
          name: "gpt-6-2-sol-xhigh",
          role: "tester",
          harness: "pi",
          model: "openai/gpt-5.6-luna",
          effort: "low",
          modelName: null,
          args: [],
          paneId: null,
          running: false,
          status: null,
          unread: 0,
          held: null,
          stopped: false,
          startedOn: null,
          restartsAtRest: false,
          switchingTo: null,
          atRest: false,
          note: null,
          availability: { state: "available" },
          terminals: [],
          tier: "complex",
        },
      ],
      tasks: [],
      unreadForYou: 0,
      change: 0,
    };
    const pi = host([[luna, fable]]);
    const at = await page(() => <ProjectSettingsDialog bridge={pi.bridge} board={board} onChanged={() => undefined} onClose={() => undefined} />);
    await act(async () => button(at, "Edit gpt-6-2-sol-xhigh").click());
    // Re-click Edit while the same member's form is already mounted (resets draft.read to null).
    await act(async () => button(at, "Edit gpt-6-2-sol-xhigh").click());
    set(field(at, "Effort for gpt-6-2-sol-xhigh"), "high");
    expect(button(at, "Save").disabled).toBe(false);
    await send(at);
    expect(sent(pi.calls, "memberChange")).toMatchObject([
      { name: "gpt-6-2-sol-xhigh", harness: "pi", model: "openai/gpt-5.6-luna", effort: "high", read: "r.1" },
    ]);
  });
});

describe("a Refresh checks every pick on that harness against the new list", () => {
  it("keeps a model still listed from the new read, takes its default where its effort is gone, and says a model that is gone", async () => {
    // The second read: luna no longer takes "high", fable is gone, nova is new.
    const pi = host([
      [luna, fable],
      [{ ...luna, efforts: ["off", "low"] }, nova],
    ]);
    const at = await page(() => <NewProjectDialog bridge={pi.bridge} onStarted={() => undefined} onClose={() => undefined} />);
    set(field(at, "directory"), "/work/p");
    set(field(at, "Harness for the Chief"), "pi");
    set(field(at, "Model for the Chief"), "anthropic/fable");
    set(field(at, "Effort for the Chief"), "high");
    await act(async () => button(at, "Hire light worker").click());
    set(field(at, "Harness for worker 1"), "pi");
    set(field(at, "Effort for worker 1"), "high");

    // One Refresh, on the Chief's: the worker on the same harness is checked too.
    await act(async () => button(at, "Refresh the models for the Chief").click());
    await act(async () => undefined);
    // The worker's model is still listed: picked from the new read, at its default effort, said.
    expect(value(at, "Model for worker 1")).toBe("openai/gpt-5.6-luna");
    expect(value(at, "Effort for worker 1")).toBe("low");
    expect(said(at)).toContain("openai/gpt-5.6-luna does not take the effort high now: low is picked.");
    // The Chief's is gone: left as it is, said, and not sent until another is picked.
    expect(value(at, "Model for the Chief")).toBe("anthropic/fable");
    expect([...(field(at, "Model for the Chief") as HTMLSelectElement).options].map((one) => one.textContent)).toContain("anthropic/fable (not in the list now)");
    expect(said(at)).toContain("The Chief: anthropic/fable is not in Pi's list now: pick another.");
    await send(at);
    expect(sent(pi.calls, "projectStart")).toEqual([]);

    set(field(at, "Model for the Chief"), "openai/nova");
    await send(at);
    expect(sent(pi.calls, "projectStart")).toMatchObject([
      {
        members: [
          { name: "chief", model: "openai/nova", effort: null, read: "r.2" },
          { name: "w1", model: "openai/gpt-5.6-luna", effort: "low", read: "r.2" },
        ],
      },
    ]);
  });

  it("keeps a model and effort still listed as they are, from the new read", async () => {
    const pi = host([[luna, fable], [fable, luna]]);
    const at = await page(() => <NewProjectDialog bridge={pi.bridge} onStarted={() => undefined} onClose={() => undefined} />);
    set(field(at, "directory"), "/work/p");
    set(field(at, "Harness for the Chief"), "pi");
    set(field(at, "Model for the Chief"), "anthropic/fable");
    set(field(at, "Effort for the Chief"), "high");
    await act(async () => button(at, "Refresh the models for the Chief").click());
    await act(async () => undefined);
    await send(at);
    expect(sent(pi.calls, "projectStart")).toMatchObject([{ members: [{ name: "chief", model: "anthropic/fable", effort: "high", read: "r.2" }] }]);
  });
});

describe("Switch: the Chief or a lead, to another harness or model", () => {
  const lead: MemberView = { name: "lead1", role: "lead", harness: "pi", model: "openai/gpt-5.6-luna", effort: "low", modelName: "openai/gpt-5.6-luna", args: [], paneId: null, running: true, status: null, unread: 0, held: null, stopped: false, startedOn: null, restartsAtRest: false, switchingTo: null, atRest: false, note: null, availability: { state: "available" }, terminals: [], tier: null };

  const submit = (at: HTMLElement) => at.querySelector<HTMLButtonElement>("button[type=submit]");
  const switches = (calls: BoardCall[]) => sent(calls, "memberSwitch");

  it("keeps the harness's own model valid while filtering, and clears the filter when changing harness", async () => {
    const codex: HarnessView = { ...PI, id: "codex", displayName: "Codex" };
    const pi = host([catalog, catalog], { harnesses: [PI, codex] });
    const bare = { ...lead, model: null, modelName: null, effort: null };
    const at = await page(() => <SwitchDialog bridge={pi.bridge} project="p" member={bare} onSaid={() => undefined} onClose={() => undefined} />);
    const model = field(at, "Model for the switch of lead1") as HTMLSelectElement;
    set(field(at, "Filter models for the switch of lead1"), "fable");
    expect(model.options).toHaveLength(2);
    expect(model.value).toBe("");
    expect(model.required).toBe(false);
    expect(model.validity.valueMissing).toBe(false);
    expect(submit(at)?.textContent).toBe("New session");
    set(field(at, "Harness for the switch of lead1"), "codex");
    expect(value(at, "Filter models for the switch of lead1")).toBe("");
    expect(model.options).toHaveLength(7);
    expect(model.value).toBe("openai/gpt-5.6-luna");
    await send(at);
    expect(switches(pi.calls)).toMatchObject([{ harness: "codex", model: "openai/gpt-5.6-luna", effort: "low", read: "r.2" }]);
  });

  it("opens on what it runs on now: a new session at once, waiting on no read, and a switch once another is picked", async () => {
    const pi = host([[luna, fable]], { held: true });
    const at = await page(() => <SwitchDialog bridge={pi.bridge} project="p" member={lead} onSaid={() => undefined} onClose={() => undefined} />);
    // Its models are still being read: what it runs on now is there, and is sent as it is.
    expect(value(at, "Harness for the switch of lead1")).toBe("pi");
    expect(value(at, "Model for the switch of lead1")).toBe("openai/gpt-5.6-luna");
    expect((field(at, "Effort for the switch of lead1") as HTMLSelectElement).selectedOptions[0]?.textContent).toBe("low");
    expect(at.querySelector(".model-wait")).toBeNull();
    expect(submit(at)?.textContent).toBe("New session");
    expect(submit(at)?.disabled).toBe(false);
    // Its arguments are not this form's: no Clear for them.
    expect(at.querySelector(".member-args")).toBeNull();
    await send(at);
    expect(switches(pi.calls)).toEqual([{ call: "memberSwitch", name: "lead1", harness: "pi", model: "openai/gpt-5.6-luna", effort: "low", read: null, now: false, skip_history: false }]);
    // The list comes: still what it runs on now, at its effort.
    await pi.answer();
    expect(value(at, "Effort for the switch of lead1")).toBe("low");
    expect(submit(at)?.textContent).toBe("New session");
    // Another model: a switch, picked from the read, the history handed over unless asked not.
    set(field(at, "Model for the switch of lead1"), "anthropic/fable");
    expect(submit(at)?.textContent).toBe("Switch");
    await send(at);
    expect(switches(pi.calls).at(-1)).toMatchObject({ name: "lead1", harness: "pi", model: "anthropic/fable", read: "r.1", now: false, skip_history: false });
    act(() => [...at.querySelectorAll<HTMLInputElement>("input[name=switch-when]")][1]?.click());
    await send(at);
    expect(switches(pi.calls).at(-1)).toMatchObject({ model: "anthropic/fable", now: true, skip_history: false });
    // Back on what it runs on now: a new session again.
    set(field(at, "Model for the switch of lead1"), "openai/gpt-5.6-luna");
    expect(submit(at)?.textContent).toBe("New session");
    // Another effort of the same model is a switch.
    set(field(at, "Effort for the switch of lead1"), "high");
    expect(submit(at)?.textContent).toBe("Switch");
  });

  it("starts a new session for one on its harness's own model, whether its list is being read, cannot be read, or is read", async () => {
    const bare: MemberView = { ...lead, model: null, modelName: null, effort: null };
    const asItIs = { call: "memberSwitch", name: "lead1", harness: "pi", model: null, effort: null, read: null, now: false, skip_history: false };
    for (const pi of [host([[luna, fable]], { held: true }), host([{ failed: "pi is not signed in" }]), host([[luna, fable]])]) {
      const at = await page(() => <SwitchDialog bridge={pi.bridge} project="p" member={bare} onSaid={() => undefined} onClose={() => undefined} />);
      // No model is named, and none is picked for it: the harness's own is kept.
      expect(value(at, "Model for the switch of lead1")).toBe("");
      expect(at.querySelector(".model-wait")).toBeNull();
      expect(submit(at)?.textContent).toBe("New session");
      expect(submit(at)?.disabled).toBe(false);
      await send(at);
      expect(switches(pi.calls)).toEqual([asItIs]);
      await pi.answer();
      act(() => root?.unmount());
      root = null;
    }
    // With its list read, a model picked from it is a switch.
    const pi = host([[luna, fable]]);
    const at = await page(() => <SwitchDialog bridge={pi.bridge} project="p" member={bare} onSaid={() => undefined} onClose={() => undefined} />);
    set(field(at, "Model for the switch of lead1"), "anthropic/fable");
    expect(submit(at)?.textContent).toBe("Switch");
    await send(at);
    expect(switches(pi.calls)).toMatchObject([{ model: "anthropic/fable", effort: null, read: "r.1", skip_history: false }]);
  });

  it("is a switch onto another harness, given that harness's default model", async () => {
    const other: HarnessView = { id: "codex", displayName: "Codex", installed: true, canGenerateImages: false, supportsMcp: true };
    const pi = host([[luna, fable]], { harnesses: [PI, other] });
    const at = await page(() => <SwitchDialog bridge={pi.bridge} project="p" member={lead} onSaid={() => undefined} onClose={() => undefined} />);
    expect(submit(at)?.textContent).toBe("New session");
    set(field(at, "Harness for the switch of lead1"), "codex");
    await act(async () => undefined);
    expect(value(at, "Model for the switch of lead1")).toBe("openai/gpt-5.6-luna");
    expect(submit(at)?.textContent).toBe("Switch");
    expect(submit(at)?.disabled).toBe(false);
    await send(at);
    expect(switches(pi.calls)).toMatchObject([{ harness: "codex", model: "openai/gpt-5.6-luna", effort: "low", skip_history: false }]);
    expect((switches(pi.calls)[0] as { read: string | null }).read).not.toBeNull();
  });

  it("defaults to Continue with context, switches to Start fresh, and drops misleading promises (SW-04)", async () => {
    const pi = host([[luna, fable]]);
    const at = await page(() => <SwitchDialog bridge={pi.bridge} project="p" member={lead} onSaid={() => undefined} onClose={() => undefined} />);
    const withContext = field(at, "Continue with context") as HTMLInputElement;
    const startFresh = field(at, "Start fresh") as HTMLInputElement;
    expect(withContext.checked).toBe(true);
    expect(startFresh.checked).toBe(false);
    expect(at.textContent).not.toMatch(/Read earlier history|0 tokens|waits for your message/i);

    act(() => startFresh.click());
    expect(withContext.checked).toBe(false);
    expect(startFresh.checked).toBe(true);
    // A new session on what it runs now, starting fresh.
    expect(submit(at)?.textContent).toBe("New session");
    await send(at);
    expect(switches(pi.calls).at(-1)).toMatchObject({ model: "openai/gpt-5.6-luna", effort: "low", now: false, skip_history: true });
    // A switch to another model, starting fresh.
    set(field(at, "Model for the switch of lead1"), "anthropic/fable");
    await send(at);
    expect(switches(pi.calls).at(-1)).toMatchObject({ model: "anthropic/fable", skip_history: true });
    act(() => withContext.click());
    await send(at);
    expect(switches(pi.calls).at(-1)).toMatchObject({ model: "anthropic/fable", skip_history: false });
    expect(switches(pi.calls)).toHaveLength(3);
  });

  it("gates mid-turn timing controls on !member.atRest rather than member.running (SW-02)", async () => {
    // Running and busy (`atRest: false`): shows timing choices and consequence copy.
    const busy = host([[luna, fable]]);
    const atBusy = await page(() => <SwitchDialog bridge={busy.bridge} project="p" member={{ ...lead, running: true, atRest: false }} onSaid={() => undefined} onClose={() => undefined} />);
    expect(atBusy.querySelector("fieldset.switch-when")).not.toBeNull();
    expect(atBusy.querySelectorAll("input[name=switch-when]")).toHaveLength(2);
    expect(atBusy.querySelector("fieldset.switch-when")?.textContent).toMatch(/mid-turn.*comes back.*half-done work/i);
    act(() => root?.unmount());
    root = null;

    // Running and idle (`atRest: true`): hides mid-turn timing controls and sends `now: false`.
    const idle = host([[luna, fable]]);
    const atIdle = await page(() => <SwitchDialog bridge={idle.bridge} project="p" member={{ ...lead, running: true, atRest: true }} onSaid={() => undefined} onClose={() => undefined} />);
    expect(atIdle.querySelector("fieldset.switch-when")).toBeNull();
    expect(atIdle.querySelectorAll("input[name=switch-when]")).toHaveLength(0);
    await send(atIdle);
    expect(switches(idle.calls)).toMatchObject([{ name: "lead1", now: false, skip_history: false }]);
    act(() => root?.unmount());
    root = null;

    // Not running and at rest (`atRest: true`): hides timing controls too.
    const off = host([[luna, fable]]);
    const atOff = await page(() => <SwitchDialog bridge={off.bridge} project="p" member={{ ...lead, running: false, atRest: true }} onSaid={() => undefined} onClose={() => undefined} />);
    expect(atOff.querySelector("fieldset.switch-when")).toBeNull();
    expect(atOff.querySelectorAll("input[name=switch-when]")).toHaveLength(0);
    expect(submit(atOff)?.textContent).toBe("New session");
    await send(atOff);
    expect(switches(off.calls)).toMatchObject([{ name: "lead1", now: false, skip_history: false }]);
  });

  it("offers a blocked Lead an authorized configuration change without starting a retry", async () => {
    const codex: HarnessView = { ...PI, id: "codex", displayName: "Codex" };
    const pi = host([catalog, catalog], { harnesses: [PI, codex] });
    const blocked: MemberView = {
      ...lead,
      running: false,
      atRest: true,
      availability: { state: "blocked", kind: "usage", key: { incident: 3, version: 1 }, sinceMs: 1, actions: ["switch"] },
    };
    const at = await page(() => <SwitchDialog bridge={pi.bridge} project="p" member={blocked} onSaid={() => undefined} onClose={() => undefined} />);
    expect(at.textContent).toContain("stays blocked until a retry succeeds");
    expect(submit(at)?.disabled).toBe(true);
    await send(at);
    expect(switches(pi.calls)).toEqual([]);
    set(field(at, "Harness for the switch of lead1"), "codex");
    expect(submit(at)?.disabled).toBe(false);
    await send(at);
    expect(switches(pi.calls)).toMatchObject([{ name: "lead1", harness: "codex", skip_history: false }]);
    expect(pi.calls.filter((call) => ["memberStart", "memberVerifyAccess", "memberRetry"].includes(call.call))).toHaveLength(0);
  });

  it("allows a pending switch only while the host permits it and keeps refusals visible", async () => {
    const calls: BoardCall[] = [];
    let refuse: string | null = "lead1: its terminal did not confirm its stop";
    const replies: Array<{ words: string; tone?: string }> = [];
    let closed = 0;
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req): Promise<HostResponse> => {
        if (req.op !== "board") return { kind: "ok" };
        calls.push(req.call);
        if (req.call.call === "harnesses") return { kind: "board", reply: { reply: "harnesses", harnesses: [PI] } };
        if (req.call.call === "models") {
          // Keep models probe unresolved to prove Switch now does not wait on model reads.
          return new Promise(() => undefined);
        }
        if (req.call.call === "memberSwitchNow") {
          if (refuse) return { kind: "error", code: "refused", message: refuse };
          return {
            kind: "board",
            reply: {
              reply: "memberSwitched",
              member: { ...lead, harness: "pi", model: "anthropic/fable", modelName: "anthropic/fable", effort: null, switchingTo: null },
              start: { kind: "handoverQueued" },
            },
          };
        }
        return { kind: "ok" };
      },
    };
    const waitingLead: MemberView = {
      ...lead,
      switchingTo: "pi (anthropic/fable)",
      pendingSwitch: { to: "pi (anthropic/fable)", skipHistory: false, waitingOn: "working" },
    };
    const at = await page(() => (
      <SwitchDialog
        bridge={bridge}
        project="p"
        member={waitingLead}
        onSaid={(words, tone) => replies.push({ words, ...(tone ? { tone } : {}) })}
        onClose={() => (closed += 1)}
      />
    ));
    const panel = at.querySelector(".switch-pending");
    expect(panel?.textContent).toContain("pi (anthropic/fable)");
    expect(panel?.textContent).toContain("Waiting on: working.");
    expect(panel?.textContent).toMatch(/mid-turn.*comes back.*half-done work/i);

    // Refusal keeps the dialog open with a visible alert.
    await act(async () => button(at, "Switch now").click());
    expect(sent(calls, "memberSwitchNow")).toEqual([{ call: "memberSwitchNow", name: "lead1" }]);
    expect(at.querySelector("[role=alert]")?.textContent).toBe("lead1: its terminal did not confirm its stop");
    expect(closed).toBe(0);
    expect(replies).toEqual([]);

    // Next attempt succeeds with honest handoverQueued outcome.
    refuse = null;
    await act(async () => button(at, "Switch now").click());
    expect(closed).toBe(1);
    expect(replies).toEqual([{ tone: "pending", words: "Switched @lead1 to Pi · anthropic/fable; handover queued, starting terminal." }]);
    act(() => root?.unmount());
    root = null;

    const blocked: MemberView = {
      ...waitingLead,
      availability: { state: "blocked", kind: "credit", key: { incident: 3, version: 1 }, sinceMs: 1 },
    };
    const locked = await page(() => <SwitchDialog bridge={bridge} project="p" member={blocked} onSaid={() => undefined} onClose={() => undefined} />);
    expect(locked.querySelector(".switch-pending")).toBeNull();
    expect(locked.querySelector<HTMLButtonElement>('button[type="submit"]')?.disabled).toBe(true);
  });

  it("reports every SwitchStart outcome honestly from SwitchDialog (SW-04)", async () => {
    const cases = [
      {
        start: { kind: "deferred" as const },
        memberOver: { switchingTo: "pi (anthropic/fable)", pendingSwitch: { to: "pi (anthropic/fable)", skipHistory: false, waitingOn: "you are typing in the terminal" } },
        tone: "pending",
        match: /after the current turn ends — you are typing in the terminal\./,
      },
      {
        start: { kind: "handoverQueued" as const },
        memberOver: {},
        tone: "pending",
        match: /handover queued, starting terminal\./,
      },
      {
        start: { kind: "spawned" as const },
        memberOver: {},
        tone: "ok",
        match: /Started a new session for @lead1 on Pi · openai\/gpt-5\.6-luna · low\./,
      },
      {
        start: { kind: "notStarted" as const, why: "project is paused" },
        memberOver: {},
        tone: "pending",
        match: /terminal not started \(project is paused\)\./,
      },
      {
        start: { kind: "startFailed" as const, why: "pi is not installed" },
        memberOver: {},
        tone: "bad",
        match: /failed to start: pi is not installed/,
      },
    ];
    for (const one of cases) {
      const replies: Array<{ words: string; tone?: string }> = [];
      const bridge: Bridge = {
        onEvent: () => () => undefined,
        request: async (req): Promise<HostResponse> => {
          if (req.op !== "board") return { kind: "ok" };
          if (req.call.call === "harnesses") return { kind: "board", reply: { reply: "harnesses", harnesses: [PI] } };
          if (req.call.call === "models") return { kind: "board", reply: { reply: "models", harness: "pi", listing: { models: [luna, fable], readAt: 1, freshness: { state: "fresh" }, how: "" }, read: "r.1" } };
          if (req.call.call === "memberSwitch") {
            return { kind: "board", reply: { reply: "memberSwitched", member: { ...lead, ...one.memberOver }, start: one.start } };
          }
          return { kind: "ok" };
        },
      };
      const at = await page(() => (
        <SwitchDialog bridge={bridge} project="p" member={{ ...lead, atRest: true }} onSaid={(words, tone) => replies.push({ words, ...(tone ? { tone } : {}) })} onClose={() => undefined} />
      ));
      await send(at);
      expect(replies, one.start.kind).toHaveLength(1);
      expect(replies[0]?.tone, one.start.kind).toBe(one.tone);
      expect(replies[0]?.words, one.start.kind).toMatch(one.match);
      act(() => root?.unmount());
      root = null;
    }
  });

  it("shows waitingOn and starting state in Project settings without false ready text", async () => {
    const pi = host([[luna, fable]]);
    const waiting: MemberView = {
      ...lead,
      running: false,
      off: "starting",
      switchingTo: "pi (anthropic/fable)",
      pendingSwitch: { to: "pi (anthropic/fable)", skipHistory: false, waitingOn: "working" },
    };
    const board: BoardView = { project: { slug: "p", name: "P", dir: "/work/p", description: null, paused: false }, members: [waiting], tasks: [], unreadForYou: 0, change: 0 };
    const at = await page(() => <ProjectSettingsDialog bridge={pi.bridge} board={board} onChanged={() => undefined} onClose={() => undefined} />);
    const cardText = at.querySelector(".slot-card[data-member='lead1']")?.textContent ?? "";
    expect(cardText).toContain("switching to pi (anthropic/fable) after turn (working)");
    expect(cardText).toContain("starting");
    expect(cardText).not.toContain("ready on demand");
  });

  it("defaults to automatic quota recovery and keeps the current value on a refused change", async () => {
    const pi = host([[luna]]);
    const board: BoardView = { project: { slug: "p", name: "P", dir: "/work/p", description: null, paused: false }, members: [lead], tasks: [], unreadForYou: 0, change: 0 };
    const at = await page(() => <ProjectSettingsDialog bridge={pi.bridge} board={board} onChanged={() => undefined} onClose={() => undefined} />);
    const recovery = [...at.querySelectorAll("label")].find((label) => label.textContent?.includes("Automatic quota recovery"))!.querySelector("input")!;
    expect(recovery.checked).toBe(true);
    await act(async () => recovery.click());
    expect(pi.calls).toContainEqual({ call: "projectAutoQuotaRecovery", enabled: false });
    expect(recovery.checked).toBe(true);
    expect(at.textContent).toContain("not here");
  });

  it("is where a lead's harness would be changed in Project settings, which keeps its harness", async () => {
    const pi = host([[luna, fable]]);
    const board: BoardView = { project: { slug: "p", name: "P", dir: "/work/p", description: null, paused: false }, members: [lead], tasks: [], unreadForYou: 0, change: 0 };
    const at = await page(() => <ProjectSettingsDialog bridge={pi.bridge} board={board} onChanged={() => undefined} onClose={() => undefined} />);
    await act(async () => button(at, "Edit lead1").click());
    expect(at.querySelector('select[aria-label="Harness for lead1"]')).toBeNull();
    expect(at.querySelector('strong[aria-label="Harness for lead1"]')?.textContent).toBeTruthy();
    await act(async () => button(at.querySelector<HTMLElement>(".fixed-harness")!, "Switch harness").click());
    expect(at.querySelector("#switch-title")?.textContent).toBe("Switch @lead1");
  });

  it("closes only itself when it is closed (Esc) inside Project settings", async () => {
    const pi = host([[luna, fable]]);
    const board: BoardView = { project: { slug: "p", name: "P", dir: "/work/p", description: null, paused: false }, members: [lead], tasks: [], unreadForYou: 0, change: 0 };
    let closed = 0;
    const at = await page(() => <ProjectSettingsDialog bridge={pi.bridge} board={board} onChanged={() => undefined} onClose={() => (closed += 1)} />);
    await act(async () => button(at, "Edit lead1").click());
    await act(async () => button(at.querySelector<HTMLElement>(".fixed-harness")!, "Switch harness").click());
    const inner = at.querySelector("#switch-title")?.closest("dialog");
    // What the browser does on Esc: the topmost dialog is closed, and says so.
    await act(async () => inner?.dispatchEvent(new Event("close")));
    expect(at.querySelector("#switch-title")).toBeNull();
    expect(closed).toBe(0);
  });
});


describe("the image designer in the New project form", () => {
  it("runs on Codex with nothing to pick, has no tier, and does not wait for a model list", async () => {
    const pi = host([[luna]], { held: true });
    const at = await page(() => <NewProjectDialog bridge={pi.bridge} onStarted={() => undefined} onClose={() => undefined} />);
    set(field(at, "directory"), "/work/p");
    set(field(at, "Harness for the Chief"), "pi");
    await pi.answer();
    await act(async () => button(at, "Hire image designer").click());
    expect(at.querySelector("select[aria-label='Tier of worker 1']")).toBeNull();
    expect(at.querySelector("select[aria-label='Model for worker 1']")).toBeNull();
    expect(at.textContent).toContain("Runs on Codex, which draws with its own image model: no model, effort or tier to pick.");
    await send(at);
    expect(sent(pi.calls, "projectStart")).toMatchObject([{ members: [{ name: "chief" }, { name: "d1", role: "designer", harness: "codex", model: null, effort: null, tier: null }] }]);
  });
});

describe("the image designer's harness", () => {
  const drawing = (id: string, displayName: string, canGenerateImages: boolean): HarnessView => ({ id, displayName, installed: true, canGenerateImages, supportsMcp: true });
  const both = [PI, drawing("claude", "Claude Code", false), drawing("codex", "Codex", true), drawing("agy", "Antigravity", true)];
  const options = (at: HTMLElement, label: string) => [...(field(at, label) as HTMLSelectElement).options].map((one) => [one.value, one.textContent]);
  const card = (at: HTMLElement, name: string) => at.querySelector(`.slot-card[data-member='${name}'] .member-meta`)?.textContent;
  /** A New project form with a Chief on Pi and an image designer hired. */
  const newProject = async (harnesses: HarnessView[]) => {
    const pi = host([[luna]], { held: true, harnesses });
    const at = await page(() => <NewProjectDialog bridge={pi.bridge} onStarted={() => undefined} onClose={() => undefined} />);
    set(field(at, "directory"), "/work/p");
    set(field(at, "Harness for the Chief"), "pi");
    await pi.answer();
    await act(async () => button(at, "Hire image designer").click());
    return { pi, at };
  };

  it("is Codex by default when Codex and Antigravity can both draw, and only those two are offered", async () => {
    const { pi, at } = await newProject(both);
    expect(value(at, "Harness for worker 1")).toBe("codex");
    expect(options(at, "Harness for worker 1")).toEqual([
      ["codex", "Codex"],
      ["agy", "Antigravity"],
    ]);
    expect(at.querySelector("select[aria-label='Model for worker 1']")).toBeNull();
    expect(at.querySelector("select[aria-label='Tier of worker 1']")).toBeNull();
    expect(card(at, "d1")).toBe("Codex");
    await send(at);
    expect(sent(pi.calls, "projectStart")).toMatchObject([{ members: [{ name: "chief" }, { name: "d1", role: "designer", harness: "codex", model: null, effort: null, read: null, tier: null }] }]);
  });

  it("runs on Antigravity when picked: the card says so and the project starts it there", async () => {
    const { pi, at } = await newProject(both);
    const reads = sent(pi.calls, "models").length;
    set(field(at, "Harness for worker 1"), "agy");
    expect(value(at, "Harness for worker 1")).toBe("agy");
    // Nothing to read for it: no models are asked for, and nothing waits on them.
    expect(sent(pi.calls, "models").length).toBe(reads);
    expect(said(at).join(" ")).not.toContain("Antigravity's models");
    expect(card(at, "d1")).toBe("Antigravity");
    expect(at.textContent).toContain("Runs on Antigravity, which draws with its own image model: no model, effort or tier to pick.");
    await send(at);
    expect(sent(pi.calls, "projectStart")).toMatchObject([{ members: [{ name: "chief" }, { name: "d1", role: "designer", harness: "agy", model: null, effort: null, read: null, tier: null }] }]);
  });

  it("is Codex with nothing to choose when only Codex can draw", async () => {
    const { pi, at } = await newProject([PI, drawing("codex", "Codex", true), drawing("agy", "Antigravity", false)]);
    expect(at.querySelector("select[aria-label='Harness for worker 1']")).toBeNull();
    expect(at.textContent).toContain("Runs on Codex, which draws with its own image model");
    await send(at);
    expect(sent(pi.calls, "projectStart")).toMatchObject([{ members: [{ name: "chief" }, { name: "d1", role: "designer", harness: "codex", model: null, effort: null, tier: null }] }]);
  });

  it("is Antigravity when only Antigravity can draw", async () => {
    const { pi, at } = await newProject([PI, drawing("codex", "Codex", false), drawing("agy", "Antigravity", true)]);
    expect(at.querySelector("select[aria-label='Harness for worker 1']")).toBeNull();
    expect(at.textContent).toContain("Runs on Antigravity, which draws with its own image model");
    expect(card(at, "d1")).toBe("Antigravity");
    await send(at);
    expect(sent(pi.calls, "projectStart")).toMatchObject([{ members: [{ name: "chief" }, { name: "d1", role: "designer", harness: "agy", model: null, effort: null, tier: null }] }]);
  });

  const board = (members: MemberView[]): BoardView => ({ project: { slug: "p", name: "P", dir: "/work/p", description: null, paused: false }, members, tasks: [], unreadForYou: 0, change: 0 });
  const d1: MemberView = { name: "d1", role: "designer", harness: "codex", model: null, effort: null, modelName: null, args: ["--image-size", "1024"], paneId: null, running: false, status: null, unread: 0, held: null, stopped: false, startedOn: null, restartsAtRest: false, switchingTo: null, atRest: false, note: null, availability: { state: "available" }, terminals: [], tier: null };

  it("is hired in Project settings on the harness picked", async () => {
    const pi = host([[luna]], { harnesses: both });
    const at = await page(() => <ProjectSettingsDialog bridge={pi.bridge} board={board([])} onChanged={() => undefined} onClose={() => undefined} />);
    await act(async () => button(at, "Hire image designer").click());
    expect(value(at, "Harness for the new team member")).toBe("codex");
    set(field(at, "Harness for the new team member"), "agy");
    await send(at);
    expect(sent(pi.calls, "memberAdd")).toMatchObject([{ name: "d1", role: "designer", harness: "agy", model: null, effort: null, read: null, tier: null }]);
  });

  it("keeps a designer's own harness and arguments when its form opens, and clears the arguments only when the harness changes", async () => {
    const pi = host([[luna]], { harnesses: both });
    const at = await page(() => <ProjectSettingsDialog bridge={pi.bridge} board={board([d1])} onChanged={() => undefined} onClose={() => undefined} />);
    await act(async () => button(at, "Edit d1").click());
    expect(value(at, "Harness for d1")).toBe("codex");
    expect(options(at, "Harness for d1")).toEqual([
      ["codex", "Codex"],
      ["agy", "Antigravity"],
    ]);
    expect(at.querySelector(".member-args code")?.textContent).toBe("--image-size 1024");
    await send(at);
    expect(sent(pi.calls, "memberChange")).toMatchObject([{ name: "d1", harness: "codex", model: null, effort: null, read: null, args: ["--image-size", "1024"] }]);

    set(field(at, "Harness for d1"), "agy");
    expect(at.querySelector(".member-args")).toBeNull();
    await send(at);
    expect(sent(pi.calls, "memberChange").at(-1)).toMatchObject({ name: "d1", harness: "agy", model: null, effort: null, read: null, args: [] });

    set(field(at, "Harness for d1"), "codex");
    await send(at);
    expect(sent(pi.calls, "memberChange").at(-1)).toMatchObject({ name: "d1", harness: "codex", args: [] });
  });

  it("shows a designer on a harness the host no longer says can draw as it is, beside those that can", async () => {
    const pi = host([[luna]], { harnesses: [PI, drawing("codex", "Codex", false), drawing("agy", "Antigravity", true)] });
    const at = await page(() => <ProjectSettingsDialog bridge={pi.bridge} board={board([{ ...d1, args: [] }])} onChanged={() => undefined} onClose={() => undefined} />);
    await act(async () => button(at, "Edit d1").click());
    expect(value(at, "Harness for d1")).toBe("codex");
    expect(options(at, "Harness for d1")).toEqual([
      ["agy", "Antigravity"],
      ["codex", "Codex (cannot generate images here)"],
    ]);
    expect(at.textContent).toContain("Runs on Codex, which cannot generate images here: pick Antigravity to draw. No model, effort or tier to pick.");
    await send(at);
    expect(sent(pi.calls, "memberChange")).toMatchObject([{ name: "d1", harness: "codex", model: null, effort: null }]);
  });

  it("clears a designer's own arguments on asking, and keeps its harness", async () => {
    const pi = host([[luna]], { harnesses: both });
    const at = await page(() => <ProjectSettingsDialog bridge={pi.bridge} board={board([d1])} onChanged={() => undefined} onClose={() => undefined} />);
    await act(async () => button(at, "Edit d1").click());
    expect(at.querySelector(".member-args code")?.textContent).toBe("--image-size 1024");
    await act(async () => button(at, "Clear the arguments of d1").click());
    expect(at.querySelector(".member-args")).toBeNull();
    expect(value(at, "Harness for d1")).toBe("codex");
    await send(at);
    expect(sent(pi.calls, "memberChange")).toEqual([
      expect.objectContaining({ name: "d1", harness: "codex", model: null, effort: null, read: null, args: [] }),
    ]);
  });

  it("keeps a designer's own name when its harness changes, even a name that starts like a harness", async () => {
    const art: MemberView = { ...d1, name: "codex-art", args: [] };
    const pi = host([[luna]], { harnesses: both });
    const at = await page(() => <ProjectSettingsDialog bridge={pi.bridge} board={board([art])} onChanged={() => undefined} onClose={() => undefined} />);
    await act(async () => button(at, "Edit codex-art").click());
    expect(field(at, "Name for codex-art").value).toBe("codex-art");
    set(field(at, "Harness for codex-art"), "agy");
    expect(value(at, "Harness for codex-art")).toBe("agy");
    expect(field(at, "Name for codex-art").value).toBe("codex-art");
    await send(at);
    expect(sent(pi.calls, "memberChange").at(-1)).toMatchObject({ name: "codex-art", harness: "agy" });
    expect(sent(pi.calls, "memberChange").at(-1)).not.toHaveProperty("new_name");
  });

  it("offers no model name to an image designer being changed, as it does to a member with a model", async () => {
    const w1: MemberView = { ...d1, name: "w1", role: "worker", harness: "pi", model: "openai/gpt-5.6-luna", modelName: "openai/gpt-5.6-luna", effort: "low", args: [], tier: "standard" };
    const pi = host([[luna]], { harnesses: both });
    const at = await page(() => <ProjectSettingsDialog bridge={pi.bridge} board={board([d1, w1])} onChanged={() => undefined} onClose={() => undefined} />);
    const useModelName = () => [...at.querySelectorAll("button")].filter((one) => one.textContent === "Use model name");
    await act(async () => button(at, "Edit w1").click());
    await pi.answer();
    expect(useModelName()).toHaveLength(1);
    await act(async () => button(at, "Edit d1").click());
    expect(field(at, "Name for d1")).toBeTruthy();
    expect(useModelName()).toHaveLength(0);
  });
});

describe("a new image designer while the host has not yet said which harnesses it runs", () => {
  const drawing = (id: string, displayName: string, canGenerateImages: boolean, installed = true): HarnessView => ({ id, displayName, installed, canGenerateImages, supportsMcp: true });
  const card = (at: HTMLElement, name: string) => at.querySelector(`.slot-card[data-member='${name}'] .member-meta`)?.textContent;
  /** A New project form with an image designer hired before the host has named its harnesses. */
  const hiredEarly = async (harnesses: HarnessView[]) => {
    const pi = host([[luna]], { harnessesHeld: true, harnesses });
    const at = await page(() => <NewProjectDialog bridge={pi.bridge} onStarted={() => undefined} onClose={() => undefined} />);
    set(field(at, "directory"), "/work/p");
    await act(async () => button(at, "Hire image designer").click());
    return { pi, at };
  };
  /** The Chief on Pi, its models read, and the project started. */
  const start = async (pi: ReturnType<typeof host>, at: HTMLElement) => {
    set(field(at, "Harness for the Chief"), "pi");
    await pi.answer();
    await send(at);
  };

  it("is not put on Codex while it waits, and goes on Antigravity where only Antigravity can draw, its panel closed meanwhile", async () => {
    const { pi, at } = await hiredEarly([PI, drawing("codex", "Codex", false), drawing("agy", "Antigravity CLI", true)]);
    // Closed before the host answers: nothing is left to settle its harness when it does.
    await act(async () => at.querySelector<HTMLButtonElement>(".slot-panel-close")?.click());
    expect(at.querySelector("select[aria-label='Harness for worker 1']")).toBeNull();
    await pi.answerHarnesses();
    // Named on its card as the host names it.
    expect(card(at, "d1")).toBe("Antigravity CLI");
    await start(pi, at);
    expect(sent(pi.calls, "projectStart")).toMatchObject([{ members: [{ name: "chief" }, { name: "d1", role: "designer", harness: "agy", model: null, effort: null, read: null, tier: null }] }]);
  });

  it("goes on Antigravity once the host says Codex is not on this computer and Antigravity is", async () => {
    const { pi, at } = await hiredEarly([PI, drawing("codex", "Codex", true, false), drawing("agy", "Antigravity", true)]);
    await pi.answerHarnesses();
    expect(value(at, "Harness for worker 1")).toBe("agy");
    expect(card(at, "d1")).toBe("Antigravity");
    await start(pi, at);
    expect(sent(pi.calls, "projectStart")).toMatchObject([{ members: [{ name: "chief" }, { name: "d1", role: "designer", harness: "agy", model: null, effort: null, read: null, tier: null }] }]);
  });
});
