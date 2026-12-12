import type { BoardView } from "../bindings/BoardView";
import type { MemberView } from "../bindings/MemberView";
import { useCooldownNow } from "./hooks";
import { CELL_HOLDS } from "./lanes";
import { allowsBackup } from "./roles";
import { cooldownDetails, cooldownMember, restingNames } from "./words";

function reports(members: readonly MemberView[], nowMs: number) {
  return members.flatMap((member) => {
    const cooldown = cooldownDetails(member, nowMs);
    return cooldown ? [{ member, cooldown }] : [];
  });
}

/** The collapsed column is one narrow button. Keep the count readable even when the names overflow. */
export function BoardRailReports({ members }: { members: readonly MemberView[] }) {
  const nowMs = useCooldownNow(members);
  const rows = reports(members, nowMs);
  if (!rows.length) return null;
  const grouped = new Map<string, string[]>();
  for (const { member, cooldown } of rows) {
    const names = grouped.get(cooldown.reason) ?? [];
    names.push(`@${member.name}`);
    grouped.set(cooldown.reason, names);
  }
  return (
    <span className="board-rail-report">
      <span>{rows.length === 1 ? "Reported" : `${rows.length} members`} · </span>
      <span>{Array.from(grouped, ([reason, names]) => `${reason} · ${names.join(", ")}`).join(" / ")}</span>
    </span>
  );
}

/** Visible even when a role is folded or a member's row is below the fold. A shared
 * cooldown does not tell us which member actually received a refusal. */
export function Cooldowns({ board, nowMs }: { board: BoardView; nowMs: number }) {
  const inLine = new Map<string, string[]>();
  for (const task of board.tasks) {
    if (task.state !== "lined") continue;
    for (const name of restingNames(task, nowMs)) {
      const ids = inLine.get(name) ?? [];
      ids.push(task.id);
      inLine.set(name, ids);
    }
  }
  const rows = reports(board.members, nowMs).map(({ member, cooldown }) => {
    const waiting = inLine.get(member.name);
    const noBackup = member.backupOf === null && allowsBackup(member.role) && !board.members.some((one) => one.backupOf === member.name);
    return (
      <li key={member.name}>
        <span className="cooldown-member">
          {cooldownMember(member.name, member)}
          {noBackup ? <span className="cooldown-backup"> No backup</span> : null}
          {waiting ? <span className="cooldown-tasks">{waiting.length > CELL_HOLDS ? `${waiting.length} tasks` : waiting.join(", ")} in line</span> : null}
        </span>
        <strong>Reported · {cooldown.reason}</strong>
        {cooldown.pause ? <span>{cooldown.pause}</span> : null}
        {cooldown.reset ? <span className="cooldown-reset">{cooldown.reset}</span> : null}
      </li>
    );
  });
  return rows.length ? <ul className="board-cooldowns" aria-label="Member reports">{rows}</ul> : null;
}
