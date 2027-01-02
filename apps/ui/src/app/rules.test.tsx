// @vitest-environment jsdom
// Rules where a person meets them: the rule sets of the host (App settings), a thread's own (Thread
// settings), and the pick for a project or thread about to be started. All on the preview's host,
// which keeps rule sets and rules by thread, and refuses a late save as the real one does.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { GlobalRules } from "../bindings/GlobalRules";
import type { GlobalRulesView } from "../bindings/GlobalRulesView";
import type { HostResponse } from "../bindings/HostResponse";
import type { ProjectView } from "../bindings/ProjectView";
import type { RuleSetView } from "../bindings/RuleSetView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import { fixtureLink } from "../host/fixture";
import { FIXTURE_BOARD } from "../host/fixtureBoard";
import { OFFERED_SETS } from "../host/fixtureRules";
import { AppSettingsDialog } from "./dialogs/AppSettingsDialog";
import { NewProjectDialog } from "./dialogs/NewProjectDialog";
import { ProjectSettingsDialog } from "./dialogs/ProjectSettingsDialog";
import { ThreadDialog } from "./dialogs/ThreadDialog";
import { type RuleKey, rulesByKey, rulesFrom } from "./globalRules";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};

const [software, marketing] = OFFERED_SETS.map((one) => one.rules) as [GlobalRules, GlobalRules];
const textOf = (rules: GlobalRules, key: RuleKey) => rulesByKey(rules)[key];
const NONE: GlobalRules = { all: "", roles: [] };
/** Text in three blocks: Marketing replaces them all, Software engineering clears Worker's. */
const MINE: GlobalRules = { all: "Mine for all.\nKept nowhere.", roles: [{ role: "chief", text: "Mine for the Chief." }, { role: "worker", text: "Mine for workers." }] };
const CHANGED_SINCE = "this thread's rules were changed since you opened them: open them again, then save";
const SET_CHANGED_SINCE = "this rule set was changed since you opened it: open it again, then save or delete it";
const SET_GONE = "this rule set is not there any more";

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
});

async function settle(): Promise<void> {
  await act(async () => {
    await new Promise((done) => setTimeout(done, 0));
  });
}

async function mount(element: React.ReactElement): Promise<HTMLElement> {
  const page = document.createElement("div");
  document.body.append(page);
  root = createRoot(page);
  await act(async () => root?.render(element));
  await settle();
  return page;
}

/** The preview's host, with every call it is sent. A call in `refuse` is refused with those words, as they stand once it is answered. */
async function makeHost(start: { house?: GlobalRules; pantry?: GlobalRules } = {}) {
  const link = fixtureLink();
  const calls: Array<{ thread: string | null; call: BoardCall }> = [];
  const refuse = new Map<BoardCall["call"], string>();
  const holds = new Map<BoardCall["call"], Promise<void>>();
  /** Whom a save of a thread's rules reaches, as the host names them. */
  const notified: string[] = [];
  const bridge: Bridge = {
    onEvent: (fn) => link.onEvent(fn),
    request: async (req): Promise<HostResponse> => {
      if (req.op === "board") {
        calls.push({ thread: req.project, call: req.call });
        const held = holds.get(req.call.call);
        if (held) {
          holds.delete(req.call.call);
          await held;
        }
        const why = refuse.get(req.call.call);
        if (why !== undefined) return { kind: "error", code: "refused", message: why };
      }
      const told = await link.request(req);
      return told.kind === "board" && told.reply.reply === "threadRules" ? { ...told, reply: { ...told.reply, notified: [...notified] } } : told;
    },
  };
  const read = async (thread: string): Promise<GlobalRulesView> => {
    const answer = await ask(link, thread, { call: "threadRulesGet" });
    if (!answer.ok || answer.reply.reply !== "threadRules") throw new Error(JSON.stringify(answer));
    return answer.reply.settings;
  };
  /** Puts these rules on a thread, as another window would: what it had is written over. */
  const put = async (thread: string, { all, roles, consensusCoordinator = "" }: GlobalRules) => {
    const { revision = null } = await read(thread);
    await ask(link, thread, { call: "threadRulesSet", expected_revision: revision, all, roles, consensus_coordinator: consensusCoordinator });
  };
  const sets = async (): Promise<RuleSetView[]> => {
    const answer = await ask(link, null, { call: "ruleSetsList" });
    if (!answer.ok || answer.reply.reply !== "ruleSets") throw new Error(JSON.stringify(answer));
    return answer.reply.sets;
  };
  /** The person's own rule set of that name, as the host has it. */
  const own = async (name: string) => (await sets()).find((one) => !one.builtIn && one.name === name);
  /** Makes a rule set, or writes over the one of that name, as another window would. */
  const putSet = async (name: string, rules: GlobalRules) => {
    const over = await own(name);
    await ask(link, null, { call: "ruleSetSave", id: over?.id ?? null, expected_revision: over?.revision ?? null, name, rules });
  };
  const dropSet = async (name: string) => {
    const { id = "", revision = "" } = (await own(name)) ?? {};
    await ask(link, null, { call: "ruleSetDelete", id, expected_revision: revision });
  };
  if (start.house) await putSet("House", start.house);
  if (start.pantry) await put("pantry", start.pantry);
  const projects = async (): Promise<ProjectView[]> => {
    const answer = await ask(link, null, { call: "projectList" });
    return answer.ok && answer.reply.reply === "projects" ? answer.reply.projects : [];
  };
  return {
    bridge,
    refuse,
    /** Holds back the answer to the next such call, until what this returns is called. */
    holdNext: (kind: BoardCall["call"]) => {
      let release = () => {};
      holds.set(kind, new Promise((done) => (release = done)));
      return async () => {
        release();
        await settle();
      };
    },
    notified,
    put,
    putSet,
    dropSet,
    own,
    projects,
    rules: async (thread: string) => (await read(thread)).rules,
    revision: async (thread: string) => (await read(thread)).revision ?? null,
    sent: (kind: BoardCall["call"]) => calls.filter((one) => one.call.call === kind),
  };
}
type Host = Awaited<ReturnType<typeof makeHost>>;

const button = (page: ParentNode, words: string) => [...page.querySelectorAll<HTMLButtonElement>("button")].find((one) => one.textContent?.trim() === words && !one.closest("[hidden]"));
async function press(target: HTMLElement | null | undefined): Promise<void> {
  expect(target).toBeTruthy();
  await act(async () => target?.click());
  await settle();
}
/** Types in, or picks from, a field: by its own setter, or React hears nothing of it. */
async function set(field: HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement | null, value: string): Promise<void> {
  expect(field).toBeTruthy();
  await act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field), "value")?.set?.call(field, value);
    field?.dispatchEvent(new Event(field instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
  });
  await settle();
}

