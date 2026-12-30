// @vitest-environment jsdom
// Dialogs recover when the host returns. Keep drafts intact and refresh live capabilities.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ProjectView } from "../bindings/ProjectView";
import type { Bridge } from "../host/bridge";
import { fixtureLink } from "../host/fixture";
import type { Link, LinkState } from "../host/link";
import { App } from "./App";
import { AppSettingsDialog, RemoveProjectDialog, type SettingsSection } from "./ProjectDialogs";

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
  vi.restoreAllMocks();
});

/** Lets the host's answers land. */
const settle = () => act(async () => void (await new Promise((done) => setTimeout(done, 0))));

async function show(element: React.ReactElement): Promise<void> {
  root ??= createRoot(document.body.appendChild(document.createElement("div")));
  await act(async () => root?.render(element));
  await settle();
}

const DROPPED = "this window is not connected to the host";

/** The preview's host over a connection that can drop: what is asked meanwhile is refused at once, as the shell refuses it. */
function droppingHost(reached: boolean) {
  const host = fixtureLink();
  const first = host.state();
  if (first.kind !== "connected") throw new Error("the preview's host is always connected");
  let state: LinkState = reached ? first : { kind: "noHost", why: DROPPED, reason: "error" };
  let since = first.since;
  const sent: string[] = [];
  const listeners = new Set<() => void>();
  let missChanges = false;
  const turn = async (next: LinkState) => {
    state = next;
    await act(async () => {
      for (const told of listeners) told();
    });
    await settle();
  };
  const link: Link = {
    state: () => state,
    onState: (told) => {
      listeners.add(told);
      return () => listeners.delete(told);
    },
    onEvent: (told) => host.onEvent((event) => {
      if (!missChanges) told(event);
    }),
    request: async (request, generation) => {
      sent.push(request.op === "board" ? request.call.call : request.op);
      if (state.kind !== "connected") throw new Error(DROPPED);
      return host.request(request, generation);
    },
  };
  return {
    link,
    bridge: link as Bridge,
    reached: () => state.kind === "connected",
    asked: (what: string) => sent.filter((one) => one === what).length,
    async missCapabilityChanges() {
      missChanges = true;
      try {
        await host.request({ op: "hostCapabilitiesSet", native_memory_enabled: true });
        await host.request({ op: "hostCapabilitiesSet", browser_use: "consensflow", computer_use: "consensflow" });
      } finally {
        missChanges = false;
      }
    },
    drop: () => turn({ kind: "noHost", why: DROPPED, reason: "error" }),
    back: () => turn({ ...first, since: ++since }),
  };
}

