import { useEffect, useState } from "react";
import type { MemberView } from "../../bindings/MemberView";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { Dialog } from "../parts";

/**
 * A Chief's or a lead's history (cf4 history --of): what you and it said in each of its
 * conversations, the one it is in and those a Switch ended, kept by the board from its harness's
 * record, with its reasoning where its harness wrote it readably and what was written on the
 * board meanwhile, its tool calls too when you ask for them (--tools); a page at a time, the
 * newest first, or what of it holds some words. What could not be kept, or is not told, is said
 * in each conversation's heading.
 */
export function HistoryDialog({ bridge, project, member, onClose }: { bridge: Bridge; project: string; member: MemberView; onClose: () => void }) {
  const who = member.role === "chief" ? "the Chief" : member.name;
  const [asked, setAsked] = useState<{ page: number; find: string | null; tools: boolean }>({ page: 1, find: null, tools: false });
  const [words, setWords] = useState("");
  const [text, setText] = useState<string | null>(null);
  const [pages, setPages] = useState(1);
  const [refusal, setRefusal] = useState<string | null>(null);
  useEffect(() => {
    let gone = false;
    void ask(bridge, project, { call: "history", of: member.name, page: asked.page, find: asked.find, tools: asked.tools }).then((answer) => {
      if (gone) {
        return;
      }
      if (answer.ok && answer.reply.reply === "history") {
        setText(answer.reply.text);
        setPages(Math.max(1, answer.reply.pages));
        setRefusal(null);
      } else {
        setRefusal(answer.ok ? `the host answered ${answer.reply.reply}` : answer.why);
      }
    });
    return () => {
      gone = true;
    };
  }, [bridge, project, member.name, asked]);
  return (
    <Dialog labelledBy="history-title" onClose={onClose}>
      <div className="dialog-form history">
        <h2 id="history-title">History of {who}</h2>
        <p className="dialog-help">
          What you and {member.name} said in each of its conversations, kept by the board from its harness&apos;s record, with its reasoning where its harness wrote it and what was written on the board meanwhile. It reads the same with cf4 history; a new {member.role === "chief" ? "Chief" : "lead"} after a Switch reads it there.
        </p>
        <form
          className="history-find"
          onSubmit={(event) => {
            event.preventDefault();
            const find = words.trim();
            setAsked({ ...asked, page: 1, find: find === "" ? null : find });
          }}
        >
          <input aria-label={`Find in ${member.name}'s history`} placeholder="Words to find" value={words} onChange={(event) => setWords(event.target.value)} />
          <button type="submit" className="quiet-button">
            Find
          </button>
          {asked.find !== null ? (
            <button
              type="button"
              className="quiet-button"
              onClick={() => {
                setWords("");
                setAsked({ ...asked, page: 1, find: null });
              }}
            >
              All of it
            </button>
          ) : null}
          <label className="history-tools">
            <input type="checkbox" aria-label="Tool calls too" checked={asked.tools} onChange={(event) => setAsked({ ...asked, page: 1, tools: event.target.checked })} />
            Tool calls too
          </label>
        </form>
        {refusal ? (
          <p className="dialog-refusal" role="alert">
            {refusal}
          </p>
        ) : null}
        {text !== null ? <pre className="history-text">{text}</pre> : <p className="dialog-note">Reading…</p>}
        <div className="dialog-actions">
          <button type="button" className="quiet-button" disabled={asked.page >= pages} onClick={() => setAsked({ ...asked, page: asked.page + 1 })}>
            Older
          </button>
          <button type="button" className="quiet-button" disabled={asked.page <= 1} onClick={() => setAsked({ ...asked, page: asked.page - 1 })}>
            Newer
          </button>
          <button type="button" className="primary-button" onClick={onClose}>
            Close
          </button>
        </div>
      </div>
    </Dialog>
  );
}
