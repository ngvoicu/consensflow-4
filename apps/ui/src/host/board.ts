// One call on a project's board, as the person, and what came back.

import type { BoardCall } from "../bindings/BoardCall";
import type { BoardReply } from "../bindings/BoardReply";
import type { Bridge } from "./bridge";

/** The board's answer, or why there is none. */
export type Asked = { ok: true; reply: BoardReply } | { ok: false; why: string };

export async function ask(bridge: Bridge, project: string | null, call: BoardCall, expectedConnectionGen?: number): Promise<Asked> {
  try {
    const answer = await bridge.request({ op: "board", member: null, project, call, session: null }, expectedConnectionGen);
    if (answer.kind === "board") {
      return { ok: true, reply: answer.reply };
    }
    if (answer.kind === "error") {
      return { ok: false, why: answer.message };
    }
    return { ok: false, why: `the host answered ${answer.kind}` };
  } catch (error) {
    return { ok: false, why: error instanceof Error ? error.message : String(error) };
  }
}
