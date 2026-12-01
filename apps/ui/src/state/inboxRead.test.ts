import { describe, expect, it } from "vitest";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { MessageView } from "../bindings/MessageView";
import type { Bridge } from "../host/bridge";
import { InboxRead, type InboxShown } from "./inboxRead";

class FakeHost implements Bridge {
  asked: HostRequest[] = [];
  private waiting: Array<(reply: HostResponse) => void> = [];
  request(request: HostRequest): Promise<HostResponse> {
    this.asked.push(request);
    return new Promise((answer) => this.waiting.push(answer));
  }
  onEvent(): () => void {
    return () => {};
  }
  answer(messages: MessageView[]): void {
    this.waiting.shift()?.({ kind: "board", reply: { reply: "inbox", messages, brief: null, standing: null, more: 0, again: false } });
  }
  refuse(message: string): void {
    this.waiting.shift()?.({ kind: "error", code: "x", message });
  }
}

const note = (id: string, body: string): MessageView => ({ id, from: "board", fromRole: null, to: "you", taskId: "T-1", kind: "note", body, replyTo: null, createdAtMs: 1, approval: null });
const settle = () => new Promise((done) => setTimeout(done, 0));

function reading() {
  const host = new FakeHost();
  const shown: InboxShown[] = [];
  let read = 0;
  const inbox = new InboxRead({ bridge: host, onShown: (now) => shown.push(now), onRead: () => (read += 1) });
  return { host, shown, inbox, read: () => read };
}

describe("the person's inbox", () => {
  it("is read once when it is opened, and what was read is shown", async () => {
    const { host, shown, inbox, read } = reading();
    inbox.open("demo");
    expect(host.asked).toHaveLength(1);
    expect(shown.at(-1)).toEqual({ project: "demo", reading: true });
    host.answer([note("m-3", "Worker w1 ended its turn on T-1 without reporting a result.")]);
    await settle();
    expect(shown.at(-1)).toMatchObject({ project: "demo", reading: false, messages: [{ id: "m-3" }] });
    expect(read()).toBe(1);
  });

  it("is not read a second time while a read is under way: the first answer is the one shown", async () => {
    // Asked twice (a page that draws a dialog twice, a second click), the second read came
    // back empty, and the dialog said "Nothing new" over messages the first had marked read.
    const { host, shown, inbox } = reading();
    inbox.open("demo");
    inbox.open("demo");
    expect(host.asked).toHaveLength(1);
    host.answer([note("m-3", "a note")]);
    await settle();
    expect(shown.at(-1)).toMatchObject({ messages: [{ id: "m-3" }] });
  });

  it("shows what was read even when the dialog was shut before the answer came", async () => {
    // It is marked read on the board by then, and would be seen nowhere else.
    const { host, shown, inbox } = reading();
    inbox.open("demo");
    inbox.shut();
    expect(shown.at(-1)).toBeNull();
    host.answer([note("m-3", "a note"), note("m-4", "another")]);
    await settle();
    expect(shown.at(-1)).toMatchObject({ project: "demo", messages: [{ id: "m-3" }, { id: "m-4" }] });
  });

  it("stays shut when it was shut and nothing was read, or the read failed", async () => {
    const { host, shown, inbox } = reading();
    inbox.open("demo");
    inbox.shut();
    host.answer([]);
    await settle();
    expect(shown.at(-1)).toBeNull();
    inbox.open("demo");
    inbox.shut();
    host.refuse("the host is gone");
    await settle();
    expect(shown.at(-1)).toBeNull();
  });

  it("says nothing is new when nothing is, and why when it could not be read", async () => {
    const { host, shown, inbox } = reading();
    inbox.open("demo");
    host.answer([]);
    await settle();
    expect(shown.at(-1)).toEqual({ project: "demo", reading: false, messages: [], problem: null });
    inbox.open("demo");
    host.refuse("the store is locked");
    await settle();
    expect(shown.at(-1)).toEqual({ project: "demo", reading: false, messages: null, problem: "the store is locked" });
  });

  it("shows the messages of the project that was read, whatever project the person is on by then", async () => {
    const { host, shown, inbox } = reading();
    inbox.open("first");
    // Opened for another project while the first is read: the read under way is shown.
    inbox.open("second");
    expect(host.asked).toHaveLength(1);
    host.answer([note("m-3", "a note")]);
    await settle();
    expect(shown.at(-1)).toMatchObject({ project: "first" });
  });
});
