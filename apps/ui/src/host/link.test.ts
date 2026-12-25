import { afterEach, describe, expect, it, vi } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { HostEvent } from "../bindings/HostEvent";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { RoutineSchedule } from "../bindings/RoutineSchedule";
import { ShellLink, type ShellCalls } from "./link";
import { MIN_PROTOCOL_VERSION, PROTOCOL_VERSION } from "./protocol";

type Message = Parameters<Parameters<ShellCalls["connect"]>[0]>[0];
const hello: HostResponse = {
  kind: "hello",
  protocol_version: PROTOCOL_VERSION,
  min_protocol: MIN_PROTOCOL_VERSION,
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
        connect: async () => ({ ...hello, host_id: "mac-a", capabilities: ["question-dismiss"] }),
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
      { call: "memberTier", name: "w1", tier: "light" },
      { call: "messageApprove", message_id: "m-1" },
      { call: "questionDismiss", message_id: "m-2" },
      { call: "globalRulesSet", all: "Be brief." },
      { call: "inbox" },
      { call: "show" },
      { call: "logPage", limit: 10 },
    ];
    for (const call of calls) await link.request({ op: "board", member: null, project: "demo", session: null, call });
    const opIds = seen.map((req) => (req.op === "board" ? req.op_id : undefined));
    for (const [at, opId] of opIds.slice(0, 7).entries()) expect(typeof opId === "string" && opId.length > 0, calls[at]?.call).toBe(true);
    expect(opIds.slice(7)).toEqual([undefined, undefined]);
    expect(new Set(opIds.slice(0, 7)).size).toBe(7);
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

    fake.refuseWith("protocol-mismatch: speaks protocol 28");
    link.pauseReconnect();
    fake.say({ kind: "gone" });
    link.retryNow();
    await settle();
    expect(link.state()).toMatchObject({ kind: "noHost", reason: "terminal", terminalCode: "protocolIncompatible" });
    link.pauseReconnect();
    link.resumeReconnect();
    await settle(20);
    expect(fake.connects()).toBe(2);
    link.dispose();
  });
});

/**
 * A shell whose hellos name a machine (the next of `hostIds` at each connection) and whose requests
 * are recorded, each answered by the next of `answers` (`ok` when none is left).
 */
function machine(hostIds: string[], refuse?: () => string | null) {
  let say: ((message: Message) => void) | null = null;
  let capabilities: string[] = [];
  let connects = 0;
  const sent: HostRequest[] = [];
  const answers: Array<() => Promise<HostResponse>> = [];
  const calls: ShellCalls = {
    async connect(onMessage) {
      const hostId = hostIds[Math.min(connects, hostIds.length - 1)] ?? "";
      connects += 1;
      const why = refuse?.();
      if (why) throw new Error(why);
      say = onMessage;
      return { ...hello, host_id: hostId, boot_id: `boot-${connects}`, capabilities };
    },
    request(request) {
      sent.push(request);
      return answers.shift()?.() ?? Promise.resolve({ kind: "ok" });
    },
  };
  return {
    calls,
    sent,
    advertise: (...next: string[]) => {
      capabilities = next;
    },
    answer: (...next: Array<() => Promise<HostResponse>>) => answers.push(...next),
    say: (message: Message) => say?.(message),
  };
}

const board = (call: BoardCall): HostRequest => ({ op: "board", member: null, project: "demo", session: null, call });
const opIdOf = (request: HostRequest | undefined) => (request?.op === "board" ? request.op_id : undefined);
/** Settles a request without leaving its failure unhandled meanwhile. */
const outcome = (pending: Promise<HostResponse>) =>
  pending.then(
    (answer) => ({ answer, error: undefined as unknown }),
    (error: unknown) => ({ answer: undefined, error }),
  );

describe("a request made for one connection of the shell's", () => {
  it("is handed to the shell with that connection, and with none where none was named", async () => {
    const asked: Array<[HostRequest, number | undefined]> = [];
    const calls: ShellCalls = {
      async connect() {
        return { ...hello, host_id: "h-1", boot_id: "b-1", capabilities: ["computer-use"] };
      },
      async request(request, expectedConnectionGen) {
        asked.push([request, expectedConnectionGen]);
        return { kind: "ok" };
      },
    };
    const link = new ShellLink(calls, 10);
    await settle();
    const stop: HostRequest = { op: "desktopLeaseForceStop", expected_host_id: "h-1", expected_boot_id: "b-1" };
    await link.request(stop, 7);
    await link.request(stop);
    expect(asked).toEqual([
      [stop, 7],
      [stop, undefined],
    ]);
    link.dispose();
  });

  it("keeps its connection when it is sent again after a drop", async () => {
    const drop = new Error("host connection closed");
    const asked: Array<number | undefined> = [];
    let say: ((message: Message) => void) | null = null;
    const calls: ShellCalls = {
      async connect(onMessage) {
        say = onMessage;
        return { ...hello, host_id: "h-1", boot_id: "b-1" };
      },
      async request(_request, expectedConnectionGen) {
        asked.push(expectedConnectionGen);
        if (asked.length === 1) {
          say?.({ kind: "gone" });
          throw drop;
        }
        return { kind: "ok" };
      },
    };
    const link = new ShellLink(calls, 5);
    await settle();
    await link.request({ op: "board", member: null, project: "demo", session: null, call: { call: "taskAccept", task_id: "T-1" } }, 7);
    expect(asked).toEqual([7, 7]);
    link.dispose();
  });
});