const editor = (page: ParentNode) => page.querySelector<HTMLTextAreaElement>(".rules-text");
const entry = (page: ParentNode, key: RuleKey) => page.querySelector<HTMLButtonElement>(`.rules-entry[data-key="${key}"]`);
const edited = (page: ParentNode) => [...page.querySelectorAll<HTMLElement>('.rules-entry[data-dirty="true"]')].map((one) => one.dataset.key);
async function write(page: ParentNode, key: RuleKey, text: string): Promise<void> {
  await press(entry(page, key));
  await set(editor(page), text);
}
const rulesNow = (page: ParentNode) => page.querySelector(".rules-bar-now strong")?.textContent;
const says = (page: ParentNode) => page.querySelector(".rules-bar-state")?.textContent?.trim();
const alertIn = (page: ParentNode, within: string) => page.querySelector(`${within} [role="alert"]`)?.textContent;
const foot = (page: ParentNode) => page.querySelector(".settings-foot-status")?.textContent;
const review = (page: ParentNode) => page.querySelector<HTMLElement>(".rules-review");
const setPick = (page: ParentNode) => page.querySelector<HTMLSelectElement>('select[aria-label="Rule set"]');
const pickedName = (page: ParentNode) => setPick(page)?.selectedOptions[0]?.textContent;
/** The rule sets offered in a list, under the heading of each group; one that is in none stands alone. */
const offers = (list: HTMLSelectElement | null) =>
  [...(list?.children ?? [])].map((one) => (one instanceof HTMLOptGroupElement ? [one.label, ...[...one.children].map((option) => option.textContent)] : one.textContent));
/** Picks a rule set by its name. */
const pickSet = (page: ParentNode, name: string) => set(setPick(page), [...(setPick(page)?.options ?? [])].find((one) => one.textContent === name)?.value ?? "");
/** One reviewed block: what is done to it, and each side's title and lines, the changed ones starred. */
const change = (page: ParentNode, key: RuleKey) => {
  const block = page.querySelector<HTMLElement>(`.rules-change[data-key="${key}"]`);
  return [
    block?.querySelector(".rules-change-kind")?.textContent,
    ...[...(block?.querySelectorAll(".rules-change-side") ?? [])].map((side) => [
      side.querySelector("h5")?.textContent,
      ...[...side.querySelectorAll<HTMLElement>(".rules-change-text > div")].map((line) => (line.dataset.changed ? `*${line.textContent}` : line.textContent)),
    ]),
  ];
};
const reviewed = (page: ParentNode) => [...page.querySelectorAll<HTMLElement>(".rules-change")].map((one) => one.dataset.key);

const appSettings = (host: Host, over: { onClose?: () => void } = {}) => mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" onClose={() => undefined} {...over} />);
async function threadSettings(host: Host, over: { onClose?: () => void; onRemove?: () => void } = {}): Promise<HTMLElement> {
  const page = await mount(<ProjectSettingsDialog bridge={host.bridge} board={FIXTURE_BOARD} onChanged={() => undefined} onClose={() => undefined} {...over} />);
  await press(page.querySelector<HTMLElement>("#thread-settings-tab-rules"));
  return page;
}

