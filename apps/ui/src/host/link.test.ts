import { describe, expect, it } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { HostEvent } from "../bindings/HostEvent";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import { ShellLink, type ShellCalls } from "./link";
import { PROTOCOL_VERSION } from "./protocol";

type Message = Parameters<Parameters<ShellCalls["connect"]>[0]>[0];
const hello: HostResponse = {
  kind: "hello",
  protocol_version: PROTOCOL_VERSION,
  min_protocol: PROTOCOL_VERSION,
  max_protocol: PROTOCOL_VERSION,
  host_id: "",
  boot_id: "",
  host_version: "4.0.0-alpha.1",
  host_pid: 7,
  os: "",
  arch: "",
  hostname: "",
  home_dir: "",
  path_sep: "/",
  capabilities: [],
  max_frame_bytes: 1_048_576,
};
const settle = (ms = 0) => new Promise((done) => setTimeout(done, ms));

function shell() {
  let say: ((message: Message) => void) | null = null;
  let refuse: string | null = null;
  let connects = 0;
  const calls: ShellCalls = {
    async connect(onMessage) {
      connects += 1;
      if (refuse) throw new Error(refuse);
      say = onMessage;
      return hello;
    },
    async request() {
      return { kind: "pong" };
    },
  };
  return {
    calls,
    say: (message: Message) => say?.(message),
    refuseWith: (why: string | null) => {
      refuse = why;
    },
    connects: () => connects,
  };
}

