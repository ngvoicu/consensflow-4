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
import { OFFERED_SETS, ruleSetsReply } from "../host/fixtureRules";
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

const PI: HarnessView = { id: "pi", displayName: "Pi", installed: true, supportsMcp: true, canGenerateImages: false, canGenerateVideos: false };

/**
 * A host whose Pi lists `lists[n]` on its n-th read (the last again after them), each read
 * answered when the test lets it go, or at once; its harnesses likewise, when `harnessesHeld`.
 * A harness in `own` lists its own models instead. A member's change is refused, or answered with
 * the member as `changed` gives it.
 */
function host(
  lists: Listed[],
  { held = false, harnesses = [PI], harnessesHeld = false, own = {}, changed }: { held?: boolean; harnesses?: HarnessView[]; harnessesHeld?: boolean; own?: Record<string, ModelChoice[]>; changed?: MemberView } = {},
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
      if (request.call.call === "ruleSetsList") {
        return { kind: "board", reply: ruleSetsReply(OFFERED_SETS) };
      }
      if (request.call.call === "harnesses") {
        if (harnessesHeld) {
          await new Promise<void>((go) => harnessesWaiting.push(go));
        }
        return { kind: "board", reply: { reply: "harnesses", harnesses } };
      }
      if (request.call.call === "models") {
        reads += 1;
        const n = reads;
        const listed = own[request.call.harness] ?? lists[Math.min(n, lists.length) - 1] ?? [];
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
      if (request.call.call === "memberChange" && changed) {
        return { kind: "board", reply: { reply: "memberChanged", member: changed } };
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
    const board: BoardView = { project: { slug: "p", name: "P", dir: "/work/p", description: null, paused: false }, members: [], tasks: [], unreadForYou: 0, defaultTeamDiffering: [], change: 0 };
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
    const board = (members: MemberView[]): BoardView => ({ project: { slug: "p", name: "P", dir: "/work/p", description: null, paused: false }, members, tasks: [], unreadForYou: 0, defaultTeamDiffering: [], change: 0 });
    const w1: MemberView = { name: "w1", role: "worker", harness: "pi", model: null, effort: null, modelName: null, args: [], paneId: null, running: false, status: null, unread: 0, held: null, stopped: false, startedOn: null, restartsAtRest: false, isConsensusCoordinator: false, inConsensus: false, switchingTo: null, atRest: false, note: null, availability: { state: "available" }, terminals: [], tier: "standard" };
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
          isConsensusCoordinator: false,
          inConsensus: false,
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
      defaultTeamDiffering: [],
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

describe("Switch: the Chief or Counsel, to another harness or model", () => {
  const counsel: MemberView = { name: "counsel", role: "counsel", harness: "pi", model: "openai/gpt-5.6-luna", effort: "low", modelName: "openai/gpt-5.6-luna", args: [], paneId: null, running: true, status: null, unread: 0, held: null, stopped: false, startedOn: null, restartsAtRest: false, isConsensusCoordinator: false, inConsensus: false, switchingTo: null, atRest: false, note: null, availability: { state: "available" }, terminals: [], tier: null };

  const submit = (at: HTMLElement) => at.querySelector<HTMLButtonElement>("button[type=submit]");
  const switches = (calls: BoardCall[]) => sent(calls, "memberSwitch");

  it("keeps the harness's own model valid while filtering, and clears the filter when changing harness", async () => {
    const codex: HarnessView = { ...PI, id: "codex", displayName: "Codex", canGenerateImages: true };
    const pi = host([catalog, catalog], { harnesses: [PI, codex] });
    const bare = { ...counsel, model: null, modelName: null, effort: null };
    const at = await page(() => <SwitchDialog bridge={pi.bridge} project="p" member={bare} onSaid={() => undefined} onClose={() => undefined} />);
    const model = field(at, "Model for the switch of counsel") as HTMLSelectElement;
    set(field(at, "Filter models for the switch of counsel"), "fable");
    expect(model.options).toHaveLength(2);
    expect(model.value).toBe("");
    expect(model.required).toBe(false);
    expect(model.validity.valueMissing).toBe(false);
    expect(submit(at)?.textContent).toBe("New session");
    set(field(at, "Harness for the switch of counsel"), "codex");
    expect(value(at, "Filter models for the switch of counsel")).toBe("");
    expect(model.options).toHaveLength(7);
    expect(model.value).toBe("openai/gpt-5.6-luna");
    await send(at);
    expect(switches(pi.calls)).toMatchObject([{ harness: "codex", model: "openai/gpt-5.6-luna", effort: "low", read: "r.2" }]);
  });

  it("opens on what it runs on now: a new session at once, waiting on no read, and a switch once another is picked", async () => {
    const pi = host([[luna, fable]], { held: true });
    const at = await page(() => <SwitchDialog bridge={pi.bridge} project="p" member={counsel} onSaid={() => undefined} onClose={() => undefined} />);
    // Its models are still being read: what it runs on now is there, and is sent as it is.
    expect(value(at, "Harness for the switch of counsel")).toBe("pi");
    expect(value(at, "Model for the switch of counsel")).toBe("openai/gpt-5.6-luna");
    expect((field(at, "Effort for the switch of counsel") as HTMLSelectElement).selectedOptions[0]?.textContent).toBe("low");
    expect(at.querySelector(".model-wait")).toBeNull();
    expect(submit(at)?.textContent).toBe("New session");
    expect(submit(at)?.disabled).toBe(false);
    // Its arguments are not this form's: no Clear for them.
    expect(at.querySelector(".member-args")).toBeNull();
    await send(at);
    expect(switches(pi.calls)).toEqual([{ call: "memberSwitch", name: "counsel", harness: "pi", model: "openai/gpt-5.6-luna", effort: "low", read: null, now: false, skip_history: false }]);
    // The list comes: still what it runs on now, at its effort.
    await pi.answer();
    expect(value(at, "Effort for the switch of counsel")).toBe("low");
    expect(submit(at)?.textContent).toBe("New session");
    // Another model: a switch, picked from the read, the history handed over unless asked not.
    set(field(at, "Model for the switch of counsel"), "anthropic/fable");
    expect(submit(at)?.textContent).toBe("Switch");
    await send(at);
    expect(switches(pi.calls).at(-1)).toMatchObject({ name: "counsel", harness: "pi", model: "anthropic/fable", read: "r.1", now: false, skip_history: false });
    act(() => [...at.querySelectorAll<HTMLInputElement>("input[name=switch-when]")][1]?.click());
    await send(at);
    expect(switches(pi.calls).at(-1)).toMatchObject({ model: "anthropic/fable", now: true, skip_history: false });
    // Back on what it runs on now: a new session again.
    set(field(at, "Model for the switch of counsel"), "openai/gpt-5.6-luna");
    expect(submit(at)?.textContent).toBe("New session");
    // Another effort of the same model is a switch.
    set(field(at, "Effort for the switch of counsel"), "high");
    expect(submit(at)?.textContent).toBe("Switch");
  });

  it("starts a new session for one on its harness's own model, whether its list is being read, cannot be read, or is read", async () => {
    const bare: MemberView = { ...counsel, model: null, modelName: null, effort: null };
    const asItIs = { call: "memberSwitch", name: "counsel", harness: "pi", model: null, effort: null, read: null, now: false, skip_history: false };
    for (const pi of [host([[luna, fable]], { held: true }), host([{ failed: "pi is not signed in" }]), host([[luna, fable]])]) {
      const at = await page(() => <SwitchDialog bridge={pi.bridge} project="p" member={bare} onSaid={() => undefined} onClose={() => undefined} />);
      // No model is named, and none is picked for it: the harness's own is kept.
      expect(value(at, "Model for the switch of counsel")).toBe("");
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
    set(field(at, "Model for the switch of counsel"), "anthropic/fable");
    expect(submit(at)?.textContent).toBe("Switch");
    await send(at);
    expect(switches(pi.calls)).toMatchObject([{ model: "anthropic/fable", effort: null, read: "r.1", skip_history: false }]);
  });

  it("is a switch onto another harness, given that harness's default model", async () => {
    const other: HarnessView = { id: "codex", displayName: "Codex", installed: true, supportsMcp: true, canGenerateImages: true, canGenerateVideos: false };
    const pi = host([[luna, fable]], { harnesses: [PI, other] });
    const at = await page(() => <SwitchDialog bridge={pi.bridge} project="p" member={counsel} onSaid={() => undefined} onClose={() => undefined} />);
    expect(submit(at)?.textContent).toBe("New session");
    set(field(at, "Harness for the switch of counsel"), "codex");
    await act(async () => undefined);
    expect(value(at, "Model for the switch of counsel")).toBe("openai/gpt-5.6-luna");
    expect(submit(at)?.textContent).toBe("Switch");
    expect(submit(at)?.disabled).toBe(false);
    await send(at);
    expect(switches(pi.calls)).toMatchObject([{ harness: "codex", model: "openai/gpt-5.6-luna", effort: "low", skip_history: false }]);
    expect((switches(pi.calls)[0] as { read: string | null }).read).not.toBeNull();
  });

  it("defaults to Continue with context, switches to Start fresh, and drops misleading promises (SW-04)", async () => {
    const pi = host([[luna, fable]]);
    const at = await page(() => <SwitchDialog bridge={pi.bridge} project="p" member={counsel} onSaid={() => undefined} onClose={() => undefined} />);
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
    set(field(at, "Model for the switch of counsel"), "anthropic/fable");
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
    const atBusy = await page(() => <SwitchDialog bridge={busy.bridge} project="p" member={{ ...counsel, running: true, atRest: false }} onSaid={() => undefined} onClose={() => undefined} />);
    expect(atBusy.querySelector("fieldset.switch-when")).not.toBeNull();
    expect(atBusy.querySelectorAll("input[name=switch-when]")).toHaveLength(2);
    expect(atBusy.querySelector("fieldset.switch-when")?.textContent).toMatch(/mid-turn.*comes back.*half-done work/i);
    act(() => root?.unmount());
    root = null;

    // Running and idle (`atRest: true`): hides mid-turn timing controls and sends `now: false`.
    const idle = host([[luna, fable]]);
    const atIdle = await page(() => <SwitchDialog bridge={idle.bridge} project="p" member={{ ...counsel, running: true, atRest: true }} onSaid={() => undefined} onClose={() => undefined} />);
    expect(atIdle.querySelector("fieldset.switch-when")).toBeNull();
    expect(atIdle.querySelectorAll("input[name=switch-when]")).toHaveLength(0);
    await send(atIdle);
    expect(switches(idle.calls)).toMatchObject([{ name: "counsel", now: false, skip_history: false }]);
    act(() => root?.unmount());
    root = null;

    // Not running and at rest (`atRest: true`): hides timing controls too.
    const off = host([[luna, fable]]);
    const atOff = await page(() => <SwitchDialog bridge={off.bridge} project="p" member={{ ...counsel, running: false, atRest: true }} onSaid={() => undefined} onClose={() => undefined} />);
    expect(atOff.querySelector("fieldset.switch-when")).toBeNull();
    expect(atOff.querySelectorAll("input[name=switch-when]")).toHaveLength(0);
    expect(submit(atOff)?.textContent).toBe("New session");
    await send(atOff);
    expect(switches(off.calls)).toMatchObject([{ name: "counsel", now: false, skip_history: false }]);
  });

  it("offers a blocked Counsel an authorized configuration change without starting a retry", async () => {
    const codex: HarnessView = { ...PI, id: "codex", displayName: "Codex", canGenerateImages: true };
    const pi = host([catalog, catalog], { harnesses: [PI, codex] });
    const blocked: MemberView = {
      ...counsel,
      running: false,
      atRest: true,
      availability: { state: "blocked", kind: "usage", key: { incident: 3, version: 1 }, sinceMs: 1, actions: ["switch"] },
    };
    const at = await page(() => <SwitchDialog bridge={pi.bridge} project="p" member={blocked} onSaid={() => undefined} onClose={() => undefined} />);
    expect(at.textContent).toContain("stays blocked until a retry succeeds");
    expect(submit(at)?.disabled).toBe(true);
    await send(at);
    expect(switches(pi.calls)).toEqual([]);
    set(field(at, "Harness for the switch of counsel"), "codex");
    expect(submit(at)?.disabled).toBe(false);
    await send(at);
    expect(switches(pi.calls)).toMatchObject([{ name: "counsel", harness: "codex", skip_history: false }]);
    expect(pi.calls.filter((call) => ["memberStart", "memberVerifyAccess", "memberRetry"].includes(call.call))).toHaveLength(0);
  });

  it("allows a pending switch only while the host permits it and keeps refusals visible", async () => {
    const calls: BoardCall[] = [];
    let refuse: string | null = "counsel: its terminal did not confirm its stop";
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
              member: { ...counsel, harness: "pi", model: "anthropic/fable", modelName: "anthropic/fable", effort: null, switchingTo: null },
              start: { kind: "handoverQueued" },
            },
          };
        }
        return { kind: "ok" };
      },
    };
    const waitingCounsel: MemberView = {
      ...counsel,
      switchingTo: "pi (anthropic/fable)",
      pendingSwitch: { to: "pi (anthropic/fable)", skipHistory: false, waitingOn: "working" },
    };
    const at = await page(() => (
      <SwitchDialog
        bridge={bridge}
        project="p"
        member={waitingCounsel}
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
    expect(sent(calls, "memberSwitchNow")).toEqual([{ call: "memberSwitchNow", name: "counsel" }]);
    expect(at.querySelector("[role=alert]")?.textContent).toBe("counsel: its terminal did not confirm its stop");
    expect(closed).toBe(0);
    expect(replies).toEqual([]);

    // Next attempt succeeds with honest handoverQueued outcome.
    refuse = null;
    await act(async () => button(at, "Switch now").click());
    expect(closed).toBe(1);
    expect(replies).toEqual([{ tone: "pending", words: "Switched @counsel to Pi · anthropic/fable; handover queued, starting terminal." }]);
    act(() => root?.unmount());
    root = null;

    const blocked: MemberView = {
      ...waitingCounsel,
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
        match: /Started a new session for @counsel on Pi · openai\/gpt-5\.6-luna · low\./,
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
            return { kind: "board", reply: { reply: "memberSwitched", member: { ...counsel, ...one.memberOver }, start: one.start } };
          }
          return { kind: "ok" };
        },
      };
      const at = await page(() => (
        <SwitchDialog bridge={bridge} project="p" member={{ ...counsel, atRest: true }} onSaid={(words, tone) => replies.push({ words, ...(tone ? { tone } : {}) })} onClose={() => undefined} />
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
      ...counsel,
      running: false,
      off: "starting",
      switchingTo: "pi (anthropic/fable)",
      pendingSwitch: { to: "pi (anthropic/fable)", skipHistory: false, waitingOn: "working" },
    };
    const board: BoardView = { project: { slug: "p", name: "P", dir: "/work/p", description: null, paused: false }, members: [waiting], tasks: [], unreadForYou: 0, defaultTeamDiffering: [], change: 0 };
    const at = await page(() => <ProjectSettingsDialog bridge={pi.bridge} board={board} onChanged={() => undefined} onClose={() => undefined} />);
    const cardText = at.querySelector(".leader-card[data-member='counsel']")?.textContent ?? "";
    expect(cardText).toContain("switching to pi (anthropic/fable) after turn (working)");
    expect(cardText).toContain("starting");
    expect(cardText).not.toContain("ready on demand");
  });

  it("defaults to automatic quota recovery and keeps the current value on a refused change", async () => {
    const pi = host([[luna]]);
    const board: BoardView = { project: { slug: "p", name: "P", dir: "/work/p", description: null, paused: false }, members: [counsel], tasks: [], unreadForYou: 0, defaultTeamDiffering: [], change: 0 };
    const at = await page(() => <ProjectSettingsDialog bridge={pi.bridge} board={board} onChanged={() => undefined} onClose={() => undefined} />);
    const recovery = [...at.querySelectorAll("label")].find((label) => label.textContent?.includes("Automatic quota recovery"))!.querySelector("input")!;
    expect(recovery.checked).toBe(true);
    await act(async () => recovery.click());
    expect(pi.calls).toContainEqual({ call: "projectAutoQuotaRecovery", enabled: false });
    expect(recovery.checked).toBe(true);
    expect(at.textContent).toContain("not here");
  });

  it("is where Counsel's harness would be changed in Project settings, which keeps its harness", async () => {
    const pi = host([[luna, fable]]);
    const board: BoardView = { project: { slug: "p", name: "P", dir: "/work/p", description: null, paused: false }, members: [counsel], tasks: [], unreadForYou: 0, defaultTeamDiffering: [], change: 0 };
    const at = await page(() => <ProjectSettingsDialog bridge={pi.bridge} board={board} onChanged={() => undefined} onClose={() => undefined} />);
    await act(async () => button(at, "Edit counsel").click());
    expect(at.querySelector('select[aria-label="Harness for counsel"]')).toBeNull();
    expect(at.querySelector('strong[aria-label="Harness for counsel"]')?.textContent).toBeTruthy();
    await act(async () => button(at.querySelector<HTMLElement>(".fixed-harness")!, "Switch harness").click());
    expect(at.querySelector("#switch-title")?.textContent).toBe("Switch @counsel");
  });

  it("closes only itself when it is closed (Esc) inside Project settings", async () => {
    const pi = host([[luna, fable]]);
    const board: BoardView = { project: { slug: "p", name: "P", dir: "/work/p", description: null, paused: false }, members: [counsel], tasks: [], unreadForYou: 0, defaultTeamDiffering: [], change: 0 };
    let closed = 0;
    const at = await page(() => <ProjectSettingsDialog bridge={pi.bridge} board={board} onChanged={() => undefined} onClose={() => (closed += 1)} />);
    await act(async () => button(at, "Edit counsel").click());
    await act(async () => button(at.querySelector<HTMLElement>(".fixed-harness")!, "Switch harness").click());
    const inner = at.querySelector("#switch-title")?.closest("dialog");
    // What the browser does on Esc: the topmost dialog is closed, and says so.
    await act(async () => inner?.dispatchEvent(new Event("close")));
    expect(at.querySelector("#switch-title")).toBeNull();
    expect(closed).toBe(0);
  });
});