describe("App settings → Rules: the rule sets of the host", () => {
  const namer = (page: ParentNode) => page.querySelector<HTMLElement>('[aria-labelledby="field-title"]');
  const nameField = (page: ParentNode) => namer(page)?.querySelector("input") ?? null;
  const leave = (page: ParentNode) => page.querySelector<HTMLElement>(".settings-leave");
  /** Names the set in the open dialog, and answers it. */
  async function answerName(page: ParentNode, name: string, words: string): Promise<void> {
    await set(nameField(page), name);
    await press(button(namer(page)!, words));
  }
  /** App settings on the person's own set House. */
  async function house(host: Host, over: { onClose?: () => void } = {}): Promise<HTMLElement> {
    const page = await appSettings(host, over);
    await pickSet(page, "House");
    return page;
  }

  it("opens on what comes with ConsensFlow, to be read and duplicated only", async () => {
    const host = await makeHost();
    const page = await appSettings(host);
    expect(page.querySelector("#settings-tab-rules")?.textContent).toBe("Rules");
    expect(offers(setPick(page))).toEqual([["Built in", "Software engineering", "Marketing"]]);
    for (const [name, { all }] of [["Software engineering", software], ["Marketing", marketing]] as const) {
      await pickSet(page, name);
      expect(pickedName(page)).toBe(name);
      expect(editor(page)?.readOnly).toBe(true);
      expect(editor(page)?.value).toBe(all);
      expect(page.querySelector(".rules-bar .rules-builtin-tag")?.textContent).toBe("Read-only");
      expect(foot(page)).toBe("Read-only. Duplicate it to make a set of your own.");
      expect(["Save", "Discard", "Clear block", "Revert", "Rename", "Delete"].map((words) => button(page, words))).toEqual(Array(6).fill(undefined));
      expect(button(page, "Duplicate")?.disabled).toBe(false);
    }
    // An empty block is said to be the set's own, not one to be written in.
    await press(entry(page, "video"));
    expect(editor(page)?.placeholder).toBe("Empty in this rule set.");
    // ConsensFlow's own instructions are read here as in every rules editor.
    await press(entry(page, "chief"));
    await press(page.querySelector<HTMLElement>(".rules-builtin-toggle"));
    expect(page.querySelector(".rules-builtin-text")?.textContent).toContain("the Chief of this project");
    expect(says(page)).toContain("You have none of your own yet");
    // Warned of secrets once, in the head over every section.
    expect(page.textContent?.match(/Do not store secrets/g)).toHaveLength(1);
    expect(host.sent("ruleSetSave")).toEqual([]);
  });

  it("duplicates a built-in into a set of the person's own, named by them and then edited", async () => {
    const host = await makeHost();
    const page = await appSettings(host);
    await press(button(page, "Duplicate"));
    expect(nameField(page)?.value).toBe("Software engineering copy");
    expect(host.sent("ruleSetSave")).toEqual([]);
    await answerName(page, "  House ", "Create");

    expect(host.sent("ruleSetSave").map(({ call }) => call)).toEqual([{ call: "ruleSetSave", id: null, expected_revision: null, name: "House", rules: software }]);
    expect(nameField(page)).toBeNull();
    expect(offers(setPick(page))).toEqual([["Built in", "Software engineering", "Marketing"], ["Yours", "House"]]);
    expect(pickedName(page)).toBe("House");
    expect(foot(page)).toBe("Made House. ");
    expect(editor(page)?.readOnly).toBe(false);
    expect(document.activeElement).toBe(button(page, "Duplicate"));

    await write(page, "chief", "Ours.");
    await press(button(page, "Save"));
    expect(textOf((await host.own("House"))!.rules, "chief")).toBe("Ours.");
    // The one it was made from is as it was.
    await pickSet(page, "Software engineering");
    await press(entry(page, "chief"));
    expect(editor(page)?.value).toBe(textOf(software, "chief"));
  });

  it("makes an empty set, and says in the dialog why a name is refused", async () => {
    const host = await makeHost({ house: MINE });
    const page = await appSettings(host);
    await press(button(page, "New"));
    expect(nameField(page)?.value).toBe("");
    await answerName(page, "marketing", "Create");
    expect(alertIn(page, '[aria-labelledby="field-title"]')).toBe('there is a rule set called "marketing" already: give this one another name');
    expect(nameField(page)?.value).toBe("marketing");
    await answerName(page, "Berlin", "Create");
    expect(pickedName(page)).toBe("Berlin");
    expect((await host.own("Berlin"))?.rules).toEqual(NONE);
    expect(page.querySelectorAll('.rules-entry[data-filled="true"]')).toHaveLength(0);
  });

  it("offers a duplicate a name that is not taken", async () => {
    const host = await makeHost({ house: MINE });
    await host.putSet("House copy", NONE);
    const page = await house(host);
    await press(button(page, "Duplicate"));
    expect(nameField(page)?.value).toBe("House copy 2");
    await press(button(page, "Create"));
    expect((await host.own("House copy 2"))?.rules).toEqual(MINE);
  });

  it("saves a set whole over the revision it read, and no thread moves with it", async () => {
    const host = await makeHost({ house: MINE, pantry: MINE });
    const { id, revision } = (await host.own("House"))!;
    const page = await house(host);
    await write(page, "chief", "Changed.");
    await write(page, "worker", "");
    await write(page, "consensusCoordinator", "Count.");
    await press(button(page, "Save"));
    const rules = { all: MINE.all, roles: [{ role: "chief", text: "Changed." }], consensusCoordinator: "Count." };
    expect(host.sent("ruleSetSave")).toEqual([{ thread: null, call: { call: "ruleSetSave", id, expected_revision: revision, name: "House", rules } }]);
    expect(foot(page)).toBe("Saved 3 blocks. Threads that have a copy keep it as it was.");
    expect(await host.rules("pantry")).toEqual(MINE);

    // The next save is made over the revision that one left.
    const next = (await host.own("House"))!.revision;
    await write(page, "chief", "Changed again.");
    await press(button(page, "Save"));
    expect(host.sent("ruleSetSave").at(-1)?.call).toMatchObject({ expected_revision: next });
  });

  it("renames a set with its saved rules, and leaves what is typed over them to be saved", async () => {
    const host = await makeHost({ house: MINE });
    const { id, revision } = (await host.own("House"))!;
    const page = await house(host);
    await write(page, "chief", "Typed.");
    await press(button(page, "Rename"));
    expect(nameField(page)?.value).toBe("House");
    await answerName(page, "Berlin", "Rename");
    expect(host.sent("ruleSetSave").map(({ call }) => call)).toEqual([{ call: "ruleSetSave", id, expected_revision: revision, name: "Berlin", rules: MINE }]);
    expect(pickedName(page)).toBe("Berlin");
    expect(foot(page)).toBe("Renamed to Berlin. ");
    expect(edited(page)).toEqual(["chief"]);
    await press(button(page, "Save"));
    expect(textOf((await host.own("Berlin"))!.rules, "chief")).toBe("Typed.");
  });

  it("deletes a set once that is confirmed, naming what is not saved of it", async () => {
    const host = await makeHost({ house: MINE, pantry: MINE });
    const { id, revision } = (await host.own("House"))!;
    const page = await house(host);
    await press(button(page, "Delete"));
    expect(leave(page)?.getAttribute("role")).toBe("alert");
    expect(leave(page)?.textContent).toContain("Delete House? This cannot be undone. Threads that have a copy keep it.");
    // The safe answer has the focus, and gives it back.
    expect(document.activeElement).toBe(button(page, "Cancel"));
    await press(button(page, "Cancel"));
    expect(leave(page)).toBeNull();
    expect(document.activeElement).toBe(button(page, "Delete"));
    expect(host.sent("ruleSetDelete")).toEqual([]);

    await write(page, "chief", "Typed.");
    await press(button(page, "Delete"));
    expect(leave(page)?.textContent).toContain("Delete House, with 1 block edited and not saved?");
    await press(button(page, "Delete rule set"));
    expect(host.sent("ruleSetDelete").map(({ call }) => call)).toEqual([{ call: "ruleSetDelete", id, expected_revision: revision }]);
    expect(offers(setPick(page))).toEqual([["Built in", "Software engineering", "Marketing"]]);
    expect(pickedName(page)).toBe("Software engineering");
    expect(edited(page)).toEqual([]);
    // Delete went with the set: the focus is on the sets that are left.
    expect(document.activeElement).toBe(setPick(page));
    expect(await host.rules("pantry")).toEqual(MINE);
  });

  it("keeps the edits when another window saved the set first, and puts them over the newer rules at a reload", async () => {
    const host = await makeHost({ house: MINE });
    const page = await house(host);
    await write(page, "all", "Edited here.");
    await host.putSet("House", { all: "Changed there.", roles: [{ role: "tester", text: "New there." }] });

    await press(button(page, "Save"));
    expect(alertIn(page, ".settings-foot-status")).toBe(`Not saved: ${SET_CHANGED_SINCE}`);
    expect(edited(page)).toEqual(["all"]);
    expect((await host.own("House"))?.rules.all).toBe("Changed there.");
    await press(button(page, "Reload and keep my edits"));
    expect(foot(page)).toBe("Read the newer rules. Your 1 edited block is kept over them, not saved yet. All roles changed there too: Save replaces that text, Revert shows it.");
    await press(button(page, "Save"));
    expect((await host.own("House"))?.rules).toEqual({ all: "Edited here.", roles: [{ role: "tester", text: "New there." }] });
  });

  it.each(["Rename", "Delete"])("says why a set changed elsewhere is not touched by %s, until it is read again", async (words) => {
    const host = await makeHost({ house: MINE });
    const page = await house(host);
    await host.putSet("House", marketing);
    await press(button(page, words));
    if (words === "Rename") {
      await answerName(page, "Berlin", "Rename");
      expect(alertIn(page, '[aria-labelledby="field-title"]')).toBe(SET_CHANGED_SINCE);
      await press(button(page, "Cancel"));
    } else {
      await press(button(page, "Delete rule set"));
    }
    expect(alertIn(page, ".settings-foot-status")).toBe(`Not ${words.toLowerCase()}d: ${SET_CHANGED_SINCE}`);
    expect((await host.own("House"))?.rules).toEqual(marketing);

    await press(button(page, "Reload"));
    expect(foot(page)).toBe("Read the newer rules. You have no edits over them.");
    expect(editor(page)?.value).toBe(marketing.all);
    await press(button(page, "Delete"));
    await press(button(page, "Delete rule set"));
    expect(await host.own("House")).toBeUndefined();
  });

  it("keeps the edits of a set deleted elsewhere, and makes it again at a save", async () => {
    const host = await makeHost({ house: MINE });
    const page = await house(host);
    await write(page, "chief", "Typed.");
    await host.dropSet("House");
    await press(button(page, "Save"));
    expect(alertIn(page, ".settings-foot-status")).toBe(`Not saved: ${SET_GONE}`);
    await press(button(page, "Reload and keep my edits"));
    expect(alertIn(page, ".settings-foot-status")).toBe("House was deleted since you opened it. Save makes it again, with your edits.");
    expect(pickedName(page)).toBe("House (deleted)");
    expect(edited(page)).toEqual(["chief"]);
    expect(["Delete", "Rename", "Duplicate"].map((words) => button(page, words)?.disabled)).toEqual([true, true, true]);

    await press(button(page, "Save"));
    expect(host.sent("ruleSetSave").at(-1)?.call).toMatchObject({ id: null, expected_revision: null, name: "House" });
    expect(textOf((await host.own("House"))!.rules, "chief")).toBe("Typed.");
    expect(pickedName(page)).toBe("House");
  });

  it("shows no set that was deleted elsewhere, once it is known and nothing is typed over it", async () => {
    const host = await makeHost({ house: MINE });
    const page = await house(host);
    await host.dropSet("House");
    await press(button(page, "Delete"));
    await press(button(page, "Delete rule set"));
    expect(alertIn(page, ".settings-foot-status")).toBe(`Not deleted: ${SET_GONE}`);
    await press(button(page, "Delete"));
    expect(leave(page)?.textContent).toContain("Delete House?");
    await press(button(page, "Reload"));
    expect(foot(page)).toBe("House is deleted. Threads that have a copy keep it.");
    expect(pickedName(page)).toBe("Software engineering");
    expect(leave(page)).toBeNull();
  });

  it.each<[string, (page: HTMLElement) => Promise<void>, (page: HTMLElement) => void]>([
    ["another set", (page) => pickSet(page, "Marketing"), (page) => expect(pickedName(page)).toBe("Marketing")],
    ["New", (page) => press(button(page, "New")), (page) => expect(nameField(page)?.value).toBe("")],
    ["Duplicate", (page) => press(button(page, "Duplicate")), (page) => expect(nameField(page)?.value).toBe("House copy")],
  ])("asks before %s would lose edits not saved, and goes there once they are discarded", async (_, go, arrived) => {
    const host = await makeHost({ house: MINE });
    const page = await house(host);
    await write(page, "chief", "Typed.");
    await go(page);
    expect(leave(page)?.textContent).toContain("House has 1 block edited and not saved.");
    expect(pickedName(page)).toBe("House");
    expect(nameField(page)).toBeNull();

    await press(button(page, "Keep editing"));
    expect(leave(page)).toBeNull();
    expect(pickedName(page)).toBe("House");
    expect(editor(page)?.value).toBe("Typed.");

    await go(page);
    await press(button(page, "Discard edits"));
    arrived(page);
    expect(leave(page)).toBeNull();
    expect(edited(page)).toEqual([]);
    expect((await host.own("House"))?.rules).toEqual(MINE);
    expect(host.sent("ruleSetSave")).toEqual([]);
  });

  it.each<[string, (page: HTMLElement) => Promise<void>]>([
    ["Close", (page) => press(button(page, "Close"))],
    ["Esc", async (page) => void (await act(async () => page.querySelector("dialog")?.dispatchEvent(new Event("cancel", { cancelable: true }))))],
    ["a press on the backdrop", async (page) => void (await act(async () => page.querySelector("dialog")?.dispatchEvent(new MouseEvent("mousedown", { bubbles: true }))))],
  ])("asks before %s closes the dialog on edits not saved", async (_, go) => {
    const host = await makeHost({ house: MINE });
    let closed = 0;
    const page = await house(host, { onClose: () => (closed += 1) });
    await write(page, "chief", "Typed.");
    await go(page);
    expect(closed).toBe(0);
    expect(leave(page)?.textContent).toContain("1 block of a rule set is edited and not saved.");
    await press(button(page, "Keep editing"));
    expect(editor(page)?.value).toBe("Typed.");
    await go(page);
    await press(button(page, "Discard and close"));
    expect(closed).toBe(1);
    expect(host.sent("ruleSetSave")).toEqual([]);
  });

  it("lets nothing else be done while a save is on its way", async () => {
    const host = await makeHost({ house: MINE });
    const page = await house(host);
    await write(page, "chief", "Typed.");
    const answer = host.holdNext("ruleSetSave");
    await press(button(page, "Save"));
    expect(setPick(page)?.disabled).toBe(true);
    expect(["Delete", "Rename", "Duplicate", "New", "Discard", "Saving…"].map((words) => button(page, words)?.disabled)).toEqual(Array(6).fill(true));
    expect(editor(page)?.disabled).toBe(true);
    await answer();
    expect(setPick(page)?.disabled).toBe(false);
    expect(foot(page)).toContain("Saved 1 block.");
  });

  it("shows that the sets are being read, and why they could not be, with a way to ask again", async () => {
    const host = await makeHost({ house: MINE });
    const answer = host.holdNext("ruleSetsList");
    host.refuse.set("ruleSetsList", "the ledger is busy");
    const page = await appSettings(host);
    expect(setPick(page)?.disabled).toBe(true);
    expect(["Duplicate", "New"].map((words) => button(page, words)?.disabled)).toEqual([true, true]);
    expect(editor(page)).toBeNull();
    await answer();
    expect(page.querySelector("#settings-panel-rules")?.textContent).toContain("The rule sets could not be read");
    expect(alertIn(page, "#settings-panel-rules")).toBe("the ledger is busy");
    host.refuse.clear();
    await press(button(page, "Try again"));
    expect(pickedName(page)).toBe("Software engineering");
    expect(editor(page)?.value).toBe(software.all);
  });

  it("lets a read answered after the dialog closed do nothing to the one opened next", async () => {
    const host = await makeHost({ house: MINE });
    const late = host.holdNext("ruleSetsList");
    await appSettings(host);
    act(() => root?.unmount());
    document.body.replaceChildren();
    const page = await house(host);
    await write(page, "chief", "Typed.");
    await late();
    expect(pickedName(page)).toBe("House");
    expect(edited(page)).toEqual(["chief"]);
  });
});

