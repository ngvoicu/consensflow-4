// @vitest-environment jsdom
// The New project form, drawn for real and pressed: a worker's tier is the person's to choose,
// and the form is not sent until it is chosen; chosen, it is sent with the member.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { HostResponse } from "../bindings/HostResponse";
import type { Bridge } from "../host/bridge";
import { NewProjectDialog } from "./ProjectDialogs";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
// jsdom draws a dialog but does not open one as a modal.
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

const calls: BoardCall[] = [];
const bridge: Bridge = {
  onEvent: () => () => undefined,
  request: async (request): Promise<HostResponse> => {
    if (request.op !== "board") {
      return { kind: "ok" };
    }
    calls.push(request.call);
    if (request.call.call === "harnesses") {
      return { kind: "board", reply: { reply: "harnesses", harnesses: [{ id: "pi", installed: true }] } };
    }
    return { kind: "error", code: "refused", message: "not here" };
  },
};

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  calls.length = 0;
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

describe("the New project form and a worker's tier", () => {
  it("is not sent with the tier unchosen, and is sent with it once chosen", async () => {
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    await act(async () => root?.render(<NewProjectDialog bridge={bridge} onStarted={() => undefined} onClose={() => undefined} />));
    set(field(page, "directory"), "/work/p");
    set(field(page, "Harness for the Chief"), "pi");
    press(page, "Add a worker");
    set(field(page, "Harness for worker 1"), "pi");
    const tier = field(page, "Tier of worker 1") as HTMLSelectElement;
    expect(tier.value).toBe("");
    expect(tier.validity.valueMissing).toBe(true);
    press(page, "Start project");
    await act(async () => undefined);
    expect(calls.filter((call) => call.call === "projectStart")).toEqual([]);

    set(tier, "complex");
    set(field(page, "Role of worker 1"), "tester");
    press(page, "Start project");
    await act(async () => undefined);
    const started = calls.find((call) => call.call === "projectStart");
    expect(started && started.call === "projectStart" ? started.members.map((one) => [one.name, one.role, one.tier]) : null).toEqual([
      ["chief", "chief", null],
      ["w1", "tester", "complex"],
    ]);
  });
});