describe("the window's connection to the host", () => {
  it("connects by itself and hands on what the host says, in order", async () => {
    const fake = shell();
    const link = new ShellLink(fake.calls, 10);
    await settle();
    expect(link.state()).toEqual({ kind: "connected", hostVersion: "4.0.0-alpha.1", since: 1 });
    const heard: HostEvent[] = [];
    link.onEvent((event) => heard.push(event));
    fake.say({ kind: "event", event: { event: "boardChanged", project: "demo", change: 1, listed: false } });
    fake.say({ kind: "event", event: { event: "boardChanged", project: "demo", change: 2, listed: false } });
    expect(heard.map((event) => (event.event === "boardChanged" ? event.change : 0))).toEqual([1, 2]);
  });

  it("says so when it fell behind, so that everything shown is asked for again", async () => {
    const fake = shell();
    const link = new ShellLink(fake.calls, 10);
    await settle();
    let told = 0;
    link.onState(() => (told += 1));
    fake.say({ kind: "behind" });
    expect(link.state()).toEqual({ kind: "connected", hostVersion: "4.0.0-alpha.1", since: 2 });
    expect(told).toBe(1);
  });

  it("says when there is no host, and connects again when there is one", async () => {
    const fake = shell();
    fake.refuseWith("no host answers");
    const link = new ShellLink(fake.calls, 10);
    await settle();
    expect(link.state()).toEqual({ kind: "noHost", why: "no host answers", reason: "error" });
    fake.refuseWith(null);
    await settle(40);
    expect(link.state().kind).toBe("connected");

    fake.say({ kind: "gone" });
    expect(link.state()).toEqual({ kind: "noHost", why: "the host has stopped", reason: "stopped" });
    await settle(40);
    const again = link.state();
    expect(again.kind === "connected" && again.since).toBe(2);
    expect(fake.connects()).toBeGreaterThanOrEqual(3);
  });

  it("connects again once for a host that went, however often it is said to be gone", async () => {
    // A shell whose connecting never ends by itself: each try is counted as it begins.
    const says: Array<(message: Message) => void> = [];
    let begun = 0;
    const trying: { finish: ((answer: HostResponse) => void) | null } = { finish: null };
    const calls: ShellCalls = {
      connect(onMessage) {
        begun += 1;
        says.push(onMessage);
        return new Promise((answer) => (trying.finish = answer));
      },
      async request() {
        return { kind: "pong" };
      },
    };
    const link = new ShellLink(calls, 5);
    trying.finish?.(hello);
    await settle();
    expect(link.state().kind).toBe("connected");

    says[0]?.({ kind: "gone" });
    says[0]?.({ kind: "gone" });
    says[0]?.({ kind: "gone" });
    await settle(40);
    // One try is under way, and waits; not one for each time it was said.
    expect(begun).toBe(2);

    // Connected again, an older connection's late word takes nothing down.
    trying.finish?.(hello);
    await settle();
    expect(link.state()).toMatchObject({ kind: "connected", since: 2 });
    says[0]?.({ kind: "gone" });
    await settle(40);
    expect(link.state()).toMatchObject({ kind: "connected", since: 2 });
    expect(begun).toBe(2);

    // The connection it is on is still heard.
    says[1]?.({ kind: "gone" });
    expect(link.state().kind).toBe("noHost");
    await settle(40);
    expect(begun).toBe(3);
  });

  it("is not connected to a host that went before its hello was answered", async () => {
    // The shell begins handing on what the host says before it answers the hello: a host
    // that ends in that moment is said to be gone first, and the hello's answer comes after.
    let begun = 0;
    const calls: ShellCalls = {
      async connect(onMessage) {
        begun += 1;
        if (begun === 1) {
          onMessage({ kind: "gone" });
        }
        return hello;
      },
      async request() {
        return { kind: "pong" };
      },
    };
    const link = new ShellLink(calls, 20);
    await settle();
    expect(link.state()).toEqual({ kind: "noHost", why: "the host has stopped", reason: "stopped" });
    // The try it had begun for that goes on, and connects.
    await settle(60);
    expect(link.state()).toMatchObject({ kind: "connected", since: 1 });
    expect(begun).toBe(2);
  });

  it("stops reconnecting and drops listeners after dispose(), and backs off exponentially on repeated errors", async () => {
    const fake = shell();
    fake.refuseWith("refused");
    const link = new ShellLink(fake.calls, 20);
    await settle(5);
    expect(link.state()).toEqual({ kind: "noHost", why: "refused", reason: "error" });
    const countAfterFirst = fake.connects();
    // Exponential backoff: after first failure wait 20ms, second 40ms, third 80ms -> at most 3 attempts in 50ms.
    await settle(50);
    const countBeforeDispose = fake.connects();
    expect(countBeforeDispose).toBeGreaterThan(countAfterFirst);
    expect(countBeforeDispose).toBeLessThanOrEqual(countAfterFirst + 3);
    // Disposing cancels timers so no further attempts ever fire.
    link.dispose();
    await settle(100);
    expect(fake.connects()).toBe(countBeforeDispose);
  });

  it("stops retrying immediately on terminal host-key/auth/protocol errors and injects op_id on durable mutations", async () => {
    const fake = shell();
    fake.refuseWith("SSH host key is unknown or changed: Host key verification failed");
    const link = new ShellLink(fake.calls, 10);
    await settle(5);
    expect(link.state()).toEqual({
      kind: "noHost",
      why: "SSH host key is unknown or changed: Host key verification failed",
      reason: "terminal",
      terminalCode: "hostKeyUnknown",
    });
    const attempts = fake.connects();
    await settle(50);
    expect(fake.connects()).toBe(attempts);

    const seen: HostRequest[] = [];
    const trackingCalls: ShellCalls = {
      async connect() {
        return { ...hello, host_id: "h-1", boot_id: "b-1", os: "linux", arch: "x86_64" };
      },
      async request(req) {
        seen.push(req);
        return { kind: "ok" };
      },
    };
    const link2 = new ShellLink(trackingCalls, 10);
    await settle();
    expect(link2.state()).toMatchObject({ kind: "connected", host: { hostId: "h-1", bootId: "b-1", os: "linux" } });
    await link2.request({
      op: "board",
      member: null,
      project: "demo",
      session: null,
      call: { call: "taskAccept", task_id: "T-1" },
    });
    expect(seen[0]?.op === "board" && typeof seen[0].op_id === "string" && seen[0].op_id.length > 0).toBe(true);
    link.dispose();
    link2.dispose();
  });

  it("gives every board change an op_id, as cf4 does, and no read one", async () => {
    const seen: HostRequest[] = [];
    const link = new ShellLink(
      {
        connect: async () => hello,
        request: async (req) => {
          seen.push(req);
          return { kind: "ok" };
        },
      },
      10,
    );
    await settle();
    const calls: BoardCall[] = [
      { call: "projectRemove" },
      { call: "taskDelete", task_id: "T-1" },
      { call: "memberHands", name: "w1", own_hands: true },
      { call: "messageApprove", message_id: "m-1" },
      { call: "inbox" },
      { call: "show" },
      { call: "logPage", limit: 10 },
    ];
    for (const call of calls) await link.request({ op: "board", member: null, project: "demo", session: null, call });
    const opIds = seen.map((req) => (req.op === "board" ? req.op_id : undefined));
    for (const [at, opId] of opIds.slice(0, 5).entries()) expect(typeof opId === "string" && opId.length > 0, calls[at]?.call).toBe(true);
    expect(opIds.slice(5)).toEqual([undefined, undefined]);
    expect(new Set(opIds.slice(0, 5)).size).toBe(5);
    link.dispose();
  });

  it("surfaces active heartbeat degraded and unreachable health states on connected links", async () => {
    const fake = shell();
    const link = new ShellLink(fake.calls, 10);
    await settle();
    fake.say({ kind: "health", status: "degraded", missedPongs: 1, lastSeenMs: 1_700_000_000_000 });
    expect(link.state()).toMatchObject({
      kind: "connected",
      health: { status: "degraded", missedPongs: 1, lastSeenMs: 1_700_000_000_000 },
    });
    fake.say({ kind: "health", status: "unreachable", missedPongs: 3, lastSeenMs: 1_700_000_000_000 });
    expect(link.state()).toMatchObject({
      kind: "connected",
      health: { status: "unreachable", missedPongs: 3, lastSeenMs: 1_700_000_000_000 },
    });
    link.dispose();
  });

  it("holds off reconnecting while paused, and reconnects at once when resumed", async () => {
    const fake = shell();
    const link = new ShellLink(fake.calls, 5);
    await settle();
    expect(fake.connects()).toBe(1);

    link.pauseReconnect();
    fake.say({ kind: "gone" });
    expect(link.state()).toEqual({ kind: "noHost", why: "the host has stopped", reason: "stopped" });
    await settle(60);
    expect(fake.connects()).toBe(1);
    expect(link.state().kind).toBe("noHost");

    link.resumeReconnect();
    await settle();
    expect(fake.connects()).toBe(2);
    expect(link.state()).toEqual({ kind: "connected", hostVersion: "4.0.0-alpha.1", since: 2 });

    // Resumed: a host that goes is connected to again by itself, as before.
    fake.say({ kind: "gone" });
    await settle(30);
    expect(fake.connects()).toBe(3);
    expect(link.state().kind).toBe("connected");
    link.dispose();
  });

  it("stops a pending retry when paused; retryNow() connects and ends the pause", async () => {
    const fake = shell();
    fake.refuseWith("no host answers");
    const link = new ShellLink(fake.calls, 20);
    await settle();
    expect(fake.connects()).toBe(1);
    link.pauseReconnect();
    await settle(80);
    expect(fake.connects()).toBe(1);

    // A failed connection while paused schedules nothing either.
    link.retryNow();
    await settle();
    expect(fake.connects()).toBe(2);
    link.pauseReconnect();
    await settle(80);
    expect(fake.connects()).toBe(2);

    fake.refuseWith(null);
    link.retryNow();
    await settle();
    expect(fake.connects()).toBe(3);
    expect(link.state().kind).toBe("connected");
    fake.say({ kind: "gone" });
    await settle(60);
    expect(fake.connects()).toBe(4);
    link.dispose();
  });

  it("does nothing on resume when nothing went, and never reconnects to a terminal refusal", async () => {
    const fake = shell();
    const link = new ShellLink(fake.calls, 5);
    await settle();
    link.resumeReconnect();
    link.pauseReconnect();
    link.resumeReconnect();
    await settle(20);
    expect(fake.connects()).toBe(1);
    expect(link.state().kind).toBe("connected");

    fake.refuseWith("protocol-mismatch: speaks protocol 99");
    link.pauseReconnect();
    fake.say({ kind: "gone" });
    link.retryNow();
    await settle();
    expect(link.state()).toMatchObject({ kind: "noHost", reason: "terminal" });
    link.pauseReconnect();
    link.resumeReconnect();
    await settle(20);
    expect(fake.connects()).toBe(2);
    link.dispose();
  });
});