describe("Thread settings → Rules", () => {
  it("reads the thread's own rules when first shown, and says when a save reaches its team", async () => {
    const host = await makeHost({ pantry: MINE });
    const page = await mount(<ProjectSettingsDialog bridge={host.bridge} board={FIXTURE_BOARD} onChanged={() => undefined} onClose={() => undefined} />);
    expect([...page.querySelectorAll('[role="tab"]')].map((one) => one.textContent)).toEqual(["Team", "Rules"]);
    expect(host.sent("threadRulesGet")).toEqual([]);
    await press(page.querySelector<HTMLElement>("#thread-settings-tab-rules"));
    expect(host.sent("threadRulesGet")).toEqual([{ thread: "pantry", call: { call: "threadRulesGet" } }]);
    expect(editor(page)?.value).toBe(MINE.all);
    expect(page.querySelector(".rules-reach")?.textContent).toBe(
      "Running Chief, Counsels, and Consensus Coordinator pick up updated rules on their next turn. Running task terminals finish on the rules they started with. Do not store secrets or tokens here.",
    );
  });

  it("saves every block over the revision it read, on this thread alone", async () => {
    const host = await makeHost({ pantry: MINE });
    const revision = await host.revision("pantry");
    const sibling = await host.rules("pantry-reminders");
    const page = await threadSettings(host);
    await write(page, "chief", "Changed.");
    await write(page, "worker", "");
    await press(button(page, "Save"));
    expect(host.sent("threadRulesSet")).toEqual([
      { thread: "pantry", call: { call: "threadRulesSet", expected_revision: revision, all: MINE.all, roles: [{ role: "chief", text: "Changed." }], consensus_coordinator: "" } },
    ]);
    expect(foot(page)).toBe("Saved 2 blocks. Only this thread's rules changed.");
    expect(await host.rules("pantry-reminders")).toEqual(sibling);

    // The next save is made over the revision that one left.
    const next = await host.revision("pantry");
    await write(page, "chief", "Changed again.");
    await press(button(page, "Save"));
    expect(host.sent("threadRulesSet").at(-1)?.call).toMatchObject({ expected_revision: next });
    expect(textOf(await host.rules("pantry"), "chief")).toBe("Changed again.");
  });

  it("names the running members a save reaches, with their next turn", async () => {
    const host = await makeHost({ pantry: MINE });
    const page = await threadSettings(host);
    host.notified.push("pantry/@chief");
    await write(page, "chief", "Changed.");
    await press(button(page, "Save"));
    expect(foot(page)).toBe("Saved 1 block. @chief picks up the updated rules on its next turn.");
    host.notified.push("pantry/@counsel", "pantry/@counsel2");
    await write(page, "all", "Changed too.");
    await press(button(page, "Save"));
    expect(foot(page)).toBe("Saved 1 block. @chief, @counsel and @counsel2 pick up the updated rules on their next turn.");
  });

  it("keeps the edits when another window saved first, and puts them over the newer rules at a reload", async () => {
    const host = await makeHost({ pantry: MINE });
    const page = await threadSettings(host);
    await write(page, "all", "Edited here.");
    await write(page, "chief", "Edited here too.");
    await host.put("pantry", { all: "Changed there.", roles: [{ role: "tester", text: "New there." }] });

    await press(button(page, "Save"));
    expect(page.querySelector('.settings-foot-status [role="alert"]')?.textContent).toBe(`Not saved: ${CHANGED_SINCE}`);
    expect(edited(page)).toEqual(["all", "chief"]);
    expect((await host.rules("pantry")).all).toBe("Changed there.");

    await press(button(page, "Reload and keep my edits"));
    expect(foot(page)).toBe(
      "Read the newer rules. Your 2 edited blocks are kept over them, not saved yet. All roles and Chief changed there too: Save replaces that text, Revert shows it.",
    );
    expect(edited(page)).toEqual(["all", "chief"]);
    await press(entry(page, "tester"));
    expect(editor(page)?.value).toBe("New there.");
    await press(entry(page, "all"));
    expect(editor(page)?.value).toBe("Edited here.");
    await press(button(page, "Revert"));
    expect(editor(page)?.value).toBe("Changed there.");

    await press(button(page, "Save"));
    expect(await host.rules("pantry")).toEqual({ all: "Changed there.", roles: [{ role: "chief", text: "Edited here too." }, { role: "tester", text: "New there." }] });
  });

  it("offers one picker, of every rule set and none, and tells by the text which one the rules are on", async () => {
    const host = await makeHost({ house: MINE, pantry: { ...MINE, roles: MINE.roles.slice(0, 1) } });
    const page = await threadSettings(host);
    expect(offers(setPick(page))).toEqual([["Built in", "Software engineering", "Marketing"], ["Yours", "House"], "No rules"]);
    expect(rulesNow(page)).toBe("House, 1 block changed");
    expect(pickedName(page)).toBe("House");
    expect(page.querySelector(".rules-bar-now")?.textContent).toContain("Copied once. Changes here affect only this thread.");
    expect(["Apply default", "Apply preset"].map((words) => button(page, words))).toEqual([undefined, undefined]);
    expect(says(page)).toBe("Your own rule set. Fills 1 empty block.");
    await pickSet(page, "Marketing");
    expect(says(page)).toContain("Replaces 2 blocks and fills 3 empty blocks.");
    // Looked at, and no more.
    expect(rulesNow(page)).toBe("House, 1 block changed");
    expect(edited(page)).toEqual([]);
    expect(host.sent("threadRulesSet")).toEqual([]);
  });

  it("shows the old text beside the new before any is lost, and Cancel changes nothing", async () => {
    const [first, last] = marketing.all.split("\n");
    const host = await makeHost({ pantry: { ...MINE, all: `Mine.\n${last}` } });
    const page = await threadSettings(host);
    await pickSet(page, "Marketing");
    await press(button(page, "Apply rule set"));

    expect(review(page)?.querySelector("h3")?.textContent).toBe("Apply Marketing?");
    expect(review(page)?.textContent).toContain("nothing is saved until you press Save");
    expect(reviewed(page)).toEqual(["all", "chief", "worker"]);
    // A line both hold is not marked as changed.
    expect(change(page, "all")).toEqual(["Replaces", ["Now", "*Mine.", last], ["Marketing", `*${first}`, last]]);
    expect(change(page, "worker")[1]).toEqual(["Now", "*Mine for workers."]);
    expect(review(page)?.querySelector(".rules-review-fills")?.textContent).toBe("Also fills 2 empty blocks: Reviewer and Image designer.");
    // The safe answer has the focus, and the editor is out of reach meanwhile.
    expect(document.activeElement).toBe(button(page, "Cancel"));
    expect(editor(page)?.closest("[hidden]")).not.toBeNull();

    await press(button(page, "Cancel"));
    expect(review(page)).toBeNull();
    expect(edited(page)).toEqual([]);
    expect(document.activeElement).toBe(button(page, "Apply rule set"));
    expect(host.sent("threadRulesSet")).toEqual([]);
  });

  it("puts a confirmed set in the drafts alone, each block to be reverted, and saves it by the one Save", async () => {
    const host = await makeHost({ pantry: MINE });
    const sibling = await host.rules("pantry-reminders");
    const page = await threadSettings(host);
    await pickSet(page, "Marketing");
    await press(button(page, "Apply rule set"));
    await press(button(page, "Apply as drafts"));

    expect(review(page)).toBeNull();
    expect(edited(page)).toEqual(["all", "chief", "worker", "reviewer", "designer"]);
    expect(rulesNow(page)).toBe("Marketing");
    expect(says(page)).toBe("Applied Marketing as drafts. Look through the edited blocks, then Save.");
    expect(foot(page)).toBe("5 blocks edited, not saved yet.");
    expect(host.sent("threadRulesSet")).toEqual([]);
    expect(await host.rules("pantry")).toEqual(MINE);

    await press(entry(page, "chief"));
    await press(button(page, "Revert"));
    expect(editor(page)?.value).toBe("Mine for the Chief.");
    expect(rulesNow(page)).toBe("Marketing, 1 block changed");
    await press(button(page, "Save"));
    expect(host.sent("threadRulesSet")).toHaveLength(1);
    expect(await host.rules("pantry")).toEqual(rulesFrom({ ...rulesByKey(marketing), chief: "Mine for the Chief." }));
    expect(await host.rules("pantry-reminders")).toEqual(sibling);
  });

  it("clears by a set what it has no text for, the Consensus Coordinator's block too, and shows that first", async () => {
    const host = await makeHost({ pantry: { ...software, roles: [...software.roles, { role: "worker", text: "Mine." }], consensusCoordinator: "Count." } });
    const page = await threadSettings(host);
    expect(rulesNow(page)).toBe("Software engineering, 2 blocks changed");
    await write(page, "tester", "Typed just now.");
    await press(button(page, "Apply rule set"));
    expect(change(page, "consensusCoordinator")).toEqual(["Clears", ["Now", "*Count."], ["Software engineering"]]);
    expect(change(page, "worker")).toEqual(["Clears", ["Now", "*Mine."], ["Software engineering"]]);
    expect(review(page)?.textContent).toContain("Empty: the block is cleared.");
    expect(change(page, "tester")).toEqual(["Replaces", ["Now, your unsaved edit", "*Typed just now."], ["Software engineering", `*${textOf(software, "tester")}`]]);
    await press(button(page, "Apply as drafts"));
    // Tester is back to what is saved: only the cleared blocks are left to save.
    expect(edited(page)).toEqual(["consensusCoordinator", "worker"]);
    await press(button(page, "Save"));
    expect(host.sent("threadRulesSet").at(-1)?.call).toMatchObject({ consensus_coordinator: "" });
    expect(await host.rules("pantry")).toEqual(software);
  });

  it("clears every block by No rules, after the same review", async () => {
    const host = await makeHost({ pantry: MINE });
    const page = await threadSettings(host);
    await pickSet(page, "No rules");
    expect(says(page)).toContain("Clears 3 blocks.");
    await press(button(page, "Apply rule set"));
    expect(review(page)?.querySelector("h3")?.textContent).toBe("Apply No rules?");
    expect(reviewed(page)).toEqual(["all", "chief", "worker"]);
    await press(button(page, "Apply as drafts"));
    expect(rulesNow(page)).toBe("No rules");
    await press(button(page, "Save"));
    expect(await host.rules("pantry")).toEqual(NONE);
  });

  it("fills empty blocks at one press, as nothing is lost by it, and then has nothing more to apply", async () => {
    const host = await makeHost({ pantry: NONE });
    const page = await threadSettings(host);
    expect(rulesNow(page)).toBe("No rules");
    await press(button(page, "Apply rule set"));
    expect(review(page)).toBeNull();
    expect(edited(page)).toHaveLength(5);
    expect(rulesNow(page)).toBe("Software engineering");
    expect(button(page, "Apply rule set")?.disabled).toBe(true);
    expect(host.sent("threadRulesSet")).toEqual([]);
    await press(button(page, "Discard"));
    expect(edited(page)).toEqual([]);
    expect(rulesNow(page)).toBe("No rules");
  });

  it("is edited and saved all the same where the rule sets cannot be read, and says why there is none to apply", async () => {
    const host = await makeHost({ pantry: MINE });
    host.refuse.set("ruleSetsList", "the ledger is busy");
    const page = await threadSettings(host);
    expect(alertIn(page, ".rules-bar-state")).toBe("The rule sets could not be read: the ledger is busy");
    expect(rulesNow(page)).toBe("3 filled blocks");
    expect(setPick(page)?.disabled).toBe(true);
    expect(button(page, "Apply rule set")?.disabled).toBe(true);
    await write(page, "chief", "Typed.");
    await press(button(page, "Save"));
    expect(textOf(await host.rules("pantry"), "chief")).toBe("Typed.");

    host.refuse.clear();
    await press(button(page, "Try again"));
    expect(alertIn(page, ".rules-bar-state")).toBeUndefined();
    expect(setPick(page)?.disabled).toBe(false);
  });

  it("leaves what was typed meanwhile as it is when the rule sets are read late", async () => {
    const host = await makeHost({ pantry: MINE });
    const late = host.holdNext("ruleSetsList");
    const page = await threadSettings(host);
    expect(setPick(page)?.disabled).toBe(true);
    await write(page, "chief", "Typed since.");
    await late();
    expect(setPick(page)?.disabled).toBe(false);
    expect(review(page)).toBeNull();
    expect(edited(page)).toEqual(["chief"]);
    expect(editor(page)?.value).toBe("Typed since.");
  });

  it("asks before the dialog closes on edits not saved, and keeps them through a look at the team", async () => {
    const host = await makeHost({ pantry: MINE });
    let closed = 0;
    const page = await threadSettings(host, { onClose: () => (closed += 1) });
    await write(page, "chief", "Typed.");
    await press(page.querySelector<HTMLElement>("#thread-settings-tab-team"));
    expect(page.querySelector("#thread-settings-tab-rules")?.textContent).toBe("Rules1 unsaved");
    await press(button(page, "Close"));
    expect(closed).toBe(0);
    await press(button(page, "Keep editing"));
    expect(page.querySelector("#thread-settings-tab-rules")?.getAttribute("aria-selected")).toBe("true");
    expect(editor(page)?.value).toBe("Typed.");
    await press(button(page, "Close"));
    await press(button(page, "Discard and close"));
    expect(closed).toBe(1);
    expect(host.sent("threadRulesSet")).toEqual([]);
  });

  it("asks the same before Remove thread takes the dialog's place, and removes at once with nothing unsaved", async () => {
    const host = await makeHost({ pantry: MINE });
    let removing = 0;
    const page = await threadSettings(host, { onRemove: () => (removing += 1) });
    await write(page, "chief", "Typed.");
    await press(button(page, "Remove thread…"));
    expect(removing).toBe(0);
    expect(page.querySelector('.settings-leave[role="alert"]')?.textContent).toContain("edited and not saved");
    await press(button(page, "Keep editing"));
    expect(editor(page)?.value).toBe("Typed.");
    expect(edited(page)).toEqual(["chief"]);

    await press(button(page, "Discard"));
    await press(button(page, "Remove thread…"));
    expect(removing).toBe(1);
  });
});