describe("media designers choose a capable harness and use the same model, effort and tier pickers as other taking roles", () => {
  const harness = (id: string, displayName: string, installed = true): HarnessView => ({
    id, displayName, installed, supportsMcp: true,
    canGenerateImages: ["codex", "agy", "muse", "grok"].includes(id),
    canGenerateVideos: ["muse", "grok"].includes(id),
  });
  const allHarnesses = [
    PI,
    harness("claude", "Claude Code"),
    harness("codex", "Codex"),
    harness("devin", "Devin"),
    harness("muse", "Muse Code"),
    harness("agy", "Antigravity"),
    harness("grok", "Grok Build"),
  ];
  const NEEDS_IMAGES = "An image designer needs a harness that generates images itself: choose Codex, Muse Code, Antigravity or Grok Build.";
  const options = (at: HTMLElement, label: string) => [...(field(at, label) as HTMLSelectElement).options].map((one) => [one.value, one.textContent]);
  const card = (at: HTMLElement, name: string) => at.querySelector(`.slot-card[data-member='${name}'] .member-meta`)?.textContent;
  const board = (members: MemberView[]): BoardView => ({ project: { slug: "p", name: "P", dir: "/work/p", description: null, paused: false }, members, tasks: [], unreadForYou: 0, defaultTeamDiffering: [], change: 0 });
  const d1: MemberView = {
    name: "d1",
    role: "designer",
    harness: "codex",
    model: "openai/gpt-5.6-luna",
    effort: "low",
    modelName: "openai/gpt-5.6-luna",
    args: ["--image-size", "1024"],
    paneId: null,
    running: false,
    status: null,
    unread: 0,
    held: null,
    stopped: false,
    startedOn: null,
    restartsAtRest: false,
    isConsensusCoordinator: false,
    inConsensus: false,
    switchingTo: null,
    atRest: false,
    note: null,
    availability: { state: "available" },
    terminals: [],
    tier: "standard",
  };

  it.each([
    { source: "missing flags", harnesses: allHarnesses.map(({ canGenerateVideos: _, ...one }) => one as HarnessView) },
    { source: "all false flags", harnesses: allHarnesses.map((one) => ({ ...one, canGenerateVideos: false })) },
  ])("explains the empty video picker after loading $source, even with Codex, Muse, Antigravity and Grok present", async ({ harnesses }) => {
    const { bridge, answerHarnesses } = host([[luna]], { harnesses, harnessesHeld: true });
    const at = await page(() => <ProjectSettingsDialog bridge={bridge} board={board([])} onChanged={() => undefined} onClose={() => undefined} />);
    await act(async () => button(at, "Hire standard video designer").click());
    const note = "No harness on this host generates videos.";
    const label = "Harness for the new team member";
    expect(at.textContent).not.toContain(note);
    expect(field(at, label).hasAttribute("aria-describedby")).toBe(false);
    await answerHarnesses();
    expect(options(at, label)).toEqual([["", "choose one"]]);
    expect(document.getElementById(field(at, label).getAttribute("aria-describedby") ?? "")?.textContent).toBe(note);
  });

  it("keeps an existing video designer on Codex visible and editable until moved to one that generates videos", async () => {
    const v1: MemberView = { ...d1, name: "v1", role: "video", args: [] };
    const { bridge, calls } = host([[luna, fable]], { harnesses: allHarnesses });
    const at = await page(() => <ProjectSettingsDialog bridge={bridge} board={board([v1])} onChanged={() => undefined} onClose={() => undefined} />);
    await act(async () => button(at, "Edit v1").click());
    const select = field(at, "Harness for v1");
    expect(select.value).toBe("codex");
    expect(options(at, "Harness for v1")).toEqual([
      ["muse", "Muse Code"],
      ["grok", "Grok Build"],
      ["codex", "Codex (cannot generate videos here)"],
    ]);
    expect(document.getElementById(select.getAttribute("aria-describedby") ?? "")?.textContent).toBe(
      "A video designer needs a harness that generates videos itself: choose Muse Code or Grok Build.",
    );
    expect(value(at, "Tier of v1")).toBe("standard");
    set(select, "muse");
    expect(options(at, "Harness for v1")).toEqual([["muse", "Muse Code"], ["grok", "Grok Build"]]);
    expect(select.hasAttribute("aria-describedby")).toBe(false);
    set(field(at, "Model for v1"), "anthropic/fable");
    set(field(at, "Effort for v1"), "high");
    await send(at);
    expect(sent(calls, "memberChange")).toMatchObject([{ name: "v1", harness: "muse", model: "anthropic/fable", effort: "high" }]);
  });

  it("lists every video-capable harness by its host display name, independent of image support", async () => {
    const another = { ...harness("studio", "Studio"), canGenerateVideos: true };
    const { bridge } = host([[luna]], { harnesses: [...allHarnesses, another] });
    const v1: MemberView = { ...d1, name: "v1", role: "video", args: [] };
    const at = await page(() => <ProjectSettingsDialog bridge={bridge} board={board([v1])} onChanged={() => undefined} onClose={() => undefined} />);
    await act(async () => button(at, "Edit v1").click());
    expect(options(at, "Harness for v1").map(([id]) => id)).toEqual(["muse", "grok", "studio", "codex"]);
    expect(at.textContent).toContain("A video designer needs a harness that generates videos itself: choose Muse Code, Grok Build or Studio.");
  });

  it("offers only image harnesses in New project, with model, effort, refresh and tier, waiting on model reads like Worker", async () => {
    const pi = host([[luna, fable]], { held: true, harnesses: allHarnesses });
    const at = await page(() => <NewProjectDialog bridge={pi.bridge} onStarted={() => undefined} onClose={() => undefined} />);
    set(field(at, "directory"), "/work/p");
    set(field(at, "Harness for the Chief"), "pi");

    await act(async () => button(at, "Hire standard image designer").click());
    expect(options(at, "Harness for image designer 1")).toEqual([
      ["", "choose one"],
      ["codex", "Codex"],
      ["muse", "Muse Code"],
      ["agy", "Antigravity"],
      ["grok", "Grok Build"],
    ]);
    // Unpicked harness waits just like Worker; picking Codex waits on Codex's model read.
    expect(at.textContent).not.toContain(NEEDS_IMAGES);
    set(field(at, "Harness for image designer 1"), "codex");
    expect(said(at).join(" ")).toContain("Reading Codex's models…");
    expect(button(at, "Start project").disabled).toBe(true);
    await pi.answer();

    expect(value(at, "Model for image designer 1")).toBe("openai/gpt-5.6-luna");
    expect(value(at, "Effort for image designer 1")).toBe("low");
    expect(at.querySelector("button[aria-label='Refresh the models for image designer 1']")).not.toBeNull();
    set(field(at, "Model for image designer 1"), "anthropic/fable");
    set(field(at, "Effort for image designer 1"), "high");
    expect(card(at, "d1")).toBe("Codex · anthropic/fable · high");

    await send(at);
    expect(sent(pi.calls, "projectStart")).toMatchObject([
      {
        members: [
          { name: "chief" },
          { name: "d1", role: "designer", harness: "codex", model: "anthropic/fable", effort: "high", tier: "standard" },
        ],
      },
    ]);
    const start = sent(pi.calls, "projectStart")[0] as { members: Array<{ name: string; read: string | null }> };
    expect(start.members.find((m) => m.name === "d1")?.read).toMatch(/^r\.\d+$/);
  });

  it.each([
    ["codex", "r.3"],
    ["muse", "r.5"],
    ["grok", "r.7"],
  ])("is hired on %s in Project settings with its model, effort and read", async (harness, read) => {
    const pi = host([[luna, fable]], { harnesses: allHarnesses });
    const at = await page(() => <ProjectSettingsDialog bridge={pi.bridge} board={board([])} onChanged={() => undefined} onClose={() => undefined} />);
    await act(async () => button(at, "Hire complex image designer").click());
    expect(options(at, "Harness for the new team member")).toEqual([
      ["", "choose one"],
      ["codex", "Codex"],
      ["muse", "Muse Code"],
      ["agy", "Antigravity"],
      ["grok", "Grok Build"],
    ]);
    set(field(at, "Harness for the new team member"), harness);
    await act(async () => undefined);
    set(field(at, "Model for the new team member"), "anthropic/fable");
    set(field(at, "Effort for the new team member"), "high");
    await send(at);
    expect(sent(pi.calls, "memberAdd")).toMatchObject([
      { name: "d1", role: "designer", harness, model: "anthropic/fable", effort: "high", read, tier: "complex" },
    ]);
  });

  it("keeps a designer's harness, model, effort and args when edited without offering Use model name, and edits legacy null-model Standard records cleanly", async () => {
    const legacy: MemberView = { ...d1, name: "d-old", model: null, modelName: null, effort: null, args: [], tier: "standard" };
    const pi = host([[luna, fable]], { harnesses: allHarnesses });
    const at = await page(() => <ProjectSettingsDialog bridge={pi.bridge} board={board([d1, legacy])} onChanged={() => undefined} onClose={() => undefined} />);

    await act(async () => button(at, "Edit d1").click());
    expect(value(at, "Harness for d1")).toBe("codex");
    expect(value(at, "Model for d1")).toBe("openai/gpt-5.6-luna");
    expect(value(at, "Effort for d1")).toBe("low");
    expect(value(at, "Tier of d1")).toBe("standard");
    expect(at.querySelector(".member-args code")?.textContent).toBe("--image-size 1024");
    expect([...at.querySelectorAll("button")].filter((one) => one.textContent === "Use model name")).toHaveLength(0);
    await send(at);
    expect(sent(pi.calls, "memberChange")).toMatchObject([
      { name: "d1", harness: "codex", model: "openai/gpt-5.6-luna", effort: "low", args: ["--image-size", "1024"] },
    ]);

    // Clearing args keeps harness and model; switching harness clears args and keeps custom name.
    await act(async () => button(at, "Edit d1").click());
    await act(async () => button(at, "Clear the arguments of d1").click());
    expect(at.querySelector(".member-args")).toBeNull();
    set(field(at, "Harness for d1"), "agy");
    await act(async () => undefined);
    expect(field(at, "Name for d1").value).toBe("d1");
    await send(at);
    expect(sent(pi.calls, "memberChange").at(-1)).toMatchObject({ name: "d1", harness: "agy", model: "openai/gpt-5.6-luna", effort: "low", args: [] });

    // Pre-existing Standard Designer with null model displays and saves cleanly.
    await act(async () => button(at, "Edit d-old").click());
    expect(value(at, "Harness for d-old")).toBe("codex");
    expect(value(at, "Model for d-old")).toBe("");
    expect(value(at, "Tier of d-old")).toBe("standard");
    await send(at);
    expect(sent(pi.calls, "memberChange").at(-1)).toMatchObject({ name: "d-old", harness: "codex", model: null, effort: null, read: null, args: [] });
  });

  it("picks an Antigravity model, which has no effort to pick", async () => {
    const pi = host([[luna, fable]], { harnesses: allHarnesses, own: { agy: [{ ...nova, markedDefault: true }, { ...nova, id: "nova-pro" }] } });
    const at = await page(() => <ProjectSettingsDialog bridge={pi.bridge} board={board([])} onChanged={() => undefined} onClose={() => undefined} />);
    await act(async () => button(at, "Hire light image designer").click());
    set(field(at, "Harness for the new team member"), "agy");
    set(field(at, "Model for the new team member"), "openai/nova-pro");
    expect(field(at, "Effort for the new team member").disabled).toBe(true);
    expect(options(at, "Effort for the new team member")).toEqual([["", "no effort to pick"]]);
    await send(at);
    expect(sent(pi.calls, "memberAdd")).toMatchObject([{ role: "designer", harness: "agy", model: "openai/nova-pro", effort: null, tier: "light" }]);
  });

  it("still offers every harness to the other roles", async () => {
    const pi = host([[luna]], { harnesses: allHarnesses });
    const at = await page(() => <ProjectSettingsDialog bridge={pi.bridge} board={board([])} onChanged={() => undefined} onClose={() => undefined} />);
    await act(async () => button(at, "Hire standard frontend designer").click());
    expect(options(at, "Harness for the new team member").map(([id]) => id)).toEqual(["", "pi", "claude", "codex", "devin", "muse", "agy", "grok"]);
  });

  it("explains an empty image designer picker on a host with only Pi", async () => {
    const pi = host([[luna]], { harnesses: [PI], harnessesHeld: true });
    const at = await page(() => <ProjectSettingsDialog bridge={pi.bridge} board={board([])} onChanged={() => undefined} onClose={() => undefined} />);
    await act(async () => button(at, "Hire standard image designer").click());
    const note = "No harness on this host generates images.";
    expect(at.textContent).not.toContain(note);
    await pi.answerHarnesses();
    const label = "Harness for the new team member";
    expect(options(at, label)).toEqual([["", "choose one"]]);
    expect(document.getElementById(field(at, label).getAttribute("aria-describedby") ?? "")?.textContent).toBe(note);
  });

  it("shows a designer on Claude Code as it is, says why it needs another harness, and moves it to Codex", async () => {
    const onClaude: MemberView = { ...d1, harness: "claude", args: [] };
    const pi = host([[luna, fable]], { harnesses: allHarnesses });
    const at = await page(() => <ProjectSettingsDialog bridge={pi.bridge} board={board([onClaude])} onChanged={() => undefined} onClose={() => undefined} />);
    await act(async () => button(at, "Edit d1").click());
    const select = field(at, "Harness for d1");
    expect(select.value).toBe("claude");
    expect(options(at, "Harness for d1")).toEqual([
      ["codex", "Codex"],
      ["muse", "Muse Code"],
      ["agy", "Antigravity"],
      ["grok", "Grok Build"],
      ["claude", "Claude Code (cannot generate images here)"],
    ]);
    expect(document.getElementById(select.getAttribute("aria-describedby") ?? "")?.textContent).toBe(NEEDS_IMAGES);

    set(select, "codex");
    expect(options(at, "Harness for d1").map(([id]) => id)).toEqual(["codex", "muse", "agy", "grok"]);
    expect(at.textContent).not.toContain(NEEDS_IMAGES);
    expect(select.hasAttribute("aria-describedby")).toBe(false);
    await send(at);
    expect(sent(pi.calls, "memberChange")).toMatchObject([{ name: "d1", harness: "codex", model: "openai/gpt-5.6-luna", effort: "low" }]);
  });

  it("says a designer's harness is not found where the host does not know it, and waits for the harnesses before saying anything", async () => {
    const pi = host([[luna]], { harnesses: allHarnesses, harnessesHeld: true });
    const at = await page(() => <ProjectSettingsDialog bridge={pi.bridge} board={board([{ ...d1, harness: "gone" }])} onChanged={() => undefined} onClose={() => undefined} />);
    await act(async () => button(at, "Edit d1").click());
    expect(at.textContent).not.toContain("An image designer needs");
    await pi.answerHarnesses();
    expect(options(at, "Harness for d1").at(-1)).toEqual(["gone", "gone (not found on this computer)"]);
    expect(at.textContent).toContain(NEEDS_IMAGES);
  });
});

