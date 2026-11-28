import { useEffect, useState } from "react";
import type { TaskView } from "../bindings/TaskView";
import type { Link } from "../host/link";
import { Columns, Staff, TaskList } from "./Board";
import { Dock } from "./Dock";
import { useBoard, useLinkState, useProjects } from "./hooks";
import { Button, Problem } from "./parts";
import { InboxSheet, NewTaskSheet } from "./Sheets";
import { TaskSheet } from "./TaskSheet";

/** The window: projects, one project's board, and its terminals. */
export function App({ link, note }: { link: Link; note?: string }) {
  const state = useLinkState(link);
  const since = state.kind === "connected" ? state.since : null;
  const { projects, problem: projectsProblem } = useProjects(link, since);
  const [project, setProject] = useState<string | null>(null);
  const { board, problem: boardProblem, refresh } = useBoard(link, project, since);
  const [shownSeat, setShownSeat] = useState<string | null>(null);
  const [openTask, setOpenTask] = useState<string | null>(null);
  const [sheet, setSheet] = useState<"inbox" | "new" | null>(null);
  const [boardOpen, setBoardOpen] = useState(true);
  const [dockOpen, setDockOpen] = useState(true);

  useEffect(() => {
    if (projects && projects.length > 0 && !projects.some((one) => one.slug === project)) {
      setProject(projects[0]?.slug ?? null);
    }
  }, [projects, project]);

  const task: TaskView | undefined = board?.tasks.find((one) => one.id === openTask);
  const current = projects?.find((one) => one.slug === project);

  return (
    <div className="relative flex h-full flex-col">
      <header className="flex h-12 shrink-0 items-center gap-4 border-b border-line bg-raised px-4">
        <span className="font-mono text-xs font-semibold uppercase tracking-[0.25em] text-brand">ConsensFlow</span>
        {current ? (
          <>
            <span className="font-semibold">{current.name}</span>
            <span className="truncate font-mono text-xs text-muted">{current.dir}</span>
          </>
        ) : null}
        {note ? <span className="rounded-md border border-warn/50 px-2 py-0.5 text-xs text-warn">{note}</span> : null}
        <span className="ml-auto flex items-center gap-2">
          <Button kind={boardOpen ? "brand" : "plain"} onClick={() => setBoardOpen((was) => !was)}>
            Board
          </Button>
          <Button kind={dockOpen ? "brand" : "plain"} onClick={() => setDockOpen((was) => !was)}>
            Terminals
          </Button>
          <span className="mx-1 h-5 w-px bg-line" />
          <Button kind={board && board.unreadForYou > 0 ? "brand" : "plain"} disabled={!board} onClick={() => setSheet("inbox")}>
            For you{board && board.unreadForYou > 0 ? ` (${board.unreadForYou})` : ""}
          </Button>
          <Button disabled={!board} onClick={() => setSheet("new")}>
            New task
          </Button>
        </span>
      </header>

      {state.kind !== "connected" ? (
        <div className="m-auto flex max-w-xl flex-col gap-2 text-center">
          <div className="text-lg font-semibold">{state.kind === "connecting" ? "Connecting to the host…" : "No host is running"}</div>
          {state.kind === "noHost" ? <div className="text-sm text-muted">{state.why}</div> : null}
          {state.kind === "noHost" ? <div className="text-xs text-muted">This window asks again by itself.</div> : null}
        </div>
      ) : (
        <div className="flex min-h-0 flex-1">
          <nav className="flex w-44 shrink-0 flex-col border-r border-line bg-raised">
            <div className="px-3 pb-1 pt-3 font-mono text-[11px] uppercase tracking-wider text-muted">Projects</div>
            {projectsProblem ? <div className="p-3"><Problem>{projectsProblem}</Problem></div> : null}
            {projects?.map((one) => (
              <button
                key={one.slug}
                type="button"
                onClick={() => {
                  setProject(one.slug);
                  setOpenTask(null);
                  setShownSeat(null);
                }}
                title={one.dir}
                className={`truncate border-l-2 px-3 py-1.5 text-left text-sm ${one.slug === project ? "border-brand bg-panel text-ink" : "border-transparent text-soft hover:bg-panel"}`}
              >
                {one.name}
              </button>
            ))}
            {projects?.length === 0 ? <div className="px-3 py-2 text-xs text-muted">None yet. In a project's folder, run: cf4 project add</div> : null}
          </nav>

          {boardProblem ? (
            <div className="m-auto max-w-lg"><Problem>{boardProblem}</Problem></div>
          ) : !board ? (
            <div className="m-auto text-sm text-muted">{project ? "Reading the board…" : ""}</div>
          ) : (
            <>
              {boardOpen ? (
                // Beside the terminals the board is one narrow list; alone, it has a column
                // for each state.
                <div className={`flex min-h-0 min-w-0 flex-col border-r border-line ${dockOpen ? "w-[340px] shrink-0" : "flex-1"}`}>
                  <div className="max-h-[45%] shrink-0 overflow-y-auto border-b border-line bg-raised">
                    <div className="px-3 pb-1 pt-3 font-mono text-[11px] uppercase tracking-wider text-muted">Staff</div>
                    <Staff board={board} shown={shownSeat} onShow={setShownSeat} />
                  </div>
                  {dockOpen ? <TaskList board={board} onOpen={(one) => setOpenTask(one.id)} /> : <Columns board={board} onOpen={(one) => setOpenTask(one.id)} />}
                </div>
              ) : null}
              {dockOpen ? <Dock bridge={link} board={board} since={since ?? 0} shown={shownSeat} onShow={setShownSeat} onChanged={refresh} /> : null}
            </>
          )}
        </div>
      )}

      {board && task ? <TaskSheet bridge={link} board={board} task={task} onClose={() => setOpenTask(null)} onChanged={refresh} /> : null}
      {board && sheet === "inbox" ? <InboxSheet bridge={link} project={board.project.slug} onClose={() => setSheet(null)} onChanged={refresh} /> : null}
      {board && sheet === "new" ? <NewTaskSheet bridge={link} board={board} onClose={() => setSheet(null)} onChanged={refresh} /> : null}
    </div>
  );
}