const pick = (page: ParentNode) => page.querySelector<HTMLSelectElement>('select[name="rules"]');
const about = (page: ParentNode) => page.querySelector(".rules-picker-row .dialog-help")?.textContent;
/** What each pick but a source's sends: the whole set, or none. */
const EVERY_PICK: Array<[string, GlobalRules]> = [["software", software], ["marketing", marketing], ["none", NONE]];

describe("New project: the rules it begins with", () => {
  async function newProject(host: Host): Promise<HTMLElement> {
    const page = await mount(<NewProjectDialog bridge={host.bridge} onStarted={() => undefined} onClose={() => undefined} />);
    await set(page.querySelector('input[name="directory"]'), "/work/trial");
    await set(page.querySelector('select[aria-label="Harness for the Chief"]'), "pi");
    return page;
  }
  const start = async (host: Host, page: HTMLElement) => {
    await press(button(page, "Start project"));
    expect(host.sent("projectStart")).toHaveLength(1);
    return host.sent("projectStart")[0]?.call as Extract<BoardCall, { call: "projectStart" }>;
  };

  it("are Software engineering unless another is picked, seen to be so and sent as such", async () => {
    const host = await makeHost({ house: MINE });
    const page = await newProject(host);
    expect(offers(pick(page))).toEqual([["Built in", "Software engineering", "Marketing"], ["Yours", "House"], "No rules"]);
    expect(pick(page)?.selectedOptions[0]?.textContent).toBe("Software engineering");
    expect(about(page)).toBe(OFFERED_SETS[0].about);
    // A start that names no rules makes a thread with none, so what is shown is always sent.
    expect((await start(host, page)).rules).toEqual(software);
    expect(await host.rules("trial")).toEqual(software);
  });

  it.each(EVERY_PICK)("are %s where that is picked", async (value, rules) => {
    const host = await makeHost();
    const page = await newProject(host);
    await set(pick(page), value);
    expect((await start(host, page)).rules).toEqual(rules);
    expect(await host.rules("trial")).toEqual(rules);
  });

  it("may be a set of the person's own, copied as it is", async () => {
    const house = { ...MINE, consensusCoordinator: "Count." };
    const host = await makeHost({ house });
    const page = await newProject(host);
    await set(pick(page), (await host.own("House"))!.id);
    expect(about(page)).toBe("Your own rule set, as in App settings → Rules.");
    expect((await start(host, page)).rules).toEqual(house);
  });

  it("may be read and edited before the start, each pick keeping its own edits", async () => {
    const host = await makeHost();
    const page = await newProject(host);
    const toggle = button(page, "View & edit");
    expect(toggle?.getAttribute("aria-expanded")).toBe("false");
    expect(editor(page)).toBeNull();
    await press(toggle);
    expect(button(page, "Hide rules")?.getAttribute("aria-expanded")).toBe("true");
    expect(editor(page)?.value).toBe(software.all);

    await set(pick(page), "marketing");
    await write(page, "chief", "Mine for this one.");
    expect(about(page)).toContain("1 block edited for this thread.");
    await set(pick(page), "software");
    expect(edited(page)).toEqual([]);
    await set(pick(page), "marketing");
    expect(edited(page)).toEqual(["chief"]);
    await press(button(page, "Hide rules"));

    expect((await start(host, page)).rules).toEqual(rulesFrom({ ...rulesByKey(marketing), chief: "Mine for this one." }));
    // For this thread alone: no rule set is written.
    expect(host.sent("ruleSetSave")).toEqual([]);
  });

  it("are not sent where a block is too large, and say which with the editor folded", async () => {
    const host = await makeHost();
    const page = await newProject(host);
    await press(button(page, "View & edit"));
    await write(page, "worker", "x".repeat(2501));
    await press(button(page, "Hide rules"));
    expect(button(page, "Start project")?.disabled).toBe(true);
    // A press away from the editor.
    expect(page.querySelector(".rules-over-list")?.textContent).toBe("Over the limit: Worker. Trim this block to fit before starting.");
    await press([...page.querySelectorAll<HTMLButtonElement>(".rules-over-list button")][0]);
    expect(editor(page)?.getAttribute("aria-label")).toBe("Rules for Worker");
    await set(editor(page), "");
    expect((await start(host, page)).rules).toEqual(software);
  });

  it("hold the start back until the rule sets are read, and are Software engineering then", async () => {
    const host = await makeHost();
    const late = host.holdNext("ruleSetsList");
    const page = await newProject(host);
    expect(pick(page)?.selectedOptions[0]?.textContent).toBe("Reading…");
    expect(button(page, "Start project")?.disabled).toBe(true);
    await late();
    expect(pick(page)?.value).toBe("software");
    expect((await start(host, page)).rules).toEqual(software);
  });

  it("stay what was picked meanwhile when the rule sets are read late", async () => {
    const host = await makeHost();
    const late = host.holdNext("ruleSetsList");
    const page = await newProject(host);
    await set(pick(page), "none");
    await press(button(page, "View & edit"));
    await write(page, "chief", "Typed meanwhile.");
    await late();
    expect(pick(page)?.value).toBe("none");
    expect(editor(page)?.value).toBe("Typed meanwhile.");
    expect((await start(host, page)).rules).toEqual({ all: "", roles: [{ role: "chief", text: "Typed meanwhile." }] });
  });

  it("say why the rule sets could not be read, once, and may be none all the same", async () => {
    const host = await makeHost();
    host.refuse.set("ruleSetsList", "the ledger is busy");
    const page = await newProject(host);
    expect(alertIn(page, ".rules-picker")).toBe("The rule sets could not be read: the ledger is busy");
    expect(button(page, "Start project")?.disabled).toBe(true);
    // The open editor says it in its own place, not beside.
    await press(button(page, "View & edit"));
    expect(page.querySelectorAll('.rules-picker [role="alert"]')).toHaveLength(1);
    await press(button(page, "Hide rules"));

    await set(pick(page), "none");
    expect((await start(host, page)).rules).toEqual(NONE);
  });

  it("are Software engineering once the rule sets are read at a second try", async () => {
    const host = await makeHost();
    host.refuse.set("ruleSetsList", "the ledger is busy");
    const page = await newProject(host);
    host.refuse.clear();
    await press(button(page, "Try again"));
    expect(alertIn(page, ".rules-picker")).toBeUndefined();
    expect((await start(host, page)).rules).toEqual(software);
  });
});