const find = <T extends HTMLElement = HTMLElement>(selector: string): T => {
  const found = document.querySelector<T>(selector);
  if (!found) throw new Error(`no ${selector}`);
  return found;
};
const button = (words: string, within: ParentNode = document): HTMLButtonElement => {
  const found = [...within.querySelectorAll("button")].find((one) => one.textContent?.trim() === words || one.getAttribute("aria-label") === words);
  if (!found) throw new Error(`no button ${words}`);
  return found;
};
const press = async (target: HTMLElement) => {
  await act(async () => target.click());
  await settle();
};
async function type(selector: string, text: string): Promise<void> {
  const area = find<HTMLTextAreaElement>(selector);
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set?.call(area, text);
    area.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

interface Case {
  section: SettingsSection;
  read: string;
  failed: string;
  /** Changes something, and does not save it. */
  change: () => Promise<void>;
  /** What stands changed on the screen. */
  changed: () => unknown;
}

const flag = (section: SettingsSection) => find(`#settings-tab-${section} .settings-tab-flag`).textContent;
const SETTINGS: Case[] = [
  {
    section: "rules",
    read: "ruleSetsList",
    failed: "The rule sets could not be read",
    // What comes with ConsensFlow is only read: typed is in a copy of it.
    change: async () => {
      await press(button("Duplicate"));
      await press(button("Create"));
      await type(".rules-text", "Typed, and not saved.");
    },
    changed: () => [find<HTMLTextAreaElement>(".rules-text").value, flag("rules")],
  },
  {
    section: "defaultTeam",
    read: "defaultTeamGet",
    failed: "The default team could not be read",
    change: () => press(button("Add critical worker")),
    changed: () => flag("defaultTeam"),
  },
  {
    section: "defaultCounsel",
    read: "defaultCounselGet",
    failed: "The default Counsel could not be read",
    change: () => press(button("Hire Counsel")),
    changed: () => flag("defaultCounsel"),
  },
];

describe("App settings opened while the host is not reached", () => {
  const settings = (host: ReturnType<typeof droppingHost>, section: SettingsSection) => (
    <AppSettingsDialog bridge={host.bridge} hostLabel="Local" connected={host.reached()} initialSection={section} onClose={() => undefined} />
  );

  it.each(SETTINGS)("$section: reads the host once it is back, and never again over what was changed", async ({ section, read, failed, change, changed }) => {
    const host = droppingHost(false);
    await show(settings(host, section));
    const panel = find(`#settings-panel-${section}`);
    expect(panel.textContent).toContain(failed);
    expect(panel.querySelector('[role="alert"]')?.textContent).toBe(DROPPED);
    expect(host.asked(read)).toBe(1);

    await host.back();
    await show(settings(host, section));
    expect(panel.textContent).not.toContain("could not be read");
    expect(panel.querySelector('[role="alert"]')).toBeNull();
    expect(host.asked(read)).toBe(2);

    await change();
    const typed = changed();
    await host.drop();
    await show(settings(host, section));
    expect(changed()).toEqual(typed);
    await host.back();
    await show(settings(host, section));
    expect(changed()).toEqual(typed);
    expect(host.asked(read)).toBe(2);
  });

  it.each(["defaultTeam", "defaultCounsel"] as const)("%s: reads the harnesses again too, so a seat can be filled", async (section) => {
    const host = droppingHost(false);
    await show(settings(host, section));
    await host.back();
    await show(settings(host, section));
    await press(button(section === "defaultTeam" ? "Add critical worker" : "Hire Counsel"));
    expect([...find<HTMLSelectElement>(`#settings-panel-${section} select`).options].map((one) => one.value)).toContain("claude");
    expect(host.asked("harnesses")).toBe(2);
    await host.drop();
    await show(settings(host, section));
    await host.back();
    await show(settings(host, section));
    expect(host.asked("harnesses")).toBe(2);
  });

  it("capabilities: keeps the last view during a drop and reads once on each reconnect", async () => {
    const host = droppingHost(false);
    await show(settings(host, "capabilities"));
    const panel = find("#settings-panel-capabilities");
    expect(panel.textContent).toContain("The capabilities could not be read");
    await host.back();
    await show(settings(host, "capabilities"));
    expect(panel.querySelector(".settings-panel-title")?.textContent).toBe("Capabilities");
    expect(host.asked("hostCapabilitiesGet")).toBe(2);
    await host.drop();
    await show(settings(host, "capabilities"));
    expect(panel.querySelector(".settings-panel-title")?.textContent).toBe("Capabilities");
    expect(host.asked("hostCapabilitiesGet")).toBe(2);
    await host.back();
    await show(settings(host, "capabilities"));
    expect(host.asked("hostCapabilitiesGet")).toBe(3);
  });

  it("quota: says the host is not reached instead of reading for ever, and reads once it is back", async () => {
    const host = droppingHost(false);
    await show(settings(host, "quota"));
    const panel = find("#settings-panel-quota");
    expect(panel.querySelector('[role="status"]')?.textContent).toBe("Not connected to the host. Its quota status is read once it is back.");
    expect(panel.textContent).not.toContain("Reading quota status");
    expect(host.asked("quotaStatusGet")).toBe(0);
    await host.back();
    await show(settings(host, "quota"));
    expect(panel.querySelector(".quota-section")).not.toBeNull();
    expect(host.asked("quotaStatusGet")).toBe(1);
  });
});

describe("Remove opened while the host is not reached", () => {
  const PROJECT: ProjectView = { slug: "cellar", name: "Cellar", dir: "/work/cellar", description: null, paused: true };
  const dialog = (host: ReturnType<typeof droppingHost>) => (
    <RemoveProjectDialog
      bridge={host.bridge}
      session={{ scope: "local", hasShell: false, connectionGen: undefined, active: host.reached }}
      project={PROJECT}
      onRemoved={() => undefined}
      onClose={() => undefined}
    />
  );

  it("looks for specs once the host is back, and does not look again after a later drop", async () => {
    const host = droppingHost(false);
    await show(dialog(host));
    expect(button("Remove thread").disabled).toBe(true);
    expect(document.querySelector('[role="alert"]')?.textContent).toContain("no longer connected");

    await host.back();
    await show(dialog(host));
    expect(button("Remove thread").disabled).toBe(false);
    expect(document.querySelector('[role="alert"]')).toBeNull();
    expect(host.asked("nativeSpecList")).toBe(1);

    await host.drop();
    await show(dialog(host));
    expect(button("Remove thread").disabled).toBe(true);
    await host.back();
    await show(dialog(host));
    expect(button("Remove thread").disabled).toBe(false);
    expect(host.asked("nativeSpecList")).toBe(1);
  });
});

describe("the window, when the host drops and comes back", () => {
  it.each(["reconnect", "behind"])("refreshes the open Capabilities tab once after %s without losing drafts", async (reason) => {
    const host = droppingHost(true);
    await show(<App link={host.link} />);
    expect(host.asked("hostCapabilitiesGet")).toBe(1);
    await press(button("App settings"));
    await press(button("Duplicate"));
    await press(button("Create"));
    await type(".rules-text", "Unsaved draft");
    await press(find("#settings-tab-capabilities"));
    const choice = (kind: string, value: string) => find<HTMLInputElement>(`[data-capability="${kind}"] input[value="${value}"]`);
    const off = choice("nativeMemory", "off");
    expect(off.checked).toBe(true);
    expect(host.asked("hostCapabilitiesGet")).toBe(2);

    if (reason === "reconnect") await host.drop();
    await host.missCapabilityChanges();
    expect(off.checked).toBe(true);
    expect(host.asked("hostCapabilitiesGet")).toBe(2);
    // Both reconnect and behind advance since. Behind never changes the connected flag.
    await host.back();
    expect(choice("nativeMemory", "native").checked).toBe(true);
    expect(choice("browserUse", "consensflow").checked).toBe(true);
    expect(choice("computerUse", "consensflow").checked).toBe(true);
    expect(host.asked("hostCapabilitiesGet")).toBe(3);
    expect(host.asked("hostCapabilitiesSet")).toBe(0);
    expect(find<HTMLTextAreaElement>(".rules-text").value).toBe("Unsaved draft");
  });

  it("fills a settings section first looked at meanwhile", async () => {
    const host = droppingHost(true);
    await show(<App link={host.link} />);
    await press(button("App settings"));
    await host.drop();
    await press(find("#settings-tab-defaultCounsel"));
    const panel = find("#settings-panel-defaultCounsel");
    expect(panel.textContent).toContain("The default Counsel could not be read");
    await host.back();
    expect(panel.textContent).not.toContain("could not be read");
    expect(button("Hire Counsel", panel).disabled).toBe(false);
  });

  it("checks for specs in a Remove dialog opened meanwhile", async () => {
    const host = droppingHost(true);
    await show(<App link={host.link} />);
    await host.drop();
    await press(button("Delete cellar / Main"));
    const dialog = find("dialog");
    expect(button("Remove thread", dialog).disabled).toBe(true);
    await host.back();
    expect(find("dialog")).toBe(dialog);
    expect(button("Remove thread", dialog).disabled).toBe(false);
  });
});
