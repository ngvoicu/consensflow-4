// @vitest-environment jsdom
// Rules where a person meets them: the Default rules (App settings), a thread's own (Thread
// settings), and the pick for a project or thread about to be started. All on the preview's host,
// which keeps rules by thread and refuses a late save as the real one does.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { GlobalRules } from "../bindings/GlobalRules";
import type { GlobalRulesView } from "../bindings/GlobalRulesView";
import type { HostResponse } from "../bindings/HostResponse";
import type { ProjectView } from "../bindings/ProjectView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import { fixtureLink } from "../host/fixture";
import { FIXTURE_BOARD } from "../host/fixtureBoard";
import { AppSettingsDialog } from "./dialogs/AppSettingsDialog";
import { NewProjectDialog } from "./dialogs/NewProjectDialog";
import { ProjectSettingsDialog } from "./dialogs/ProjectSettingsDialog";
import { ThreadDialog } from "./dialogs/ThreadDialog";
import { noRules, RULE_PRESETS, type RuleKey, rulesByKey, rulesFrom } from "./globalRules";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};

const [software, marketing] = RULE_PRESETS.map((one) => rulesFrom({ ...noRules(), ...one.rules })) as [GlobalRules, GlobalRules];
const textOf = (rules: GlobalRules, key: RuleKey) => rulesByKey(rules)[key];
const NONE: GlobalRules = { all: "", roles: [] };
/** Text in three blocks: Marketing replaces them all, Software engineering clears Worker's. */
const MINE: GlobalRules = { all: "Mine for all.\nKept nowhere.", roles: [{ role: "chief", text: "Mine for the Chief." }, { role: "worker", text: "Mine for workers." }] };
const CHANGED_SINCE = "this thread's rules were changed since you opened them: open them again, then save";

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
async function makeHost(rules: { defaults?: GlobalRules; pantry?: GlobalRules } = {}) {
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
      return told.kind === "board" && told.reply.reply === "globalRules" ? { ...told, reply: { ...told.reply, notified: [...notified] } } : told;
    },
  };
  const read = async (thread: string | null): Promise<GlobalRulesView> => {
    const answer = await ask(link, thread, { call: thread === null ? "globalRulesGet" : "threadRulesGet" });
    if (!answer.ok || answer.reply.reply !== "globalRules") throw new Error(JSON.stringify(answer));
    return answer.reply.settings;
  };
  /** Puts these rules on a thread, as another window would: what it had is written over. */
  const put = async (thread: string, { all, roles, consensusCoordinator = "" }: GlobalRules) => {
    const { revision = null } = await read(thread);
    await ask(link, thread, { call: "threadRulesSet", expected_revision: revision, all, roles, consensus_coordinator: consensusCoordinator });
  };
  if (rules.defaults) {
    const { all, consensusCoordinator, ...blocks } = rulesByKey(rules.defaults);
    const roles = Object.entries(blocks).map(([role, text]) => ({ role: role as Exclude<RuleKey, "all" | "consensusCoordinator">, text }));
    await ask(link, null, { call: "globalRulesSet", all, roles, consensus_coordinator: consensusCoordinator });
  }
  if (rules.pantry) await put("pantry", rules.pantry);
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
    projects,
    rules: async (thread: string | null) => (await read(thread)).rules,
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
const rulesNow = (page: ParentNode) => page.querySelector(".rules-presets-now strong")?.textContent;
const says = (page: ParentNode) => page.querySelector(".rules-presets-state")?.textContent?.trim();
const foot = (page: ParentNode) => page.querySelector(".settings-foot-status")?.textContent;
const review = (page: ParentNode) => page.querySelector<HTMLElement>(".rules-review");
const presetPick = (page: ParentNode) => page.querySelector<HTMLSelectElement>('select[aria-label="Preset"]');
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

const appSettings = (host: Host) => mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" onClose={() => undefined} />);
async function threadSettings(host: Host, over: { onClose?: () => void; onRemove?: () => void } = {}): Promise<HTMLElement> {
  const page = await mount(<ProjectSettingsDialog bridge={host.bridge} board={FIXTURE_BOARD} onChanged={() => undefined} onClose={() => undefined} {...over} />);
  await press(page.querySelector<HTMLElement>("#thread-settings-tab-rules"));
  return page;
}