describe("New thread: the rules it begins with", () => {
  async function newThread(host: Host, mode: "new" | "fork" = "new"): Promise<HTMLElement> {
    const sources = (await host.projects()).filter((one) => one.workspace?.name === "pantry");
    const page = await mount(<ThreadDialog bridge={host.bridge} mode={mode} source={sources[0]!} sources={sources} onStarted={() => undefined} onClose={() => undefined} />);
    await set(page.querySelector('input[name="name"]'), "trial");
    return page;
  }
  const start = async (host: Host, page: HTMLElement, words = "Start thread") => {
    await press(button(page, words));
    expect(host.sent("projectThreadStart")).toHaveLength(1);
    return host.sent("projectThreadStart")[0]?.call as Extract<BoardCall, { call: "projectThreadStart" }>;
  };

  it("are its source's unless others are picked, copied by the host itself", async () => {
    const pantry = rulesFrom({ ...rulesByKey(marketing), chief: "Custom chief." });
    const host = await makeHost({ house: MINE, pantry });
    const page = await newThread(host);
    expect(offers(pick(page))).toEqual(["Same as Main", ["Built in", "Software engineering", "Marketing"], ["Yours", "House"], "No rules"]);
    expect(pick(page)?.selectedOptions[0]?.textContent).toBe("Same as Main");
    expect(about(page)).toBe("Copies the rules of Main: Marketing, 1 block changed.");
    // Changed since the dialog read them: it is the rules as they are at the start that count.
    const since = rulesFrom({ ...rulesByKey(pantry), chief: "Changed since." });
    await host.put("pantry", since);
    expect("rules" in (await start(host, page))).toBe(false);
    expect(await host.rules("pantry-trial")).toEqual(since);
  });

  it("follow the source picked, though the one before is read later", async () => {
    const host = await makeHost({ pantry: MINE });
    const late = host.holdNext("threadRulesGet");
    const page = await newThread(host);
    await set(page.querySelector('select[name="source"]'), "pantry-reminders");
    await late();
    expect(pick(page)?.selectedOptions[0]?.textContent).toBe("Same as reminders");
    expect(about(page)).toBe("Copies the rules of reminders: Software engineering.");
    await press(button(page, "View & edit"));
    expect(editor(page)?.value).toBe(software.all);
    expect("rules" in (await start(host, page))).toBe(false);
    expect(host.sent("projectThreadStart")[0]?.thread).toBe("pantry-reminders");
    expect(await host.rules("pantry-trial")).toEqual(software);
  });

  it("show the rules of the source picked, never those read of the one before", async () => {
    const host = await makeHost({ pantry: MINE });
    const page = await newThread(host);
    expect(about(page)).toBe("Copies the rules of Main: Custom.");
    const late = host.holdNext("threadRulesGet");
    await set(page.querySelector('select[name="source"]'), "pantry-reminders");
    expect(about(page)).toBe("Copies the rules of reminders.");
    await late();
    expect(about(page)).toBe("Copies the rules of reminders: Software engineering.");
  });

  it.each(EVERY_PICK)("are %s where that is picked", async (value, rules) => {
    const host = await makeHost({ pantry: MINE });
    const page = await newThread(host);
    await set(pick(page), value);
    expect((await start(host, page)).rules).toEqual(rules);
    expect(await host.rules("pantry-trial")).toEqual(rules);
  });

  it("may be edited for the new thread, its source left as it is", async () => {
    const host = await makeHost({ pantry: MINE });
    const page = await newThread(host);
    await press(button(page, "View & edit"));
    expect(editor(page)?.value).toBe(MINE.all);
    await write(page, "worker", "");
    expect((await start(host, page)).rules).toEqual({ all: MINE.all, roles: [{ role: "chief", text: "Mine for the Chief." }] });
    expect(await host.rules("pantry")).toEqual(MINE);
  });

  it("start as their source's though those cannot be read here, where they are only shown to be edited", async () => {
    const host = await makeHost({ pantry: MINE });
    host.refuse.set("threadRulesGet", "the ledger is busy");
    const page = await newThread(host);
    expect(about(page)).toBe("Copies the rules of Main.");
    await press(button(page, "View & edit"));
    expect(page.querySelector(".rules-picker")?.textContent).toContain("The rules of Main could not be read");
    expect("rules" in (await start(host, page))).toBe(false);
    host.refuse.clear();
    expect(await host.rules("pantry-trial")).toEqual(MINE);
  });

  it("are not asked for in a fork, which says it copies its source's and sends none", async () => {
    const host = await makeHost({ pantry: MINE });
    const page = await newThread(host, "fork");
    expect(pick(page)).toBeNull();
    expect(host.sent("ruleSetsList")).toEqual([]);
    expect(page.querySelector(".project-thread-summary")?.textContent).toContain("Copies team, routines and rules from Main, and shares memory and specs with it.");
    expect("rules" in (await start(host, page, "Fork thread"))).toBe(false);
    expect(await host.rules("pantry-trial")).toEqual(MINE);
  });
});