// A conversation of Grok Build's keeps the model it began with: a new one is a Switch, which waits for
// the turn to end. Until then the member is still on the old model.
describe("a member of Grok Build given another model in Project settings, which waits as a Switch", () => {
  const GROK: HarnessView = { id: "grok", displayName: "Grok Build", installed: true, supportsMcp: false, canGenerateImages: true, canGenerateVideos: true };
  const one: ModelChoice = { id: "m-1", label: "One", efforts: ["low", "high"], defaultEffort: "low", markedDefault: true };
  const two: ModelChoice = { ...one, id: "m-2", label: "Two", markedDefault: false };
  const chief: MemberView = {
    name: "chief", role: "chief", harness: "grok", model: "m-1", modelName: "m-1", effort: "low", args: ["--verbose"], paneId: "p1", running: true, status: null, unread: 0,
    held: null, stopped: false, startedOn: null, restartsAtRest: false, isConsensusCoordinator: false, inConsensus: false, switchingTo: null, atRest: false, note: null,
    availability: { state: "available" }, terminals: [], tier: null,
  };
  const toTwo = { switchingTo: "grok (m-2 · high)", pendingSwitch: { to: "grok (m-2 · high)", harness: "grok", model: "m-2", effort: "high", skipHistory: false, waitingOn: "working" } };
  const board = (member: MemberView): BoardView => ({ project: { slug: "p", name: "P", dir: "/work/p", description: null, paused: false }, members: [member], tasks: [], unreadForYou: 0, defaultTeamDiffering: [], change: 0 });
  const edit = async (member: MemberView, options: { changed?: MemberView; held?: boolean } = {}) => {
    const grok = host([[one, two]], { harnesses: [GROK], ...options });
    const at = await page(() => <ProjectSettingsDialog bridge={grok.bridge} board={board(member)} onChanged={() => undefined} onClose={() => undefined} />);
    await act(async () => button(at, `Edit ${member.name}`).click());
    return { ...grok, at };
  };
  const banner = (at: HTMLElement) => at.querySelector<HTMLElement>(".dialog-note[data-tone]");

  it.each(["chief", "counsel"] as const)("says that the %s switches after its turn, not that it is updated to the old model", async (role) => {
    const member: MemberView = { ...chief, name: role, role };
    const { at, calls } = await edit(member, { changed: { ...member, ...toTwo } });
    set(field(at, `Model for ${role}`), "m-2");
    set(field(at, `Effort for ${role}`), "high");
    await send(at);
    expect(sent(calls, "memberChange")).toMatchObject([{ name: role, harness: "grok", model: "m-2", effort: "high", args: ["--verbose"] }]);
    expect(banner(at)?.textContent).toBe(`Switching @${role} to grok (m-2 · high) after the current turn ends — working.`);
    expect(banner(at)?.dataset.tone).toBe("pending");
    expect(at.textContent).not.toContain("Updated @");
  });

  it("says the same where the host names only what it switches to", async () => {
    const { at } = await edit(chief, { changed: { ...chief, switchingTo: "grok (m-2)" } });
    await send(at);
    expect(banner(at)?.textContent).toBe("Switching @chief to grok (m-2) after the current turn ends.");
  });

  it("keeps saying that a Switch asked for without a handover has none", async () => {
    const fresh: MemberView = { ...chief, ...toTwo, pendingSwitch: { ...toTwo.pendingSwitch, skipHistory: true } };
    const { at } = await edit(fresh, { changed: { ...fresh, args: [] } });
    await act(async () => button(at, "Clear the arguments of chief").click());
    await send(at);
    expect(banner(at)?.textContent).toBe("Switching @chief to grok (m-2 · high) after the current turn ends, with no handover — working.");
  });

  // Only the form of a team slot has a name to change.
  it("says a new name first", async () => {
    const w1: MemberView = { ...chief, name: "w1", role: "worker", tier: "standard" };
    const { at, calls } = await edit(w1, { changed: { ...w1, name: "ana", ...toTwo } });
    set(field(at, "Name for w1"), "ana");
    await send(at);
    expect(sent(calls, "memberChange")).toMatchObject([{ name: "w1", new_name: "ana" }]);
    expect(banner(at)?.textContent).toBe("Renamed @w1 to @ana. Switching @ana to grok (m-2 · high) after the current turn ends — working.");
  });

  it("opens on the model that waits, and sends it again with other arguments: the old one would take the Switch back", async () => {
    const waiting: MemberView = { ...chief, ...toTwo };
    const { at, calls, answer } = await edit(waiting, { held: true, changed: { ...waiting, args: [] } });
    // As it is on the board, it waits on no read of the list.
    expect(value(at, "Model for chief")).toBe("m-2");
    expect((field(at, "Effort for chief") as HTMLSelectElement).selectedOptions[0]?.textContent).toBe("high");
    expect(button(at, "Save").disabled).toBe(false);
    await answer();
    await act(async () => button(at, "Clear the arguments of chief").click());
    await send(at);
    expect(sent(calls, "memberChange")).toMatchObject([{ name: "chief", harness: "grok", model: "m-2", effort: "high", args: [] }]);
    expect(banner(at)?.textContent).toBe("Switching @chief to grok (m-2 · high) after the current turn ends — working.");
  });

  it("does so too where the harness's own model waits", async () => {
    const waiting: MemberView = { ...chief, switchingTo: "grok", pendingSwitch: { to: "grok", harness: "grok", skipHistory: false } };
    const { at, calls } = await edit(waiting);
    expect((field(at, "Model for chief") as HTMLSelectElement).selectedOptions[0]?.textContent).toBe("the harness's own (none named)");
    await act(async () => button(at, "Clear the arguments of chief").click());
    expect(button(at, "Save").disabled).toBe(false);
    await send(at);
    expect(sent(calls, "memberChange")).toMatchObject([{ name: "chief", model: null, effort: null, args: [] }]);
  });

  it("sends the model it runs on now when that is picked again, which takes the Switch back", async () => {
    const { at, calls } = await edit({ ...chief, ...toTwo }, { changed: chief });
    set(field(at, "Model for chief"), "m-1");
    expect(value(at, "Effort for chief")).toBe("low");
    await send(at);
    expect(sent(calls, "memberChange")).toMatchObject([{ name: "chief", model: "m-1", effort: "low" }]);
    expect(at.querySelector(".leadership-grid ~ .dialog-note[role=status]")?.textContent).toBe("Updated @chief to Grok Build · m-1 · low · args: --verbose from its next start.");
  });
});