describe("App settings → Default rules", () => {
  it("is a template for new threads, and says nothing of telling anyone", async () => {
    const page = await appSettings(await makeHost());
    expect(page.querySelector("#settings-tab-rules")?.textContent).toBe("Default rules");
    expect(page.querySelector(".rules-reach")?.textContent).toBe(
      "A template: new threads begin with a copy of it. Threads you already have keep their rules until you apply the default rules and save, in their Thread settings → Rules.",
    );
    expect(page.querySelector(".rules-editor-about .dialog-help")?.textContent).toContain("every team member in new threads");
    expect(page.textContent).not.toMatch(/global rules|every project|re-read/i);
    // Warned of once, in the head over every section.
    expect(page.textContent?.match(/Do not store secrets/g)).toHaveLength(1);
    // It is the template itself: there is no default to put over it.
    expect(button(page, "Apply default")).toBeUndefined();
  });

  it("offers both presets, says what each would do, and tells the rules' name by their text", async () => {
    const host = await makeHost({ defaults: MINE });
    const page = await appSettings(host);
    expect([...presetPick(page)!.options].map((one) => one.textContent)).toEqual(["Software engineering", "Marketing"]);
    expect(rulesNow(page)).toBe("Custom");
    expect(says(page)).toContain("Replaces 2 blocks, clears 1 block and fills 7 empty blocks.");
    await set(presetPick(page), "marketing");
    expect(says(page)).toContain("Replaces 3 blocks and fills 7 empty blocks.");
    // Looked at, and no more.
    expect(edited(page)).toEqual([]);
    expect(host.sent("globalRulesSet")).toEqual([]);
  });

  it("shows the old text beside the new before any is lost, and Cancel changes nothing", async () => {
    const lines = textOf(marketing, "all").split("\n");
    const last = lines.at(-1)!;
    const host = await makeHost({ defaults: { ...MINE, all: `Mine.\n${last}` } });
    const page = await appSettings(host);
    await set(presetPick(page), "marketing");
    await press(button(page, "Apply preset"));

    expect(review(page)?.querySelector("h3")?.textContent).toBe("Apply Marketing?");
    expect(review(page)?.textContent).toContain("nothing is saved until you press Save");
    expect(reviewed(page)).toEqual(["all", "chief", "worker"]);
    // A line both hold is not marked as changed.
    expect(change(page, "all")).toEqual(["Replaces", ["Now", "*Mine.", last], ["Marketing", ...lines.slice(0, -1).map((line) => `*${line}`), last]]);
    expect(change(page, "worker")[1]).toEqual(["Now", "*Mine for workers."]);
    expect(review(page)?.querySelector(".rules-review-fills")?.textContent).toBe(
      "Also fills 7 empty blocks: Counsel, Frontend, Architect / Advisor, Reviewer, Tester, Image designer and Video designer.",
    );
    // The safe answer has the focus, and the editor is out of reach meanwhile.
    expect(document.activeElement).toBe(button(page, "Cancel"));
    expect(editor(page)?.closest("[hidden]")).not.toBeNull();

    await press(button(page, "Cancel"));
    expect(review(page)).toBeNull();
    expect(edited(page)).toEqual([]);
    expect(document.activeElement).toBe(button(page, "Apply preset"));
    expect(host.sent("globalRulesSet")).toEqual([]);
  });

  it("puts a confirmed preset in the drafts alone, each block to be reverted, and saves it by the one Save", async () => {
    const host = await makeHost({ defaults: MINE });
    const page = await appSettings(host);
    await set(presetPick(page), "marketing");
    await press(button(page, "Apply preset"));
    await press(button(page, "Apply as drafts"));

    expect(review(page)).toBeNull();
    expect(edited(page)).toHaveLength(10);
    expect(rulesNow(page)).toBe("Marketing");
    expect(says(page)).toBe("Applied Marketing as drafts. Look through the edited blocks, then Save.");
    expect(foot(page)).toBe("10 blocks edited, not saved yet.");
    expect(host.sent("globalRulesSet")).toEqual([]);
    expect(await host.rules(null)).toEqual(MINE);

    await press(entry(page, "chief"));
    await press(button(page, "Revert"));
    expect(editor(page)?.value).toBe("Mine for the Chief.");
    expect(rulesNow(page)).toBe("Marketing, 1 block changed");
    await press(button(page, "Save"));
    expect(host.sent("globalRulesSet")).toHaveLength(1);
    const now = await host.rules(null);
    expect(textOf(now, "chief")).toBe("Mine for the Chief.");
    expect(rulesFrom({ ...rulesByKey(now), chief: textOf(marketing, "chief") })).toEqual(marketing);
    expect(foot(page)).toBe("Saved 9 blocks. New threads begin with these rules. Existing threads keep theirs.");
    expect(await host.rules("pantry")).not.toEqual(now);
  });

  it("asks before it clears a block, and before it writes over an edit not saved", async () => {
    const host = await makeHost({ defaults: { all: textOf(software, "all"), roles: [...software.roles, { role: "worker", text: "Mine." }] } });
    const page = await appSettings(host);
    expect(rulesNow(page)).toBe("Software engineering, 1 block changed");
    await write(page, "tester", "Typed just now.");
    await press(button(page, "Apply preset"));
    expect(change(page, "worker")).toEqual(["Clears", ["Now", "*Mine."], ["Software engineering"]]);
    expect(review(page)?.textContent).toContain("Empty: the block is cleared.");
    expect(change(page, "tester")).toEqual(["Replaces", ["Now, your unsaved edit", "*Typed just now."], ["Software engineering", `*${textOf(software, "tester")}`]]);
    await press(button(page, "Apply as drafts"));
    // Tester is back to what is saved: only the cleared block is left to save.
    expect(edited(page)).toEqual(["worker"]);
    await press(button(page, "Save"));
    expect(host.sent("globalRulesSet").map(({ call }) => call)).toEqual([{ call: "globalRulesSet", roles: [{ role: "worker", text: "" }] }]);
    expect(await host.rules(null)).toEqual(software);
  });

  it("fills empty blocks at one press, as nothing is lost by it, and then has nothing more to apply", async () => {
    const host = await makeHost({ defaults: NONE });
    const page = await appSettings(host);
    expect(rulesNow(page)).toBe("No rules");
    await press(button(page, "Apply preset"));
    expect(review(page)).toBeNull();
    expect(edited(page)).toHaveLength(9);
    expect(rulesNow(page)).toBe("Software engineering");
    expect(button(page, "Apply preset")?.disabled).toBe(true);
    expect(host.sent("globalRulesSet")).toEqual([]);
    await press(button(page, "Discard"));
    expect(edited(page)).toEqual([]);
    expect(rulesNow(page)).toBe("No rules");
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
    expect(host.sent("globalRulesGet")).toEqual([]);
    expect(editor(page)?.value).toBe(MINE.all);
    expect(page.querySelector(".rules-reach")?.textContent).toBe(
      "Running Chief, Counsels, and Consensus Coordinator pick up updated rules on their next turn. Running task terminals finish on the rules they started with. Do not store secrets or tokens here.",
    );
  });

  it("saves every block over the revision it read, on this thread alone", async () => {
    const host = await makeHost({ pantry: MINE });
    const revision = await host.revision("pantry");
    const sibling = await host.rules("pantry-reminders");
    const defaults = await host.rules(null);
    const page = await threadSettings(host);
    await write(page, "chief", "Changed.");
    await write(page, "worker", "");
    await press(button(page, "Save"));
    expect(host.sent("threadRulesSet")).toEqual([
      { thread: "pantry", call: { call: "threadRulesSet", expected_revision: revision, all: MINE.all, roles: [{ role: "chief", text: "Changed." }], consensus_coordinator: "" } },
    ]);
    expect(foot(page)).toBe("Saved 2 blocks. Only this thread's rules changed.");
    expect(await host.rules("pantry-reminders")).toEqual(sibling);
    expect(await host.rules(null)).toEqual(defaults);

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

  it("puts the Default rules over the thread's by the same review, as they are at the press", async () => {
    const host = await makeHost({ defaults: software, pantry: { ...software, roles: [...software.roles, { role: "worker", text: "Mine." }], consensusCoordinator: "Count." } });
    const page = await threadSettings(host);
    await press(button(page, "Apply default"));
    expect(review(page)?.querySelector("h3")?.textContent).toBe("Apply Default rules?");
    // Unlike the preset, the Default rules say something of every block: what they leave empty is cleared.
    expect(reviewed(page)).toEqual(["consensusCoordinator", "worker"]);
    await press(button(page, "Apply as drafts"));
    expect(says(page)).toBe("Applied Default rules as drafts. Look through the edited blocks, then Save.");
    expect(host.sent("threadRulesSet")).toEqual([]);
    await press(button(page, "Save"));
    expect(await host.rules("pantry")).toEqual(software);

    await press(button(page, "Apply default"));
    expect(review(page)).toBeNull();
    expect(says(page)).toBe("This thread's rules match the Default rules.");
  });

  it("says why the Default rules could not be applied, and changes nothing", async () => {
    const host = await makeHost({ pantry: MINE });
    const page = await threadSettings(host);
    host.refuse.set("globalRulesGet", "the ledger is read-only");
    await press(button(page, "Apply default"));
    expect(page.querySelector('.rules-presets-state [role="alert"]')?.textContent).toBe("The Default rules could not be read: the ledger is read-only");
    expect(edited(page)).toEqual([]);
  });

  it("offers no preset while the Default rules are read, so that one review alone can open", async () => {
    const host = await makeHost({ defaults: software, pantry: MINE });
    const page = await threadSettings(host);
    const answer = host.holdNext("globalRulesGet");
    await press(button(page, "Apply default"));
    expect(button(page, "Reading…")?.disabled).toBe(true);
    expect(presetPick(page)?.disabled).toBe(true);
    expect(button(page, "Apply preset")?.disabled).toBe(true);
    await press(button(page, "Apply preset"));
    expect(review(page)).toBeNull();

    await answer();
    expect(review(page)?.querySelector("h3")?.textContent).toBe("Apply Default rules?");
    await press(button(page, "Cancel"));
    expect(button(page, "Apply default")?.disabled).toBe(false);
    expect(presetPick(page)?.disabled).toBe(false);
    expect(button(page, "Apply preset")?.disabled).toBe(false);
  });

  it.each([
    ["read", undefined],
    ["refused", "the ledger is read-only"],
  ])("leaves an open review as it is when Default rules called off by an edit are %s late", async (_, why) => {
    const host = await makeHost({ defaults: software, pantry: MINE });
    const page = await threadSettings(host);
    const late = host.holdNext("globalRulesGet");
    await press(button(page, "Apply default"));
    await write(page, "chief", "Typed since.");
    expect(button(page, "Apply default")?.disabled).toBe(false);
    await set(presetPick(page), "marketing");
    await press(button(page, "Apply preset"));

    if (why) host.refuse.set("globalRulesGet", why);
    await late();
    expect(review(page)?.querySelector("h3")?.textContent).toBe("Apply Marketing?");
    await press(button(page, "Cancel"));
    expect(review(page)).toBeNull();
    expect(page.querySelector('.rules-presets-state [role="alert"]')).toBeNull();
    expect(edited(page)).toEqual(["chief"]);
  });

  it("answers to the newest read of the Default rules alone", async () => {
    const host = await makeHost({ defaults: software, pantry: MINE });
    const page = await threadSettings(host);
    const first = host.holdNext("globalRulesGet");
    await press(button(page, "Apply default"));
    await write(page, "chief", "Typed since.");
    const second = host.holdNext("globalRulesGet");
    await press(button(page, "Apply default"));

    await first();
    expect(review(page)).toBeNull();
    expect(button(page, "Reading…")?.disabled).toBe(true);
    await second();
    expect(review(page)?.querySelector("h3")?.textContent).toBe("Apply Default rules?");
  });

  it("opens no review over a save begun while the Default rules were read", async () => {
    const host = await makeHost({ defaults: software, pantry: MINE });
    const page = await threadSettings(host);
    await write(page, "chief", "Typed.");
    const late = host.holdNext("globalRulesGet");
    await press(button(page, "Apply default"));
    const saved = host.holdNext("threadRulesSet");
    await press(button(page, "Save"));
    await late();
    await saved();
    expect(review(page)).toBeNull();
    expect(foot(page)).toContain("Saved 1 block.");
    expect(edited(page)).toEqual([]);
  });

  it("lets Default rules read after the dialog closed do nothing to the one opened next", async () => {
    const host = await makeHost({ defaults: software, pantry: MINE });
    const late = host.holdNext("globalRulesGet");
    await press(button(await threadSettings(host), "Apply default"));
    act(() => root?.unmount());
    document.body.replaceChildren();

    const page = await threadSettings(host);
    await late();
    expect(review(page)).toBeNull();
    expect(presetPick(page)?.disabled).toBe(false);
    expect(edited(page)).toEqual([]);
    expect(host.sent("threadRulesSet")).toEqual([]);
  });

  it("puts a preset on this thread, saved whole", async () => {
    const host = await makeHost({ pantry: MINE });
    const page = await threadSettings(host);
    await set(presetPick(page), "marketing");
    await press(button(page, "Apply preset"));
    await press(button(page, "Apply as drafts"));
    await press(button(page, "Save"));
    expect(await host.rules("pantry")).toEqual(marketing);
    expect(rulesNow(page)).toBe("Marketing");
    expect(await host.rules("pantry-reminders")).not.toEqual(marketing);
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
const picks = (page: ParentNode) => [...pick(page)!.options].map((one) => one.textContent);
const about = (page: ParentNode) => page.querySelector(".rules-picker-row .dialog-help")?.textContent;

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

  it("are the Default rules unless others are picked: left to the host, which is not even asked for them", async () => {
    const host = await makeHost();
    const page = await newProject(host);
    expect(picks(page)).toEqual(["Default rules", "Software engineering", "Marketing", "No rules"]);
    expect(pick(page)?.selectedOptions[0]?.textContent).toBe("Default rules");
    expect(about(page)).toBe("What new threads on this host begin with, as set in App settings → Default rules.");
    expect("rules" in (await start(host, page))).toBe(false);
    expect(host.sent("globalRulesGet")).toEqual([]);
    expect(await host.rules("trial")).toEqual(await host.rules(null));
  });

  it.each<[string, GlobalRules]>([["software", software], ["marketing", marketing], ["none", NONE]])("are %s where that is picked", async (value, rules) => {
    const host = await makeHost();
    const page = await newProject(host);
    await set(pick(page), value);
    expect((await start(host, page)).rules).toEqual(rules);
    expect(await host.rules("trial")).toEqual(rules);
  });

  it("may be read and edited before the start, each pick keeping its own edits", async () => {
    const host = await makeHost({ defaults: MINE });
    const page = await newProject(host);
    const toggle = button(page, "View & edit");
    expect(toggle?.getAttribute("aria-expanded")).toBe("false");
    expect(editor(page)).toBeNull();
    await press(toggle);
    expect(button(page, "Hide rules")?.getAttribute("aria-expanded")).toBe("true");
    expect(editor(page)?.value).toBe(MINE.all);

    await set(pick(page), "marketing");
    await write(page, "chief", "Mine for this one.");
    expect(about(page)).toContain("1 block edited for this thread.");
    await set(pick(page), "default");
    expect(edited(page)).toEqual([]);
    await set(pick(page), "marketing");
    expect(edited(page)).toEqual(["chief"]);
    await press(button(page, "Hide rules"));

    const call = await start(host, page);
    expect(call.rules).toEqual(rulesFrom({ ...rulesByKey(marketing), chief: "Mine for this one." }));
    // For this thread alone.
    expect(await host.rules(null)).toEqual(MINE);
  });

  it("are sent once the Default rules were edited for it, and not where a block is too large", async () => {
    const host = await makeHost({ defaults: MINE });
    const page = await newProject(host);
    await press(button(page, "View & edit"));
    await write(page, "worker", "x".repeat(2501));
    await press(button(page, "Hide rules"));
    expect(button(page, "Start project")?.disabled).toBe(true);
    // Said with the editor folded, and a press away from it.
    expect(page.querySelector(".rules-over-list")?.textContent).toBe("Over the limit: Worker. Trim this block to fit before starting.");
    await press([...page.querySelectorAll<HTMLButtonElement>(".rules-over-list button")][0]);
    expect(editor(page)?.getAttribute("aria-label")).toBe("Rules for Worker");
    await set(editor(page), "");
    expect((await start(host, page)).rules).toEqual({ all: MINE.all, roles: [{ role: "chief", text: "Mine for the Chief." }] });
  });
});

describe("A preset picked while the Default rules cannot be read", () => {
  it.each<[string, GlobalRules]>([["software", software], ["marketing", marketing], ["none", NONE]])("is read, edited and sent all the same: %s", async (value, rules) => {
    const host = await makeHost();
    host.refuse.set("globalRulesGet", "the ledger is busy");
    const page = await mount(<NewProjectDialog bridge={host.bridge} onStarted={() => undefined} onClose={() => undefined} />);
    await set(page.querySelector('input[name="directory"]'), "/work/trial");
    await set(page.querySelector('select[aria-label="Harness for the Chief"]'), "pi");
    await press(button(page, "View & edit"));
    // The Default rules themselves are the host's: they are not there to be shown.
    expect(page.querySelector(".rules-picker")?.textContent).toContain("The Default rules could not be read");
    expect(editor(page)).toBeNull();

    await set(pick(page), value);
    expect(page.textContent).not.toContain("could not be read");
    expect(editor(page)?.value).toBe(rules.all);
    expect(page.querySelector(".rules-reach")?.textContent).toContain("Do not store secrets or tokens here.");
    // Without the host's words: its built-in instructions left out, and the limit the usual one.
    expect(page.querySelector(".rules-builtin-toggle")).toBeNull();
    await write(page, "video", "x".repeat(2501));
    expect(page.querySelector(".rules-meter-count")?.textContent).toBe("2,501 / 2,500 B");
    expect(button(page, "Start project")?.disabled).toBe(true);
    await set(editor(page), "Mine.");
    await press(button(page, "Start project"));
    expect(host.sent("projectStart")[0]?.call).toMatchObject({ rules: rulesFrom({ ...rulesByKey(rules), video: "Mine." }) });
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

  it("are its source's unless others are picked", async () => {
    const pantry = { ...marketing, roles: marketing.roles.map((one) => (one.role === "chief" ? { ...one, text: "Custom chief." } : one)), consensusCoordinator: "Count." };
    const host = await makeHost({ pantry });
    const page = await newThread(host);
    expect(picks(page)).toEqual(["Same as Main", "Default rules", "Software engineering", "Marketing", "No rules"]);
    expect(pick(page)?.value).toBe("same");
    expect(about(page)).toBe("Copies the rules of Main: Marketing, 1 block changed.");
    expect((await start(host, page)).rules).toEqual(pantry);
    expect(await host.rules("pantry-trial")).toEqual(await host.rules("pantry"));
  });

  it("follow the source picked", async () => {
    const host = await makeHost({ pantry: MINE });
    const page = await newThread(host);
    await set(page.querySelector('select[name="source"]'), "pantry-reminders");
    expect(picks(page)[0]).toBe("Same as reminders");
    expect(await start(host, page)).toMatchObject({ rules: await host.rules("pantry-reminders") });
  });

  it.each<[string, GlobalRules | undefined]>([["default", undefined], ["software", software], ["marketing", marketing], ["none", NONE]])("are %s where that is picked", async (value, rules) => {
    const host = await makeHost({ pantry: MINE });
    const page = await newThread(host);
    await set(pick(page), value);
    const call = await start(host, page);
    expect(call.rules).toEqual(rules);
    expect("rules" in call).toBe(rules !== undefined);
    expect(await host.rules("pantry-trial")).toEqual(rules ?? (await host.rules(null)));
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

  it("hold the start back while the source's cannot be read, and are read again when asked", async () => {
    const host = await makeHost({ pantry: MINE });
    host.refuse.set("threadRulesGet", "the ledger is busy");
    const page = await newThread(host);
    expect(page.querySelector('.rules-picker [role="alert"]')?.textContent).toBe("The rules of Main could not be read: the ledger is busy");
    expect(button(page, "Start thread")?.disabled).toBe(true);
    host.refuse.clear();
    await press(button(page, "Try again"));
    expect((await start(host, page)).rules).toEqual(MINE);
  });

  it("are not asked for in a fork, which says it copies its source's and sends none", async () => {
    const host = await makeHost({ pantry: MINE });
    const page = await newThread(host, "fork");
    expect(pick(page)).toBeNull();
    expect(page.querySelector(".project-thread-summary")?.textContent).toContain("Copies team, memory, native specs, routines, and rules from Main");
    expect("rules" in (await start(host, page, "Fork thread"))).toBe(false);
    expect(await host.rules("pantry-trial")).toEqual(MINE);
  });
});