describe("a board change cut off by a dropped connection", () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it.each([
    { call: "taskDelete", task_id: "T-1" },
    { call: "questionDismiss", message_id: "m-2" },
  ] as const)("resends $call once with the same op_id on reconnect to the same host", async (call) => {
    const fake = machine(["mac-a"]);
    if (call.call === "questionDismiss") fake.advertise("question-dismiss");
    const link = new ShellLink(fake.calls, 5);
    await settle();
    const drop = new Error("host connection closed");
    let sentAgainWhile: unknown;
    fake.answer(
      () => {
        // Some of what the host said was missed first: that is no new connection.
        fake.say({ kind: "behind" });
        setTimeout(() => fake.say({ kind: "gone" }), 2);
        return Promise.reject(drop);
      },
      () => {
        sentAgainWhile = link.state();
        return Promise.resolve({ kind: "ok" });
      },
    );
    const done = outcome(link.request(board(call)));
    await settle();
    // Not sent again on the connection that is going.
    expect(fake.sent).toHaveLength(1);
    expect(await done).toEqual({ answer: { kind: "ok" }, error: undefined });
    expect(fake.sent).toHaveLength(2);
    expect(fake.sent[1]).toMatchObject({ project: "demo", call });
    expect(opIdOf(fake.sent[0])).toMatch(/.+/);
    expect(opIdOf(fake.sent[1])).toBe(opIdOf(fake.sent[0]));
    expect(sentAgainWhile).toMatchObject({ kind: "connected", since: 3, host: { hostId: "mac-a" } });
    link.dispose();
  });

  it("never sends a dismissal to a host without question-dismiss", async () => {
    const fake = machine(["mac-a"]);
    fake.advertise("global-rules");
    const link = new ShellLink(fake.calls, 5);
    await settle();
    await expect(link.request(board({ call: "questionDismiss", message_id: "m-2" }))).rejects.toThrow(/does not support dismissing questions/);
    expect(fake.sent).toEqual([]);
    link.dispose();
  });

  it("leaves dismissal unconfirmed if the same host reconnects without question-dismiss", async () => {
    const fake = machine(["mac-a"]);
    fake.advertise("question-dismiss");
    const link = new ShellLink(fake.calls, 5);
    await settle();
    fake.answer(() => {
      fake.advertise("global-rules");
      fake.say({ kind: "gone" });
      return Promise.reject(new Error("host connection closed"));
    });
    const request = board({ call: "questionDismiss", message_id: "m-2" });
    await expect(link.request(request)).rejects.toThrow(/could not confirm whether the question was dismissed/i);
    expect(link.state()).toMatchObject({ kind: "connected", host: { hostId: "mac-a", bootId: "boot-2", capabilities: ["global-rules"] } });
    expect(fake.sent).toEqual([{ ...request, op_id: expect.any(String) }]);
    link.dispose();
  });

  // `T-606`: an approval bound to the revision reviewed, or a revise, goes only to a host that
  // advertises message-revise: an older one would drop `reviewed` and could send what was not reviewed.
  it.each([
    { call: "messageApprove", message_id: "m-7", reviewed: 1 },
    { call: "messageApprove", message_id: "m-7", reviewed: 0, body: "Edited." },
    { call: "messageRevise", message_id: "m-7", body: "New." },
  ] as const)("never sends $call bound to a revision to a host without message-revise", async (call) => {
    const fake = machine(["mac-a"]);
    fake.advertise("question-dismiss");
    const link = new ShellLink(fake.calls, 5);
    await settle();
    await expect(link.request(board(call))).rejects.toThrow(/does not support revised drafts\. Nothing was sent/);
    expect(fake.sent).toEqual([]);
    link.dispose();
  });

  it("still sends a bare approval of a draft never revised to a host without message-revise", async () => {
    const fake = machine(["mac-a"]);
    const link = new ShellLink(fake.calls, 5);
    await settle();
    fake.answer(() => Promise.resolve({ kind: "ok" }));
    const call = { call: "messageApprove", message_id: "m-7" } as const;
    expect(await link.request(board(call))).toEqual({ kind: "ok" });
    expect(fake.sent).toEqual([{ ...board(call), op_id: expect.any(String) }]);
    link.dispose();
  });

  it("resends a revision-bound approval once, same op_id, to the same host that still has message-revise", async () => {
    const fake = machine(["mac-a"]);
    fake.advertise("message-revise");
    const link = new ShellLink(fake.calls, 5);
    await settle();
    fake.answer(
      () => {
        fake.say({ kind: "gone" });
        return Promise.reject(new Error("host connection closed"));
      },
      () => Promise.resolve({ kind: "ok" }),
    );
    const call = { call: "messageApprove", message_id: "m-7", reviewed: 2 } as const;
    expect(await link.request(board(call))).toEqual({ kind: "ok" });
    expect(fake.sent).toHaveLength(2);
    expect(fake.sent[1]).toMatchObject({ call });
    expect(opIdOf(fake.sent[1])).toBe(opIdOf(fake.sent[0]));
    link.dispose();
  });

  it("does not resend a revision-bound approval when the same host reconnects without message-revise", async () => {
    const fake = machine(["mac-a"]);
    fake.advertise("message-revise");
    const link = new ShellLink(fake.calls, 5);
    await settle();
    fake.answer(() => {
      fake.advertise("question-dismiss");
      fake.say({ kind: "gone" });
      return Promise.reject(new Error("host connection closed"));
    });
    const request = board({ call: "messageApprove", message_id: "m-7", reviewed: 1 });
    await expect(link.request(request)).rejects.toThrow(/could not confirm whether the draft was approved/i);
    expect(fake.sent).toEqual([{ ...request, op_id: expect.any(String) }]);
    link.dispose();
  });

  it.each([
    { call: "projectRetryQuota" },
    { call: "memberRetry", name: "w1", key: { incident: 2, version: 3 } },
    { call: "memberRetrySchedule", name: "w1", key: { incident: 2, version: 3 } },
    { call: "memberRetryCancel", name: "w1", key: { incident: 2, version: 3 } },
    { call: "memberVerifyAccess", name: "w1", key: { incident: 2, version: 3 } },
  ] as const)("sends $call on protocol 31 without a legacy capability", async (call) => {
    const fake = machine(["mac-a"]);
    const link = new ShellLink(fake.calls, 5);
    await settle();
    await expect(link.request(board(call))).resolves.toEqual({ kind: "ok" });
    expect(fake.sent).toHaveLength(1);
    link.dispose();
  });

  // A project archived or restored goes only to a host that advertises project-archive: an older
  // one does not know either call.
  it.each([{ call: "projectArchive" }, { call: "projectRestore" }] as const)("never sends $call to a host without project-archive", async (call) => {
    const fake = machine(["mac-a"]);
    fake.advertise("question-dismiss", "message-revise");
    const link = new ShellLink(fake.calls, 5);
    await settle();
    await expect(link.request(board(call))).rejects.toThrow(/does not support archiving projects\. Nothing was sent/);
    expect(fake.sent).toEqual([]);
    link.dispose();
  });

  it.each([{ call: "projectArchive" }, { call: "projectRestore" }] as const)(
    "sends $call with an op_id to a host with project-archive, and once more, same op_id, when it comes back with it",
    async (call) => {
      const fake = machine(["mac-a"]);
      fake.advertise("project-archive");
      const link = new ShellLink(fake.calls, 5);
      await settle();
      fake.answer(
        () => {
          fake.say({ kind: "gone" });
          return Promise.reject(new Error("host connection closed"));
        },
        () => Promise.resolve({ kind: "ok" }),
      );
      expect(await link.request(board(call))).toEqual({ kind: "ok" });
      expect(fake.sent).toHaveLength(2);
      expect(fake.sent[1]).toMatchObject({ call });
      expect(opIdOf(fake.sent[0])).toMatch(/.+/);
      expect(opIdOf(fake.sent[1])).toBe(opIdOf(fake.sent[0]));
      link.dispose();
    },
  );

  it.each([
    { call: { call: "projectArchive" }, done: "archived" },
    { call: { call: "projectRestore" }, done: "restored" },
  ] as const)("does not resend $call.call when the same host reconnects without project-archive", async ({ call, done }) => {
    const fake = machine(["mac-a"]);
    fake.advertise("project-archive");
    const link = new ShellLink(fake.calls, 5);
    await settle();
    fake.answer(() => {
      fake.advertise("question-dismiss");
      fake.say({ kind: "gone" });
      return Promise.reject(new Error("host connection closed"));
    });
    const request = board(call);
    await expect(link.request(request)).rejects.toThrow(new RegExp(`could not confirm whether the project was ${done}`, "i"));
    expect(fake.sent).toEqual([{ ...request, op_id: expect.any(String) }]);
    link.dispose();
  });

  // A thread, or a new name for the project over its threads, goes only to a host that advertises
  // project-threads. A thread's own rename goes to any host, and leaves `workspace` out.
  const THREAD: BoardCall = { call: "projectThreadStart", name: "Billing", fork: true };
  const WORKSPACE_RENAME: BoardCall = { call: "projectRename", name: "Site", workspace: true };

  it.each([THREAD, WORKSPACE_RENAME])("sends $call for threads only to a host with project-threads", async (call) => {
    const older = machine(["mac-a"]);
    older.advertise("project-archive", "routine-on-demand");
    const link = new ShellLink(older.calls, 5);
    await settle();
    await expect(link.request(board(call))).rejects.toThrow(/does not support project threads\. Nothing was sent/);
    expect(older.sent).toEqual([]);
    const plain = board({ call: "projectRename", name: "Site" });
    await expect(link.request(plain)).resolves.toEqual({ kind: "ok" });
    expect(older.sent).toEqual([{ ...plain, op_id: expect.any(String) }]);
    link.dispose();
  });

  it.each([
    { call: THREAD, done: "thread was started" },
    { call: WORKSPACE_RENAME, done: "project was renamed" },
  ])("sends $call.call for threads once more with its op_id only where the host still has project-threads", async ({ call, done }) => {
    for (const [again, sends] of [["project-threads", 2], ["project-archive", 1]] as const) {
      const fake = machine(["mac-a"]);
      fake.advertise("project-threads");
      const link = new ShellLink(fake.calls, 5);
      await settle();
      fake.answer(() => {
        fake.advertise(again);
        fake.say({ kind: "gone" });
        return Promise.reject(new Error("host connection closed"));
      });
      const { answer, error } = await outcome(link.request(board(call)));
      if (sends === 2) {
        expect(answer).toEqual({ kind: "ok" });
        expect(opIdOf(fake.sent[1])).toBe(opIdOf(fake.sent[0]));
      } else {
        expect(String(error)).toMatch(new RegExp(`could not confirm whether the ${done}`));
      }
      expect(fake.sent).toHaveLength(sends);
      expect(opIdOf(fake.sent[0])).toMatch(/.+/);
      link.dispose();
    }
  });

  it("never starts a thread again on another host, or on one that does not say which it is", async () => {
    for (const next of ["mac-b", ""]) {
      const fake = machine(["mac-a", next]);
      fake.advertise("project-threads");
      const link = new ShellLink(fake.calls, 5);
      await settle();
      const drop = new Error("host connection closed");
      fake.answer(() => {
        fake.say({ kind: "gone" });
        return Promise.reject(drop);
      });
      expect(await outcome(link.request(board(THREAD)))).toEqual({ answer: undefined, error: drop });
      expect(fake.sent).toHaveLength(1);
      link.dispose();
    }
  });

  it("is not sent again when the host answered, even with an error", async () => {
    const fake = machine(["mac-a"]);
    const link = new ShellLink(fake.calls, 5);
    await settle();
    const refused: HostResponse = { kind: "error", code: "io", message: "host connection closed" };
    fake.answer(() => Promise.resolve(refused));
    expect(await link.request(board({ call: "inbox" }))).toEqual(refused);
    await settle(30);
    expect(fake.sent).toHaveLength(1);
    link.dispose();
  });

  it("leaves a read alone: it has no op_id and is not sent again", async () => {
    const fake = machine(["mac-a"]);
    const link = new ShellLink(fake.calls, 5);
    await settle();
    const drop = new Error("host connection closed");
    fake.answer(() => {
      fake.say({ kind: "gone" });
      return Promise.reject(drop);
    });
    expect(await outcome(link.request(board({ call: "show" })))).toEqual({ answer: undefined, error: drop });
    await settle(30);
    expect(link.state().kind).toBe("connected");
    expect(fake.sent).toEqual([board({ call: "show" })]);
    link.dispose();
  });

  it("fails with the drop's own error, unsent, when the link comes back to another machine, is refused for good, paused or disposed", async () => {
    const drop = new Error("host connection closed");
    const dropping = (fake: ReturnType<typeof machine>) =>
      fake.answer(() => {
        fake.say({ kind: "gone" });
        return Promise.reject(drop);
      });

    // Another machine.
    const switched = machine(["mac-a", "mac-b"]);
    const one = new ShellLink(switched.calls, 5);
    await settle();
    dropping(switched);
    expect(await outcome(one.request(board({ call: "inbox" })))).toEqual({ answer: undefined, error: drop });
    expect(one.state()).toMatchObject({ kind: "connected", host: { hostId: "mac-b" } });
    expect(switched.sent).toHaveLength(1);
    one.dispose();

    // Refused for good.
    let refuse: string | null = null;
    const locked = machine(["mac-a"], () => refuse);
    const two = new ShellLink(locked.calls, 5);
    await settle();
    refuse = "SSH host key is unknown or changed: Host key verification failed";
    dropping(locked);
    expect(await outcome(two.request(board({ call: "inbox" })))).toEqual({ answer: undefined, error: drop });
    expect(two.state()).toMatchObject({ kind: "noHost", reason: "terminal" });
    expect(locked.sent).toHaveLength(1);
    two.dispose();

    // Paused while it waits (a host stopped on purpose): at once.
    const restarting = machine(["mac-a"]);
    const paused = new ShellLink(restarting.calls, 5);
    await settle();
    restarting.answer(() => Promise.reject(drop));
    const held = outcome(paused.request(board({ call: "inbox" })));
    await settle();
    paused.pauseReconnect();
    expect(await held).toEqual({ answer: undefined, error: drop });
    expect(restarting.sent).toHaveLength(1);
    paused.dispose();

    // Disposed while it waits: at once, not after the wait.
    const closing = machine(["mac-a"]);
    const three = new ShellLink(closing.calls, 5);
    await settle();
    closing.answer(() => Promise.reject(drop));
    const done = outcome(three.request(board({ call: "inbox" })));
    await settle();
    three.dispose();
    expect(await done).toEqual({ answer: undefined, error: drop });
    expect(closing.sent).toHaveLength(1);
  });

  it("is sent again only once: a second drop fails it", async () => {
    const fake = machine(["mac-a"]);
    const link = new ShellLink(fake.calls, 5);
    await settle();
    const first = new Error("host connection closed");
    const second = new Error("Host connection closed");
    const dropping = (error: Error) => () => {
      fake.say({ kind: "gone" });
      return Promise.reject(error);
    };
    fake.answer(dropping(first), dropping(second));
    expect(await outcome(link.request(board({ call: "taskDelete", task_id: "T-1" })))).toEqual({ answer: undefined, error: second });
    await settle(30);
    expect(link.state().kind).toBe("connected");
    expect(fake.sent).toHaveLength(2);
    expect(opIdOf(fake.sent[1])).toBe(opIdOf(fake.sent[0]));
    link.dispose();
  });

  it("fails with the drop's own error when the host is not back within ten seconds", async () => {
    vi.useFakeTimers();
    const fake = machine(["mac-a"]);
    const link = new ShellLink(fake.calls, 5);
    await vi.advanceTimersByTimeAsync(0);
    expect(link.state().kind).toBe("connected");
    const drop = new Error("this window is not connected to the host");
    fake.answer(() => Promise.reject(drop));
    const done = outcome(link.request(board({ call: "inbox" })));
    await vi.advanceTimersByTimeAsync(9_999);
    expect(fake.sent).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(await done).toEqual({ answer: undefined, error: drop });
    expect(fake.sent).toHaveLength(1);
    link.dispose();
  });

  it("gates read-only memorySearch before send and gives memorySave an op_id with reconnect gating", async () => {
    const fake = machine(["mac-a"]);
    fake.advertise("task-checks");
    const link = new ShellLink(fake.calls, 5);
    await settle();
    await expect(link.request(board({ call: "memorySearch", query: "auth" }))).rejects.toThrow(
      /does not support project memory\. Nothing was sent/,
    );
    await expect(
      link.request(board({ call: "memorySave", kind: "finding", topic: "gap", summary: "Missing check." })),
    ).rejects.toThrow(/does not support project memory\. Nothing was sent/);
    await expect(link.request(board({ call: "memoryWithdraw", handle: "M-1" }))).rejects.toThrow(
      /does not support project memory\. Nothing was sent/,
    );
    expect(fake.sent).toEqual([]);
    link.dispose();

    const ok = machine(["mac-a"]);
    ok.advertise("project-memory");
    const link2 = new ShellLink(ok.calls, 5);
    await settle();
    expect(await link2.request(board({ call: "memorySearch", query: "auth" }))).toEqual({ kind: "ok" });
    expect(opIdOf(ok.sent[0])).toBeUndefined();

    // Durable memorySave gets an op_id and replays once with the same op_id if project-memory persists.
    ok.answer(
      () => {
        ok.say({ kind: "gone" });
        return Promise.reject(new Error("host connection closed"));
      },
      () => Promise.resolve({ kind: "ok" }),
    );
    const saveCall: BoardCall = { call: "memorySave", kind: "decision", topic: "choice", summary: "Use metric." };
    expect(await link2.request(board(saveCall))).toEqual({ kind: "ok" });
    expect(ok.sent).toHaveLength(3);
    expect(opIdOf(ok.sent[1])).toMatch(/.+/);
    expect(opIdOf(ok.sent[2])).toBe(opIdOf(ok.sent[1]));

    // Durable memoryWithdraw gets an op_id and replays once with the same op_id if project-memory persists.
    ok.answer(
      () => {
        ok.say({ kind: "gone" });
        return Promise.reject(new Error("host connection closed"));
      },
      () => Promise.resolve({ kind: "ok" }),
    );
    const withdrawCall: BoardCall = { call: "memoryWithdraw", handle: "M-1" };
    expect(await link2.request(board(withdrawCall))).toEqual({ kind: "ok" });
    expect(ok.sent).toHaveLength(5);
    expect(opIdOf(ok.sent[3])).toMatch(/.+/);
    expect(opIdOf(ok.sent[4])).toBe(opIdOf(ok.sent[3]));

    // Reconnect without project-memory refuses replay cleanly for save.
    ok.answer(() => {
      ok.advertise("task-checks");
      ok.say({ kind: "gone" });
      return Promise.reject(new Error("host connection closed"));
    });
    await expect(link2.request(board(saveCall))).rejects.toThrow(/could not confirm whether the memory entry was saved/i);
    expect(ok.sent).toHaveLength(6);
    link2.dispose();

    // Reconnect without project-memory refuses replay cleanly for withdraw.
    const ok3 = machine(["mac-a"]);
    ok3.advertise("project-memory");
    const link3 = new ShellLink(ok3.calls, 5);
    await settle();
    ok3.answer(() => {
      ok3.advertise("task-checks");
      ok3.say({ kind: "gone" });
      return Promise.reject(new Error("host connection closed"));
    });
    await expect(link3.request(board(withdrawCall))).rejects.toThrow(
      /could not confirm whether the memory entry was withdrawn/i,
    );
    expect(ok3.sent).toHaveLength(1);
    link3.dispose();
  });

  it("gates taskNew checks/blind and taskEdit checks on task-checks before send and replay", async () => {
    const fake = machine(["mac-a"]);
    fake.advertise("project-memory");
    const link = new ShellLink(fake.calls, 5);
    await settle();
    const gated: BoardCall[] = [
      { call: "taskNew", title: "Review", brief: "Check", assignee: null, tier: null, role: null, checks: ["T-1"] },
      { call: "taskNew", title: "Blind", brief: "Check", assignee: null, tier: null, role: null, blind: true },
      { call: "taskEdit", task_id: "T-2", checks: [] },
    ];
    for (const call of gated) {
      await expect(link.request(board(call))).rejects.toThrow(/does not support check references or blind tasks/);
    }
    expect(fake.sent).toEqual([]);
    // Plain taskNew / taskEdit without checks/blind still go through without task-checks.
    await link.request(board({ call: "taskNew", title: "Plain", brief: "Go", assignee: null, tier: null, role: null }));
    await link.request(board({ call: "taskEdit", task_id: "T-2", brief: "Updated" }));
    expect(fake.sent).toHaveLength(2);
    link.dispose();

    const replay = machine(["mac-a"]);
    replay.advertise("task-checks");
    const link2 = new ShellLink(replay.calls, 5);
    await settle();
    replay.answer(() => {
      replay.advertise("project-memory");
      replay.say({ kind: "gone" });
      return Promise.reject(new Error("host connection closed"));
    });
    await expect(
      link2.request(board({ call: "taskEdit", task_id: "T-2", checks: ["T-1"] })),
    ).rejects.toThrow(/could not confirm whether the task was updated/i);
    expect(replay.sent).toHaveLength(1);
    link2.dispose();
  });

  it("gates non-empty taskNew specs on task-spec-links before send and replay", async () => {
    const plain: BoardCall = { call: "taskNew", title: "Work", brief: "Do it", assignee: null, tier: null, role: null };
    const linked = { ...plain, specs: ["demo"] };
    const fake = machine(["mac-a"]);
    fake.advertise("task-checks", "native-specs");
    const link = new ShellLink(fake.calls, 5);
    await settle();
    await expect(link.request(board(linked))).rejects.toThrow(/does not support linking specs/);
    await expect(link.request(board({ ...linked, blind: true }))).rejects.toThrow(/does not support linking specs/);
    expect(fake.sent).toEqual([]);
    await link.request(board(plain));
    await link.request(board({ ...plain, specs: [] }));
    expect(fake.sent).toHaveLength(2);
    for (const sent of fake.sent) {
      expect(sent.op).toBe("board");
      if (sent.op === "board" && sent.call.call === "taskNew") {
        expect("specs" in sent.call).toBe(false);
      }
    }
    link.dispose();

    const replay = machine(["mac-a"]);
    replay.advertise("task-spec-links");
    const link2 = new ShellLink(replay.calls, 5);
    await settle();
    await expect(link2.request(board({ ...linked, blind: true }))).rejects.toThrow(/does not support check references/);
    replay.answer(() => {
      replay.advertise("native-specs");
      replay.say({ kind: "gone" });
      return Promise.reject(new Error("host connection closed"));
    });
    await expect(link2.request(board(linked))).rejects.toThrow(/could not confirm whether the task was created/i);
    expect(replay.sent).toHaveLength(1);
    link2.dispose();
  });

  it("does not replay a linked task when the reconnected host has no identity", async () => {
    const fake = machine(["mac-a", ""]);
    fake.advertise("task-spec-links");
    const link = new ShellLink(fake.calls, 5);
    await settle();
    const drop = new Error("host connection closed");
    fake.answer(() => {
      fake.say({ kind: "gone" });
      return Promise.reject(drop);
    });
    const call: BoardCall = {
      call: "taskNew", title: "Work", brief: "Do it", assignee: null, tier: null, role: null, specs: ["demo"],
    };
    expect(await outcome(link.request(board(call)))).toEqual({ answer: undefined, error: drop });
    expect(fake.sent).toHaveLength(1);
    link.dispose();
  });

  it("requires both capabilities before sending or replaying a taskFinish with an outcome and memory", async () => {
    const memory = { kind: "verification" as const, topic: "test" as const, verdict: "fail" as const };
    const calls: BoardCall[] = [
      { call: "taskFinish", task_id: "T-1", result: "Partial.", outcome: "partial", memory },
      { call: "taskFinish", task_id: "T-2", result: "Blocked.", outcome: "blocked", memory },
    ];

    // Missing project-memory while task-outcomes is present -> refused before send.
    const onlyOutcomes = machine(["mac-a"]);
    onlyOutcomes.advertise("task-outcomes");
    const link1 = new ShellLink(onlyOutcomes.calls, 5);
    await settle();
    for (const call of calls) {
      await expect(link1.request(board(call))).rejects.toThrow(/does not support project memory/);
    }
    expect(onlyOutcomes.sent).toEqual([]);
    link1.dispose();

    // Missing task-outcomes while project-memory is present -> refused before send.
    const onlyMemory = machine(["mac-a"]);
    onlyMemory.advertise("project-memory");
    const link2 = new ShellLink(onlyMemory.calls, 5);
    await settle();
    for (const call of calls) {
      await expect(link2.request(board(call))).rejects.toThrow(/does not support partial or blocked task outcomes/);
    }
    expect(onlyMemory.sent).toEqual([]);
    link2.dispose();

    // Both present initially -> sent; reconnect drops either capability -> replay refused.
    for (const [dropped, pattern] of [
      [["task-outcomes"], /could not confirm whether the task was finished or its memory saved/i],
      [["project-memory"], /could not confirm whether the first try was applied/i],
    ] as const) {
      const both = machine(["mac-a"]);
      both.advertise("task-outcomes", "project-memory");
      const link3 = new ShellLink(both.calls, 5);
      await settle();
      both.answer(() => {
        both.advertise(...dropped);
        both.say({ kind: "gone" });
        return Promise.reject(new Error("host connection closed"));
      });
      await expect(link3.request(board(calls[0]!))).rejects.toThrow(pattern);
      expect(both.sent).toHaveLength(1);
      link3.dispose();
    }
  });

  it("gates hostCapabilities*, browserAuth*/browserViewer*, browserRun/Diagnose, and nativeSpec* on capabilities and op_id", async () => {
    const bare = machine(["mac-a"]);
    const link = new ShellLink(bare.calls, 5);
    await settle();

    // HostRequest::HostCapabilities* gated on host-capabilities
    for (const req of [
      { op: "hostCapabilitiesGet" } as HostRequest,
      { op: "hostCapabilitiesSet", browser_use: "consensflow" } as HostRequest,
      { op: "hostCapabilitiesVerify" } as HostRequest,
    ]) {
      await expect(link.request(req)).rejects.toThrow(/does not support host capability settings\. Nothing was sent/);
    }

    // HostRequest::BrowserAuth* & BrowserViewer* gated on browser-use
    for (const req of [
      { op: "browserAuthStatus" } as HostRequest,
      { op: "browserAuthOpen" } as HostRequest,
      { op: "browserAuthResume" } as HostRequest,
      { op: "browserAuthStop" } as HostRequest,
      { op: "browserAuthClear" } as HostRequest,
      { op: "browserLoginDismiss", request_id: "login-1" } as HostRequest,
      { op: "browserViewerStart" } as HostRequest,
      { op: "browserViewerInput", viewer_id: "v-1", event: { kind: "mouseMove", x: 1, y: 2 } } as HostRequest,
      { op: "browserViewerStop", viewer_id: "v-1" } as HostRequest,
    ]) {
      await expect(link.request(req)).rejects.toThrow(/does not support CF4 browser use\. Nothing was sent/);
    }

    // BoardCall::BrowserRun & BrowserDiagnose gated on browser-use
    for (const call of [
      { call: "browserRun", target: "isolated", action: { action: "inspect" } } as BoardCall,
      { call: "browserDiagnose", target: "isolated", kind: "lighthousePerformanceSeo" } as BoardCall,
    ]) {
      await expect(link.request(board(call))).rejects.toThrow(/does not support CF4 browser use\. Nothing was sent/);
    }

    // BoardCall::NativeSpec* gated on native-specs
    for (const call of [
      { call: "nativeSpecList" } as BoardCall,
      { call: "nativeSpecGet", slug: "auth" } as BoardCall,
      { call: "nativeSpecExport" } as BoardCall,
      { call: "nativeSpecCreate", slug: "auth", title: "Auth", priority: "high", objective: "", body_md: "" } as BoardCall,
      { call: "nativeSpecUpdate", slug: "auth", title: "Auth v2" } as BoardCall,
      { call: "nativeSpecSetStatus", slug: "auth", status: "paused" } as BoardCall,
      { call: "nativeSpecCriterionAccept", slug: "auth", seq: 1, accepted: true } as BoardCall,
      { call: "nativeSpecLinkTask", slug: "auth", task_id: "T-1" } as BoardCall,
      { call: "nativeSpecUnlinkTask", slug: "auth", task_id: "T-1" } as BoardCall,
      { call: "nativeSpecLinkMemory", slug: "auth", handle: "M-1" } as BoardCall,
      { call: "nativeSpecUnlinkMemory", slug: "auth", handle: "M-1" } as BoardCall,
    ]) {
      await expect(link.request(board(call))).rejects.toThrow(/does not support native specs\. Nothing was sent/);
    }
    expect(bare.sent).toEqual([]);
    link.dispose();

    // When all 3 capabilities are advertised: requests pass through; durable NativeSpec writes get op_id; reads/browser do not.
    const full = machine(["mac-a"]);
    full.advertise("host-capabilities", "browser-use", "native-specs");
    const link2 = new ShellLink(full.calls, 5);
    await settle();

    await expect(link2.request({ op: "hostCapabilitiesGet" })).resolves.toEqual({ kind: "ok" });
    await expect(link2.request({ op: "browserAuthStatus" })).resolves.toEqual({ kind: "ok" });
    await expect(
      link2.request(board({ call: "browserRun", target: "isolated", action: { action: "inspect" } })),
    ).resolves.toEqual({ kind: "ok" });
    await expect(link2.request(board({ call: "nativeSpecList" }))).resolves.toEqual({ kind: "ok" });
    expect(opIdOf(full.sent[2])).toBeUndefined();
    expect(opIdOf(full.sent[3])).toBeUndefined();

    // Durable NativeSpec write receives op_id and refuses replay if reconnect drops native-specs.
    full.answer(() => {
      full.advertise("host-capabilities", "browser-use");
      full.say({ kind: "gone" });
      return Promise.reject(new Error("host connection closed"));
    });
    await expect(
      link2.request(board({ call: "nativeSpecSetStatus", slug: "auth", status: "paused" })),
    ).rejects.toThrow(/could not confirm whether the spec change was saved/i);
    expect(opIdOf(full.sent[4])).toMatch(/.+/);
    expect(full.sent).toHaveLength(5);
    link2.dispose();
  });

  it("sends routine calls only to a host with routines, and replays a change only to the same host", async () => {
    const schedule = { days: ["monday"], times: ["09:00"], timezone: "Europe/Bucharest" } satisfies RoutineSchedule;
    const routine = { name: "Check", prompt: "Look.", members: ["c1"], coordinated: false, schedule, timeoutMinutes: 45, enabled: true };
    const reads: BoardCall[] = [{ call: "routineList" }, { call: "routineRuns", id: 1 }, { call: "routinePreview", schedule }];
    const changes: BoardCall[] = [
      { call: "routineSave", routine },
      { call: "routineSetEnabled", id: 1, enabled: false },
      { call: "routineRemove", id: 1 },
      { call: "routineRunNow", id: 1 },
    ];
    const draft: BoardCall = { call: "routineDraft", routine };
    const bare = machine(["mac-a"]);
    const old = new ShellLink(bare.calls, 5);
    await settle();
    for (const call of [...reads, ...changes]) {
      await expect(old.request(board(call))).rejects.toThrow(/does not support routines\. Nothing was sent/);
    }
    await expect(old.request(board(draft))).rejects.toThrow(/does not support routine drafts\. Nothing was sent/);
    expect(bare.sent).toEqual([]);
    old.dispose();

    const drop = new Error("host connection closed");
    for (const call of [...changes, draft]) {
      for (const [hostIds, sent] of [
        [["mac-a", "mac-a"], 2],
        [["mac-a", ""], 1],
      ] as const) {
        const fake = machine([...hostIds]);
        fake.advertise("routines", "routine-draft");
        const link = new ShellLink(fake.calls, 5);
        await settle();
        fake.answer(
          () => {
            fake.say({ kind: "gone" });
            return Promise.reject(drop);
          },
          () => Promise.resolve({ kind: "ok" }),
        );
        await outcome(link.request(board(call)));
        expect(fake.sent).toHaveLength(sent);
        expect(opIdOf(fake.sent[0])).toMatch(/.+/);
        link.dispose();
      }
    }
  });

  it("sends an on-demand routine only to a host that takes one", async () => {
    const onDemand = { days: [], times: [], timezone: " " } satisfies RoutineSchedule;
    const routine = { name: "Audit", prompt: "Look.", members: ["c1"], coordinated: false, schedule: onDemand, timeoutMinutes: 45, enabled: false };
    const older = machine(["mac-a"]);
    older.advertise("routines", "routine-draft");
    const old = new ShellLink(older.calls, 5);
    await settle();
    for (const call of ["routineSave", "routineDraft"] as const) {
      await expect(old.request(board({ call, routine }))).rejects.toThrow(/does not support on-demand routines\. Nothing was sent/);
    }
    expect(older.sent).toEqual([]);
    // A routine with any part of a schedule is the host's to check.
    for (const part of [{ days: ["monday"] }, { times: ["09:00"] }, { timezone: "UTC" }] satisfies Partial<RoutineSchedule>[]) {
      await outcome(old.request(board({ call: "routineSave", routine: { ...routine, schedule: { ...onDemand, ...part } } })));
    }
    expect(older.sent).toHaveLength(3);
    old.dispose();

    const newer = machine(["mac-a"]);
    newer.advertise("routines", "routine-draft", "routine-on-demand");
    const link = new ShellLink(newer.calls, 5);
    await settle();
    for (const call of ["routineSave", "routineDraft"] as const) await outcome(link.request(board({ call, routine })));
    expect(newer.sent).toHaveLength(2);
    link.dispose();

    // Dropped mid-call and reconnected to a host without routine-on-demand: never resent.
    const drop = new Error("host connection closed");
    const downgrade = machine(["mac-a", "mac-a"]);
    downgrade.advertise("routines", "routine-draft", "routine-on-demand");
    const droppedLink = new ShellLink(downgrade.calls, 5);
    await settle();
    downgrade.answer(
      () => {
        downgrade.advertise("routines", "routine-draft");
        downgrade.say({ kind: "gone" });
        return Promise.reject(drop);
      },
      () => Promise.resolve({ kind: "ok" }),
    );
    await expect(droppedLink.request(board({ call: "routineSave", routine }))).rejects.toThrow(
      /The reconnected host does not support on-demand routines\. It was not sent again/,
    );
    expect(downgrade.sent).toHaveLength(1);
    droppedLink.dispose();
  });

  it("gates hostBrowserProvision on host-capabilities, and never sends it again on a reconnect", async () => {
    const provision: HostRequest = { op: "hostBrowserProvision" };
    const bare = machine(["mac-a"]);
    const old = new ShellLink(bare.calls, 5);
    await settle();
    await expect(old.request(provision)).rejects.toThrow(/does not support host capability settings\. Nothing was sent/);
    expect(bare.sent).toEqual([]);
    old.dispose();

    // A host that keeps a CF4 browser, and no capability settings, is not asked either.
    const browserOnly = machine(["mac-a"]);
    browserOnly.advertise("browser-use");
    const other = new ShellLink(browserOnly.calls, 5);
    await settle();
    await expect(other.request(provision)).rejects.toThrow(/does not support host capability settings\. Nothing was sent/);
    expect(browserOnly.sent).toEqual([]);
    other.dispose();

    const fake = machine(["mac-a", "mac-a"]);
    fake.advertise("host-capabilities");
    const link = new ShellLink(fake.calls, 5);
    await settle();
    await expect(link.request(provision)).resolves.toEqual({ kind: "ok" });
    // Sent as asked: no op_id, for the host has no change of the board to apply once.
    expect(fake.sent).toEqual([provision]);

    // The connection goes while the host installs: the install is the host's to finish, and is not asked for twice.
    const drop = new Error("host connection closed");
    fake.answer(() => {
      fake.say({ kind: "gone" });
      return Promise.reject(drop);
    });
    expect(await outcome(link.request(provision))).toEqual({ answer: undefined, error: drop });
    await settle(30);
    expect(link.state()).toMatchObject({ kind: "connected", host: { hostId: "mac-a" } });
    expect(fake.sent).toEqual([provision, provision]);
    link.dispose();
  });

  it("gates browserLoginDismiss on browser-use, and sends it as asked to a host that keeps a CF4 browser", async () => {
    const dismiss: HostRequest = { op: "browserLoginDismiss", request_id: "login-1" };
    // A host with capability settings and no CF4 browser has no login request to dismiss.
    const settingsOnly = machine(["mac-a"]);
    settingsOnly.advertise("host-capabilities");
    const old = new ShellLink(settingsOnly.calls, 5);
    await settle();
    await expect(old.request(dismiss)).rejects.toThrow(/does not support CF4 browser use\. Nothing was sent/);
    expect(settingsOnly.sent).toEqual([]);
    old.dispose();

    const fake = machine(["mac-a"]);
    fake.advertise("browser-use");
    const link = new ShellLink(fake.calls, 5);
    await settle();
    await expect(link.request(dismiss)).resolves.toEqual({ kind: "ok" });
    expect(fake.sent).toEqual([dismiss]);
    link.dispose();
  });

  it("never replays browserRun or browserDiagnose on disconnect even when caller supplies a manual op_id", async () => {
    const fake = machine(["mac-a", "mac-a"]);
    fake.advertise("browser-use");
    const link = new ShellLink(fake.calls, 5);
    await settle();

    const drop = new Error("host connection closed");
    for (const call of [
      { call: "browserRun", target: "isolated", action: { action: "inspect" } } as BoardCall,
      { call: "browserDiagnose", target: "isolated", kind: "internalTraceMetrics" } as BoardCall,
    ]) {
      const sentBefore = fake.sent.length;
      fake.answer(() => {
        fake.say({ kind: "gone" });
        return Promise.reject(drop);
      });
      const res = await outcome(
        link.request({
          op: "board",
          member: null,
          project: "demo",
          session: null,
          op_id: "manual-browser-op-id",
          call,
        }),
      );
      expect(res).toEqual({ answer: undefined, error: drop });
      await settle(30);
      expect(link.state().kind).toBe("connected");
      expect(fake.sent).toHaveLength(sentBefore + 1);
    }
    link.dispose();
  });

  it("requires strictly matching non-empty hostId on reconnect replay for nativeSpec* and W2B mutations", async () => {
    const drop = new Error("host connection closed");
    const setStatus: BoardCall = { call: "nativeSpecSetStatus", slug: "auth", status: "paused" };

    // A -> "", "" -> B, A -> B: ALL MUST refuse replay even when native-specs capability matches.
    for (const hostIds of [
      ["mac-a", ""],
      ["", "mac-b"],
      ["mac-a", "mac-b"],
    ]) {
      const fake = machine(hostIds);
      fake.advertise("native-specs");
      const link = new ShellLink(fake.calls, 5);
      await settle();
      fake.answer(
        () => {
          fake.say({ kind: "gone" });
          return Promise.reject(drop);
        },
        () => Promise.resolve({ kind: "ok" }),
      );
      expect(await outcome(link.request(board(setStatus)))).toEqual({ answer: undefined, error: drop });
      await settle(30);
      expect(fake.sent).toHaveLength(1);
      link.dispose();
    }

    // A -> A: replays once with the exact same op_id.
    const same = machine(["mac-a", "mac-a"]);
    same.advertise("native-specs");
    const okLink = new ShellLink(same.calls, 5);
    await settle();
    same.answer(
      () => {
        same.say({ kind: "gone" });
        return Promise.reject(drop);
      },
      () => Promise.resolve({ kind: "ok" }),
    );
    expect(await okLink.request(board(setStatus))).toEqual({ kind: "ok" });
    expect(same.sent).toHaveLength(2);
    expect(opIdOf(same.sent[0])).toMatch(/.+/);
    expect(opIdOf(same.sent[1])).toBe(opIdOf(same.sent[0]));
    okLink.dispose();

    // W2B memorySave also refuses replay on A -> "".
    const w2b = machine(["mac-a", ""]);
    w2b.advertise("project-memory");
    const w2bLink = new ShellLink(w2b.calls, 5);
    await settle();
    w2b.answer(
      () => {
        w2b.say({ kind: "gone" });
        return Promise.reject(drop);
      },
      () => Promise.resolve({ kind: "ok" }),
    );
    expect(
      await outcome(
        w2bLink.request(board({ call: "memorySave", kind: "finding", topic: "gap", summary: "Keep strict id." })),
      ),
    ).toEqual({ answer: undefined, error: drop });
    await settle(30);
    expect(w2b.sent).toHaveLength(1);
    w2bLink.dispose();
  });

  it("gates computer-use capability and never replays desktop calls", async () => {
    const fake = machine(["mac-a", "mac-a"]);
    const link = new ShellLink(fake.calls, 5);
    await settle();

    // Without the capability, desktop host requests are rejected locally.
    await expect(link.request({ op: "desktopLeaseStatus" })).rejects.toThrow(/does not support CF4 computer use/i);
    await expect(
      link.request({ op: "desktopSuperviseArm", expected_host_id: "mac-a", expected_boot_id: "boot-1" }),
    ).rejects.toThrow(/does not support CF4 computer use/i);
    expect(fake.sent).toEqual([]);
    link.dispose();

    const drop = new Error("host connection closed");
    // Desktop non-replayable calls (`desktopRun`, `desktopDone`) never replay on disconnect.
    const cu = machine(["mac-a", "mac-a"]);
    cu.advertise("computer-use");
    const cuLink = new ShellLink(cu.calls, 5);
    await settle();
    for (const call of [{ call: "desktopRun", op: { op: "listApps" } }, { call: "desktopDone" }] as const) {
      const before = cu.sent.length;
      cu.answer(() => {
        cu.say({ kind: "gone" });
        return Promise.reject(drop);
      });
      expect(await outcome(cuLink.request(board(call)))).toEqual({ answer: undefined, error: drop });
      await settle(30);
      expect(cu.sent).toHaveLength(before + 1);
    }
    cuLink.dispose();
  });

  it("gates projectStart sessions and memberAdd session_id on continue-session-id before send and replay", async () => {
    const plainStart: BoardCall = {
      call: "projectStart",
      dir: "/work/p",
      name: "p",
      members: [{ name: "chief", role: "chief", harness: "muse", model: null, effort: null, read: null, args: [], tier: null }],
    };
    const resumedStart: BoardCall = {
      ...plainStart,
      sessions: [{ member: "chief", sessionId: "019bca11-1234-7abc-8000-0123456789ab" }],
    };
    const plainHire: BoardCall = {
      call: "memberAdd",
      name: "counsel",
      role: "counsel",
      tier: null,
      harness: "pi",
      model: null,
      effort: null,
      read: null,
      args: [],
    };
    const resumedHire: BoardCall = { ...plainHire, session_id: "sess-1" };

    // Older host without continue-session-id rejects non-empty sessions and any defined session_id before sending.
    const older = machine(["mac-a"]);
    older.advertise("task-spec-links", "native-specs");
    const link = new ShellLink(older.calls, 5);
    await settle();
    await expect(link.request(board(resumedStart))).rejects.toThrow(/does not support continuing an existing session ID/);
    await expect(link.request(board(resumedHire))).rejects.toThrow(/does not support continuing an existing session ID/);
    await expect(link.request(board({ ...plainHire, session_id: "" }))).rejects.toThrow(
      /does not support continuing an existing session ID/,
    );
    expect(older.sent).toEqual([]);

    // Plain calls and empty/undefined session fields pass through normalized without wire fields.
    await link.request(board(plainStart));
    await link.request(board({ ...plainStart, sessions: [] }));
    await link.request(board(plainHire));
    await link.request(board({ ...plainHire, session_id: undefined } as unknown as BoardCall));
    expect(older.sent).toHaveLength(4);
    for (const sent of older.sent) {
      expect(sent.op).toBe("board");
      if (sent.op === "board" && sent.call.call === "projectStart") {
        expect("sessions" in sent.call).toBe(false);
      }
      if (sent.op === "board" && sent.call.call === "memberAdd") {
        expect("session_id" in sent.call).toBe(false);
      }
    }
    link.dispose();

    // Same host keeping continue-session-id replays once with the same op_id.
    const drop = new Error("host connection closed");
    for (const call of [resumedStart, resumedHire]) {
      const same = machine(["mac-a", "mac-a"]);
      same.advertise("continue-session-id");
      const okLink = new ShellLink(same.calls, 5);
      await settle();
      same.answer(
        () => {
          same.say({ kind: "gone" });
          return Promise.reject(drop);
        },
        () => Promise.resolve({ kind: "ok" }),
      );
      expect(await okLink.request(board(call))).toEqual({ kind: "ok" });
      expect(same.sent).toHaveLength(2);
      expect(opIdOf(same.sent[0])).toMatch(/.+/);
      expect(opIdOf(same.sent[1])).toBe(opIdOf(same.sent[0]));
      okLink.dispose();
    }

    // Reconnecting without continue-session-id refuses replay cleanly for both projectStart and memberAdd.
    for (const [call, pattern] of [
      [resumedStart, /could not confirm whether the project was started/i],
      [resumedHire, /could not confirm whether the member was hired/i],
    ] as const) {
      const downgraded = machine(["mac-a", "mac-a"]);
      downgraded.advertise("continue-session-id");
      const link2 = new ShellLink(downgraded.calls, 5);
      await settle();
      downgraded.answer(() => {
        downgraded.advertise("task-spec-links");
        downgraded.say({ kind: "gone" });
        return Promise.reject(drop);
      });
      await expect(link2.request(board(call))).rejects.toThrow(pattern);
      expect(downgraded.sent).toHaveLength(1);
      link2.dispose();
    }

    // Reconnecting with missing or different hostId never replays.
    for (const hosts of [
      ["mac-a", ""],
      ["mac-a", "mac-b"],
    ]) {
      for (const call of [resumedStart, resumedHire]) {
        const strict = machine(hosts);
        strict.advertise("continue-session-id");
        const link3 = new ShellLink(strict.calls, 5);
        await settle();
        strict.answer(() => {
          strict.say({ kind: "gone" });
          return Promise.reject(drop);
        });
        expect(await outcome(link3.request(board(call)))).toEqual({ answer: undefined, error: drop });
        expect(strict.sent).toHaveLength(1);
        link3.dispose();
      }
    }
  });
});
