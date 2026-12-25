//! What a `cf4` command line asks for.

use std::path::{Path, PathBuf};

use cf_proto::{
    BoardCall, BoardTaskFilter, BrowserAction, BrowserTarget, ConsensusCallKind, DesktopOp, MemberRole,
    MemoryContribution, MemoryKind, MemoryLimitation, MemoryTopic, MemoryVerdict, RetryKey, TaskOutcome, Tier,
};

use crate::{browser_cmd, consensus_cmd, desktop_cmd, routines_cmd, specs_cmd};

pub const USAGE: &str = "\
cf4: the ConsensFlow board from the command line

For an agent on the team
  cf4 inbox                           read what is new for you
  cf4 role                            read your live role brief and team capabilities
  cf4 task show [T-n]                 read the task you hold (or a named task) again
  cf4 task finish [T-n] [--outcome success|partial|blocked]
                  [--memory decision|finding|verification
                   --topic requirement|choice|change|risk|test|gap
                   [--summary \"<text>\"]
                   [--limitation unknown|partial|sample|environment|none_stated]
                   [--verdict pass|fail|inconclusive|not_run]
                   [--supersedes <M-n>]]
                  [\"<result>\"|-|--file <path>]
                                      report your task's result (summary, verification, gaps);
                                      --outcome defaults to success (partial/blocked holds --needs dependents);
                                      optional --memory atomically records a project-memory entry
  cf4 memory search [query] [--task <T-n>] [--kind decision|finding|verification]
                    [--topic requirement|choice|change|risk|test|gap] [--id <M-n>]
                    [--history] [--limit <N>]
                                      search this project's CF4 Memory (lexical search; default limit 5,
                                      max 20; --history includes superseded, withdrawn, and cancelled
                                      memory entries alongside current memory, never raw board history;
                                      denied on blind or unclassified tasks)
  cf4 memory save --kind decision|finding|verification
                  --topic requirement|choice|change|risk|test|gap
                  [--summary \"<text>\" | --summary - | --file <path>]
                  [--limitation unknown|partial|sample|environment|none_stated]
                  [--verdict pass|fail|inconclusive|not_run]
                  [--task <T-n>] [--supersedes <M-n>]
                                      save an explicit project-scoped CF4 Memory entry (plain-text summary
                                      at most 1024 UTF-8 bytes; keep secrets, tokens, and provider
                                      quota/diagnostics out; Counsel cannot publish)
  cf4 memory withdraw <M-n>           withdraw an outdated or mistaken CF4 Memory entry from default
                                      search while keeping it auditable in history (never deletes
                                      history; Counsel cannot withdraw; denied on blind or
                                      unclassified tasks)
  cf4 spec list [--status active|paused|completed|archived]
                                      this project's specs, with progress derived from their
                                      criteria and linked tasks
  cf4 spec get <slug> [--section \"<heading>\" | --full]
                                      objective, milestones, criteria, body and links. Large
                                      bodies are outlined by default. Read a section by heading
                                      or use --full for all. Blind tasks see only the neutral
                                      objective and criteria
  cf4 ask [T-n] [\"<question>\"|-|--file <path>]
                                      ask the Chief about your current task. The Chief asks
                                      the user. An optional task ID must match your task
  cf4 answer <m-n> [\"<answer>\"|-|--file <path>]
                                      answer a question put to you
  cf4 say <name|person|T-n> [--task <T-n>] [\"<text>\"|-|--file <path>]
                                      write to a team member (pass --task when a worker holds
                                      several open tasks), to the person (\"person\", or
                                      \"you\"/\"human\" — use `person` to leave a note in the
                                      user's Inbox), or to a task (T-n): its brief until it
                                      is read, then whoever holds it. For taking members, it
                                      goes to whoever gave you your task, whatever name you write
  cf4 browser open <url> [--target isolated|authenticated] [--viewport <WxH|desktop|tablet|mobile>]
                  [--color-scheme light|dark]
  cf4 browser inspect [--target isolated|authenticated]
  cf4 browser screenshot [--full-page] --png [--target isolated|authenticated]
                                      the page as a PNG to a file or a pipe, with password and other
                                      sensitive fields covered (cf4 --json browser screenshot for the
                                      reply as JSON). --full-page takes the whole page, scaled down
                                      when it is long
  cf4 browser click <element-ref> [--target isolated|authenticated]
  cf4 browser hover <element-ref> [--target isolated|authenticated]
  cf4 browser scroll <up|down|left|right> [--amount <pixels>] [--element-ref <element-ref>]
                  [--target isolated|authenticated]
                                      scroll the page, or the area under an element (most of one screen
                                      unless --amount says how far)
  cf4 browser fill <element-ref> (<value>|--value <text>|-) [--target isolated|authenticated]
  cf4 browser fill-fields (--fields '<json>'|--fields -|--file <path>) [--target isolated]
                                      batch-fill 1..16 unique fields on an isolated session
                                      from JSON array of {\"elementRef\",\"value\"} objects (element_ref
                                      alias accepted; total value bytes <= 16384; pre-validated before
                                      mutating any field)
  cf4 browser upload <element-ref> <path>... [--target isolated|authenticated]
                                      give local files to a file input, or to the button that opens a
                                      file chooser
  cf4 browser download <element-ref> [--target isolated|authenticated]
                                      click an element and save the file it downloads on this host
  cf4 browser press <key> [--element-ref <element-ref>] [--target isolated|authenticated]
                                      navigation and page-level keys (Escape, Tab, Arrow*, Home, End,
                                      PageUp, PageDown) need no target. An activating key (Enter,
                                      NumpadEnter, or \" \" for Space) needs --element-ref from inspect
                                      or focus unchanged on the control you last inspected; otherwise
                                      press refuses without sending it and asks you to run inspect.
                                      A chord may hold only Shift, Control, Alt, Meta, or ControlOrMeta
                                      before its last key, joined by + (e.g. Shift+Tab)
  cf4 browser wait [--text <text>] [--selector <selector>] [--timeout-ms <ms>] [--target isolated|authenticated]
  cf4 browser select-tab <tab-ref> [--target isolated|authenticated]
  cf4 browser close-tab <tab-ref> [--target isolated|authenticated]
  cf4 browser close-session [--target isolated|authenticated]
  cf4 browser request-login --url <url> --reason \"<text>\"
  cf4 browser diagnose <lighthouse|trace-metrics> [--url <url>] [--target isolated|authenticated]
                                      control the host-managed ConsensFlow browser or run allowlisted
                                      diagnostics (when Browser Use is set to ConsensFlow; default
                                      target is isolated; on authenticated you see and control only
                                      the tabs you opened). request-login opens the CF4 browser for
                                      the host's owner to sign in and returns at once; a board note
                                      follows when sign-in completes, is dismissed, or expires (then
                                      verify access with open and inspect)
  cf4 desktop status                  the desktop lease, and the actions this host runs now: how each
                                      is written and the choices it takes
  cf4 desktop done                    release the desktop
                                      control this host's interactive desktop session under the host
                                      desktop lease (when Computer Use is set to ConsensFlow; never
                                      accepts --machine, CF4_MACHINE, or --socket)

For Counsel
  cf4 message revise <m-n> [\"<text>\"|-|--file <path>]
                                      write your own draft to the Chief again, in place, while
                                      it waits for the person's approval: the same id, still
                                      waiting; nothing is delivered until the person approves
  cf4 routine list                    the project's routines, on and off, a line for each; the
                                      person may list them as well
  cf4 routine draft --name <name> (--prompt <text>|--prompt -|--file <path>)
                  --members <c1[,c2...]>
                  [--days <mon,thu...> --times <HH:MM[,...]> --timezone <IANA>]
                  [--coordinated] [--timeout <minutes>]
                                      propose a routine that asks one to three Counsels. It is
                                      always saved off and comes to the person's Inbox: only the
                                      person turns it on. Without --days, --times and --timezone,
                                      all three, it is on demand and runs only when the person
                                      presses Run now. --coordinated has the Consensus
                                      Coordinator bring the reports of at least two together;
                                      --timeout is how long replies are waited for (default 45,
                                      5 to 240)

For the Chief and for you
  cf4 board [--watch] [--active | --waiting]
                                      the team, its live status, and tasks (--active shows open
                                      tasks; --waiting shows tasks waiting on work or review)
  cf4 task new \"<title>\" [--brief \"<text>\"|- | --file <path>]
               [--role <role>] [--tier <tier>] [--to <name>]
               [--needs <T-12,T-19>] [--checks <T-1,T-2>] [--spec <slug[,slug...]>]
               [--blind] [--after <T-n>]
                                      route by role (worker, frontend, architect for the Architect /
                                      Advisor, reviewer, tester, designer) and tier (critical,
                                      complex, standard, light). Choose the lowest tier that can
                                      do the work well. Use critical when a mistake would be costly
                                      or the work is unusually hard. A tier alone means worker.
                                      Omit the tier only when the role has one staffed tier.
                                      Only the user names a member (--to). Without a route,
                                      --to or --after, the task stays in the backlog.
                                      Each role and tier holds up to 5 independent members.
                                      A task goes to the first available one in a stable order.
                                      If all are stopped, blocked or busy, tasks wait in line,
                                      oldest first.
                                      Repeat --spec or separate slugs with commas to link up to
                                      8 specs before dispatch. A paused spec holds the task in line.
                                      --needs holds the task until prerequisites finish (IDs
                                      returned by the board, which are not consecutive; create
                                      prerequisite tasks in an earlier call); --checks links up to
                                      8 non-blocking review/inspection target IDs (never holds
                                      dispatch); --blind enforces CF4 host/board/memory isolation
                                      only (shared workspace files, external tools, and personal
                                      harness memory lie outside CF4's host boundary; cannot
                                      combine with --after or standing roles); --after continues a
                                      task's member and its archived session: it waits for that
                                      member while it is not available, and never goes to another
  cf4 task edit <T-n> [--brief \"<text>\"|- | --file <path>] [--needs <T-12,T-19|none>] [--checks <T-1,T-2|none>]
                                      correct a task's brief, needs, or non-blocking checks, in one
                                      change, while it is in the backlog or in line: its owner or
                                      the user only. --needs and --checks replace their whole list
                                      (none clears them); a task continuing another (--after) keeps
                                      it in --needs while unfinished. To add to a brief, use cf4 say <T-n>
  cf4 task show [T-n]
  cf4 task accept <T-n> [--outcome success|partial|blocked]
                                      accept a done task's result: it is finished. The work is
                                      in the project's folder already. Optional --outcome confirms
                                      or overrides what the worker reported (partial/blocked holds
                                      --needs dependents)
  cf4 task rework <T-n> [\"<note>\"|-|--file <path>]
                                      send a done task back to its member for changes
  cf4 task cancel <T-n> [\"<reason>\"|-|--file <path>]
                                      cancel an unfinished task, revoking its terminal grant
                                      and freeing any blocked slot. Any other task
                                      that needs it (--needs) stays blocked, and reassigning
                                      that task does not release it, until its needs are
                                      edited (cf4 task edit) or it is cancelled
  cf4 spec create <slug> --title \"<title>\" [--priority high|medium|low] [--objective \"<text>\"]
                  [--body \"<markdown>\"|- | --file <path>] [--criterion \"<text>\" ...]
                  [--milestone \"<id>:<title>[:<status>[:<summary>]]\" ...]
                                      a spec, when one adds value (simple tasks need none);
                                      several may be active at once. Criteria are numbered
                                      1, 2, … in order; --criterion and --milestone repeat
  cf4 spec update <slug> [--title ...] [--priority ...] [--objective ...] [--body ...|- | --file <path>]
                  [--criterion \"[<n>:]<text>\" ...] [--milestone ...] [--recheck <n,n>]
                                      change a spec. Criteria or milestones given replace the
                                      whole list: keep criterion n with \"<n>:<text>\" (one left
                                      out is removed); a changed text is flagged for recheck,
                                      others keep their acceptance; --recheck flags unchanged
                                      criteria the change affects
  cf4 spec status <slug> <active|paused|completed|archived>
                                      paused holds unstarted linked tasks, active resumes them
  cf4 spec accept <slug> <n[,n...]> [--undo|--unaccept]
                                      accept criteria explicitly (--undo withdraws them);
                                      finishing a task never accepts one
  cf4 spec link <slug> <T-n|M-n[,...]> [--remove]
                                      link tasks and memory, or unlink with --remove.
                                      Lists are checked first, then applied in order until
                                      the first refusal, reporting what was applied.

You only, from a terminal of your own
  cf4 spec export [<slug>] [--out <dir>]
                                      one spec, or all, as portable Markdown: printed, or
                                      written under <dir> once every path in it is checked;
                                      never over a file or through a link already there, so
                                      export again into a fresh folder
  cf4 task assign <T-n> [--role <role>] [--tier <tier>]
  cf4 task assign <T-n> <name>        give a task in the backlog to the first available member
                                      of a role and tier (its own route when neither is named).
                                      Only the user may assign tasks or move work, including
                                      while the task is still in line
                                      (lined), or while it is under way (queued, working or
                                      waiting) and its member's block holds it (held) or its stop
                                      was not confirmed (blocked): it moves only once its run's
                                      end is proven, and its member stays blocked. You may also
                                      reassign an unread queued task once automatic delivery is
                                      exhausted (stopped, in-progress, waiting, or protected-input
                                      tasks are refused). A question asked or a rate limit alone
                                      never makes a task assignable
  cf4 screen <name> [<T-n>]           what a team member's terminal shows now: a member that
                                      takes tasks has one for each task it holds
  cf4 host stop                       end the host and every terminal it runs
  cf4 doctor                          content-free diagnostic report of host, store, logs & harnesses
  cf4 --version | -V                  this cf4's version, and the running host's when one answers
                                      here at once; never starts a host or reaches a remote machine
  cf4 project add [<folder>] [--name <name>] [--new]
                  [--harness <harness>] [--model <model>] [--effort <effort>]
                  [--chief-name <name>] [-- <chief-args...>]
                                      look up the project in <folder> (default: the one you
                                      are in), or create a new project there with its Chief
                                      (pass --harness; --chief-name defaults to chief) and
                                      start the Chief's terminal. With --new, create another
                                      project in that same folder: a board and team of its
                                      own, the folder's files shared
  cf4 project list                    each project's short name, its name, its folder;
                                      projects that share a folder are told apart by
                                      their short names: --project <short name>
  cf4 project resume                  bring a paused project's team back, each in its own
                                      conversation; a team member you stopped stays stopped
  cf4 project close                   end the project's terminals and pause it
  cf4 project archive                 archive a closed project: kept whole, and nothing of it
                                      is started until it is restored
  cf4 project restore                 bring an archived project back, closed; resume it to
                                      start its team
  cf4 project thread \"<name>\" [--fork] [--description \"<text>\"]
                                      another thread of the project: a board, team and
                                      conversations of its own in the same folder, on the same
                                      settings. With --fork, it begins with this one's memory,
                                      specs and routines too, and each Chief and Counsel is
                                      told what was said here
  cf4 project rename \"<name>\"         another name to show it by; its short name stays
  cf4 project describe \"<text>\"       one line of your own about it; empty takes it away
  cf4 project remove                  remove the project from ConsensFlow (keeps folder on disk)
  cf4 specs tree                      list files inside this project's specs folder
  cf4 rules [show [<all|role>]]       your global rules for every project on this host: one block
                                      for all roles, one for each role and one for the Consensus
                                      Coordinator (consensus-coordinator), each at most 2500 bytes;
                                      each team member reads its two with its role brief
  cf4 rules set <all|role> (\"<text>\"|-|--file <path>)
                                      set one block; a running Chief or Counsel is told to
                                      read its brief again. Keep secrets and tokens out of it
  cf4 rules clear <all|role>          take one block away
  cf4 task delete <T-n>               delete one finished or cancelled task from the board
  cf4 task delete-finished            delete all finished or cancelled tasks from the board
  cf4 message approve <m-n> [--reviewed <revision>] [\"<edited text>\"|-|--file <path>]
                                      approve and deliver a pending draft message from Counsel;
                                      read it whole first with cf4 history --message <m-n>, which
                                      gives the revision read and the command that approves it.
                                      A draft its Counsel revised is approved with the revision you
                                      read; any other sends nothing. Text given is your edit: blank
                                      text is refused (leave it out to send the draft as it reads)
  cf4 message decline <m-n> [\"<reason>\"|-|--file <path>]
                                      decline a pending draft message from Counsel
  cf4 harnesses                       the harnesses this host runs, and which are installed
  cf4 models <harness> [--refresh]    the models and efforts the harness lists, read from it
                                      now; --refresh reads anew (Pi's updates its catalog)
  cf4 messages                        everything written to you in this project, read or not;
                                      nothing is marked read
  cf4 messages --all [--task <T-n>] [--before <m-n>] [--limit <n>] [--find \"<words>\"] [--compact] [--full]
  cf4 messages --all --message <m-n>  one page of every message in this project, to anyone
                                      (latest 50 by default; --task restricts to one task,
                                      --before reads strictly older messages, --limit caps the
                                      page (max 500), --find filters by case-insensitive
                                      substring of the message body, --compact returns single-line
                                      ~120-char previews; --message reads one message in full;
                                      --full walks every page back to the start)
  cf4 team add <name> --harness <harness> [--role <role>] [--tier <tier>] [--model <model>]
               [--effort <effort>] [-- <your own arguments for the harness>]
                                      role: chief, counsel (your read-only advisor; up to 3), worker (the default),
                                      frontend, architect (Architect / Advisor), reviewer,
                                      tester, designer (the image designer).
                                      The Architect / Advisor is read-only by default and
                                      writes design files only when asked. Worker and Frontend
                                      handle implementation.
                                      All six task-taking roles use the same model, effort and
                                      tier options. The default work tier is standard
                                      --in-consensus adds a Counsel that takes part in the
                                      Consensus Group; --coordinator adds the group's one
                                      Consensus Coordinator, beside your Counsels
  cf4 team consensus <name> on|off    whether a Counsel takes part in the Consensus Group, from
                                      the next round. What you discussed with it privately may
                                      show in what it replies there
  cf4 team tier <name> <tier>         a member's work tier, from now; a role and tier holds up
                                      to 5 independent members
  cf4 team remove <name>              remove Counsel or a task-taking member with no active
                                      or queued work
  cf4 team change <name> --harness <harness> [--model <model>] [--effort <effort>]
               [-- <your own arguments>]
                                      what it runs on, said whole: from its next task (one it has
                                      begun goes on as it was started, unless a limit holds it); a
                                      Chief's or a Counsel's terminal is started again on its
                                      conversation, on the new model, once it is at rest. Another
                                      harness for either is a Switch
  cf4 consensus list [--find <words>] [--before <n>] [--limit <n>]
                                      the Consensus Group's rounds and noted topics: every one, or
                                      with an option the last first, 20 at a time (--limit: up to
                                      50). --find takes a round's number, or words that are each
                                      found in what it asks, what was written on it or its
                                      synthesis; --before goes on below a round
  cf4 consensus show [<n>]            one round: its question, who replied, what is open of it and
                                      its synthesis; the active one when no number is given
  cf4 consensus skip <name> [--round <n>]
                                      go on without one Counsel that has not replied; the others
                                      are still awaited
  cf4 consensus summarize-now [--round <n>]
                                      go on with what came in: everybody still awaited is skipped
  cf4 history --message <m-n> [--of <name>]
                                      read one board message in full (Counsel and the user may
                                      omit --of for any permitted project log message)
  cf4 history [--page <n>] [--find <words>] [--of <name>] [--participant <name|user|board>] [--dialogue] [--tools]
                                      a Chief's or a Counsel's conversations, the one it is in and the
                                      earlier ones: what you and it said, kept by the board from its
                                      harness's record, its reasoning where its harness wrote it,
                                      and what was written on the board, the newest page first;
                                      --participant filters to one party (member, user, or board),
                                      --dialogue keeps only human/agent dialogue (not with --tools),
                                      --tools tells its tool calls too; a member reads its own
                                      (Counsel names any but another Counsel's), you name whose
  cf4 team switch <name> --harness <harness> [--model <model>] [--effort <effort>] [--now] [--fresh]
  cf4 team switch <name> --now        the Chief or Counsel, to another harness or model,
                                      on a new conversation handed what is open (cf4 history reads
                                      the earlier ones): after its turn, or --now, cutting it off.
                                      On what it runs on now, a new session; --fresh starts a new
                                      session with no handover (earlier history stays in cf4 history).
                                      With --now alone, executes an already-pending switch immediately
  cf4 team stop <name>                end a team member's terminal; it is not started again by itself
  cf4 team start <name>               let it be started again, and start it now if it has work; a
                                      terminal left in an ordinary error is started again once. It
                                      never retries a usage or credit block: that is cf4 team retry
  cf4 team retry <name> --incident <n> --version <n>
                                      try a member blocked by its usage or credit limit again: one
                                      protected attempt on its held work now. It stays blocked until
                                      that attempt succeeds. The incident and version are those
                                      cf4 board shows for its block; a key that has moved on (a
                                      schedule set, replaced or cancelled, or an attempt claimed or
                                      ended since) is refused with nothing done
  cf4 team verify-access <name> --incident <n> --version <n>
                                      check once whether a blocked member that holds no task to
                                      retry has access again: one short request on a fresh run,
                                      with no task, inbox or earlier session. That request may use
                                      some of its quota. Only a confirmed success clears the block;
                                      nothing schedules or repeats it
  cf4 team retry-schedule <name> --incident <n> --version <n> [--at <YYYY-MM-DDTHH:MMZ>]
                                      its one scheduled retry: at the UTC time given, or with no
                                      --at at the provider's reliable reset (refused when none is
                                      known); a schedule already set is replaced
  cf4 team retry-cancel <name> --incident <n> --version <n>
                                      cancel its scheduled retry; it stays blocked
  cf4 project retry-all               Retry all: one attempt on each usage or credit block in
                                      the project that may be tried now; everything else is
                                      left as it is

Anywhere
  --project <short name|folder>       which project (default: the folder you are in); a
                                      folder is written as a path: ./sub, /work/project.
                                      Where projects share a folder, its short name says
                                      which one; the folder alone is refused
  --machine <name>                    run against a saved remote machine over SSH (reuses
                                      the app's or `cf4 remote start`'s persistent session)
  --socket <path>                     which host
  --json                              the reply as JSON
  cf4 remote start <machine>          serve a saved remote machine locally over one persistent SSH session
  cf4 mcp                             the same board as an MCP server on stdin/stdout
  cf4 mcp member                      a team member's own board MCP server, as its terminal
                                      starts it: its host is CF4_SOCKET alone, its pass
                                      CF4_MEMBER and its role CF4_ROLE; never the person
";

/// What `cf4 session-role` is run for ([`Command::SessionRole`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionRoleMode {
    /// As a session starts: print the member's role.
    Role,
    /// `--quiet`: tell the host the session the hook names, and print nothing.
    Quiet,
    /// `--notify <payload>`: as `--quiet`, its event given as an argument (Codex's `notify`).
    Notify,
    /// `--turn`: as a turn starts, tell the host the session and print what changed of the team
    /// since the terminal was last told (`BCC-05`).
    Turn,
    /// `--mid-turn`: between the tool calls of a turn, print how many messages wait (`m-8191`).
    MidTurn,
    /// `--guard`: before a call of one of the board's tools, print that it is denied where a
    /// sub-agent makes it, and nothing where the terminal's own agent does. Asks no host.
    Guard,
    /// `--stop`: as an agy turn ends, print that it goes on where the model service's 404 ended
    /// it, and nothing otherwise (`ITR-04`). Asks no host.
    Stop,
    /// `--permission-timeout`: Claude Code `PermissionRequest` hook (`m-5570`); skips non-tool
    /// interactive prompts immediately, otherwise waits up to 120s (or test override in `1..=120s`)
    /// and prints a non-interrupting `deny` decision if still unattended. Asks no host.
    PermissionTimeout,
    StatusLine,
    StopFailure,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Help,
    Mcp,
    /// `cf4 mcp member`: a team member's own board MCP server, as an opted-in terminal starts it
    /// (`BC-04`). Its host, pass and role come from the terminal's launch alone
    /// (`CF4_SOCKET`, `CF4_MEMBER`, `CF4_ROLE`): never the person, a default socket, a project or
    /// a remote machine.
    McpMember,
    /// Run by a harness's own hook, and by nobody else: as a session starts it prints the
    /// member's live role (falling back to this file if offline) for a session of the terminal's
    /// own; or does what `mode` says. Never an error.
    SessionRole {
        role: Option<PathBuf>,
        mode: SessionRoleMode,
        payload: Option<String>,
    },
    Board {
        watch: bool,
        tasks: Option<BoardTaskFilter>,
    },
    /// What a member's terminal shows now: its oldest task's, or the one of the task named
    /// (`T-<n>`).
    Screen {
        member: String,
        task: Option<String>,
    },
    /// CLI-only full-log read walking every page back to the start.
    MessagesFull,
    /// `cf4 project add [dir] [--name <name>] [--new] [--harness <harness>] [--model <model>]
    /// [--effort <effort>] [--chief-name <name>] [-- <chief-args...>]`: look up the one project
    /// in `dir` when no `--new` and no Chief creation options are passed, or create a new project
    /// with its mandatory Chief atomically and start the Chief's terminal.
    ProjectAdd {
        dir: String,
        name: Option<String>,
        new_project: bool,
        harness: Option<String>,
        model: Option<String>,
        effort: Option<String>,
        chief_name: Option<String>,
        chief_args: Vec<String>,
    },
    /// `cf4 rules [show [<all|role>]]`: the host's global rules, every block or one.
    RulesShow {
        block: Option<RulesBlock>,
    },
    HostStop,
    /// Content-free diagnostic report of host, SQLite store, logs, and harnesses (`ARCH-10`).
    Doctor,
    /// `cf4 --version`, `cf4 -V`: this program's version, and the local host's when it answers.
    Version,
    /// Run on the host's computer by ssh: this program's input and output joined to the host.
    Relay,
    /// Serves a saved remote machine from `machines.json` over one persistent multiplexed SSH
    /// session (`RM-05`). Works on macOS, Linux, and Windows.
    RemoteStart {
        machine: String,
    },
    /// `cf4 spec export [<slug>] --out <dir>`: the portable bundle, written under `dir` (relative
    /// to the folder `cf4` runs in) once every path in it is checked, never over what is there.
    SpecExport {
        slug: Option<String>,
        dir: PathBuf,
    },
    /// `cf4 spec accept|link <slug> <a,b,...>` with two
    /// or more items: one call each, sent in turn, stopping at the first that fails.
    SpecBatch {
        calls: Vec<BoardCall>,
    },
    /// `cf4 desktop screenshot <window> --png` and `cf4 browser screenshot --png`: the PNG bytes to
    /// stdout, never a terminal, with what they show on stderr (`T-1929` §3.4).
    Png(BoardCall),
    Call(BoardCall),
}

impl Command {
    /// Whether it drives this host's desktop: run strictly on the terminal's own local host.
    pub fn is_desktop(&self) -> bool {
        matches!(
            self,
            Self::Png(BoardCall::DesktopRun { .. })
                | Self::Call(BoardCall::DesktopRun { .. } | BoardCall::DesktopStatus | BoardCall::DesktopDone)
        )
    }
}

/// One block of the person's global rules, as `cf4 rules` names it: `all`, for every role, a role's
/// word, or the Consensus Coordinator's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RulesBlock {
    All,
    Role(MemberRole),
    ConsensusCoordinator,
}

impl RulesBlock {
    /// The block `word` names; refused, with every word there is, when it names none.
    pub fn from_word(word: &str) -> Result<Self, String> {
        if word == "all" {
            return Ok(Self::All);
        }
        if word == cf_proto::CONSENSUS_COORDINATOR {
            return Ok(Self::ConsensusCoordinator);
        }
        selectable_role(word, || {
            let words: Vec<&str> = MemberRole::ALL.iter().map(|role| role.word()).collect();
            format!(
                "global rules are for all or one role: all, {}, {}; not {word:?}",
                words.join(", "),
                cf_proto::CONSENSUS_COORDINATOR
            )
        })
        .map(Self::Role)
    }

    /// The word `cf4 rules` takes for it.
    pub fn word(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Role(role) => role.word(),
            Self::ConsensusCoordinator => cf_proto::CONSENSUS_COORDINATOR,
        }
    }

    /// The call that sets this block alone to `text` (empty clears it).
    pub fn set(self, text: String) -> BoardCall {
        let (mut all, mut roles, mut consensus_coordinator) = (None, Vec::new(), None);
        match self {
            Self::All => all = Some(text),
            Self::Role(role) => roles.push(cf_proto::RoleRules { role, text }),
            Self::ConsensusCoordinator => consensus_coordinator = Some(text),
        }
        BoardCall::GlobalRulesSet { all, roles, consensus_coordinator }
    }

    /// The one block `call` sets, when it sets one alone.
    pub fn set_by(call: &BoardCall) -> Option<Self> {
        let BoardCall::GlobalRulesSet { all, roles, consensus_coordinator } = call else { return None };
        match (all, roles.as_slice(), consensus_coordinator) {
            (Some(_), [], None) => Some(Self::All),
            (None, [one], None) => Some(Self::Role(one.role)),
            (None, [], Some(_)) => Some(Self::ConsensusCoordinator),
            _ => None,
        }
    }

    /// Its text in `rules`, empty when it has none.
    pub fn text_in(self, rules: &cf_proto::GlobalRules) -> &str {
        match self {
            Self::All => &rules.all,
            Self::Role(role) => rules.for_role(role).1,
            Self::ConsensusCoordinator => &rules.consensus_coordinator,
        }
    }

    /// What `cf4 rules set` sends for it, from the text as written, piped or read from a file:
    /// normalized here as the host keeps it ([`cf_proto::check_rules_block`]), so that no
    /// padding goes over the line. Refused here, as the host refuses it, when it is over what a
    /// block holds; and when nothing is left, since `clear` is how a block is emptied.
    pub fn checked_text(self, raw: &str) -> Result<String, String> {
        let whose = match self {
            Self::All => "all roles",
            Self::Role(_) | Self::ConsensusCoordinator => self.word(),
        };
        let text = cf_proto::check_rules_block(raw).map_err(|why| format!("Rules for {whose}: {why}"))?;
        if text.is_empty() {
            return Err(format!(
                "the rules' text is empty after trimming; to remove the block use: cf4 rules clear {}",
                self.word()
            ));
        }
        Ok(text)
    }
}

/// External source for a command's text payload (`--file <path>` or `-` stdin, `ARCH-19`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextSource {
    File(PathBuf),
    Stdin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    pub socket: Option<PathBuf>,
    pub project: Option<String>,
    pub machine: Option<String>,
    pub json: bool,
    pub spec_body: specs_cmd::SpecBodyMode,
    pub command: Command,
    pub text_source: Option<TextSource>,
}

/// The options every command takes: which host, which project, which remote machine, and how to print.
const EVERYWHERE_VALUES: &[&str] = &["--socket", "--project", "--machine"];
const EVERYWHERE_SWITCHES: &[&str] = &["--json"];

/// What a command takes beside its words: its own options, and where its free text begins
/// among its words, if it takes any. A word that is none of its options is a word: free
/// text may hold anything, the name of another command's option included.
#[derive(Clone, Copy, Default)]
struct Shape {
    values: &'static [&'static str],
    /// Those of `values` that may be given more than once, each time adding one more.
    repeatable: &'static [&'static str],
    switches: &'static [&'static str],
    text_from: Option<usize>,
    /// True when the word at `text_from` may be an optional task ID (`T-<n>`), so an option
    /// directly after that task ID precedes the free text rather than standing inside it.
    optional_task_before_text: bool,
    /// Set for a command whose words may be private (`cf4 spec`): nothing written on its line
    /// is said back in an error, and the command is named so.
    said_as: Option<&'static str>,
}

/// Every `cf4 spec` command, as it is named back in an error.
const SPEC_COMMANDS: &[&str] =
    &["spec list", "spec get", "spec create", "spec update", "spec status", "spec accept", "spec link", "spec export"];

/// What `cf4 spec <command>` takes. Named back as written only when it is one of
/// [`SPEC_COMMANDS`]; as `spec` otherwise.
fn spec_shape(verb: &[&str]) -> Shape {
    let written = verb.join(" ");
    let said_as = SPEC_COMMANDS.iter().copied().find(|command| *command == written).unwrap_or("spec");
    let shape = match said_as {
        "spec list" => Shape { values: &["--status"], ..Shape::default() },
        "spec get" => Shape { values: &["--section"], switches: &["--full"], ..Shape::default() },
        "spec create" => Shape {
            values: &["--title", "--priority", "--objective", "--body", "--file", "--criterion", "--milestone"],
            repeatable: &["--criterion", "--milestone"],
            ..Shape::default()
        },
        "spec update" => Shape {
            values: &[
                "--title",
                "--priority",
                "--objective",
                "--body",
                "--file",
                "--criterion",
                "--milestone",
                "--recheck",
            ],
            repeatable: &["--criterion", "--milestone"],
            ..Shape::default()
        },
        "spec accept" => Shape { switches: &["--undo", "--unaccept"], ..Shape::default() },
        "spec link" => Shape { switches: &["--remove"], ..Shape::default() },
        "spec export" => Shape { values: &["--out"], ..Shape::default() },
        _ => Shape::default(),
    };
    Shape { said_as: Some(said_as), ..shape }
}

/// What `cf4 desktop <command>` takes, an alias as the subcommand it stands for. Named back only
/// as one of [`desktop_cmd::DESKTOP_COMMANDS`]; as `desktop` otherwise, so no input word is echoed.
fn desktop_shape(verb: &[&str]) -> Shape {
    let written = match verb {
        [desktop, command] => format!("{desktop} {}", desktop_cmd::subcommand_of(command)),
        _ => verb.join(" "),
    };
    let said_as =
        desktop_cmd::DESKTOP_COMMANDS.iter().copied().find(|command| *command == written).unwrap_or("desktop");
    let shape = match said_as {
        "desktop list-windows" => Shape { values: &["--app"], ..Shape::default() },
        "desktop inspect-window" => {
            Shape { values: &["--surface", "--root", "--max-depth", "--max-nodes"], ..Shape::default() }
        }
        "desktop find" => Shape {
            values: &["--surface", "--root", "--role", "--name", "--limit"],
            switches: &["--exact"],
            ..Shape::default()
        },
        "desktop set-text" => Shape { values: &["--text", "--mode"], ..Shape::default() },
        "desktop scroll" => Shape { values: &["--amount"], ..Shape::default() },
        "desktop screenshot" => Shape { switches: &["--png"], ..Shape::default() },
        "desktop pointer" => Shape { values: &["--to-x", "--to-y"], ..Shape::default() },
        _ => Shape::default(),
    };
    Shape { said_as: Some(said_as), ..shape }
}

/// What `cf4 browser <command>` takes. Named back as written only when it is one of
/// [`browser_cmd::BROWSER_COMMANDS`]; as `browser` otherwise, so no input word is echoed.
fn browser_shape(verb: &[&str]) -> Shape {
    let written = verb.join(" ");
    let said_as =
        browser_cmd::BROWSER_COMMANDS.iter().copied().find(|command| *command == written).unwrap_or("browser");
    let shape = match said_as {
        "browser open" => Shape { values: &["--target", "--viewport", "--color-scheme"], ..Shape::default() },
        "browser fill" => Shape { values: &["--target", "--value"], ..Shape::default() },
        "browser fill-fields" => Shape { values: &["--target", "--fields", "--file"], ..Shape::default() },
        "browser press" => Shape { values: &["--target", "--element-ref"], ..Shape::default() },
        "browser wait" => Shape { values: &["--target", "--text", "--selector", "--timeout-ms"], ..Shape::default() },
        "browser diagnose" => Shape { values: &["--target", "--url"], ..Shape::default() },
        "browser request-login" => Shape { values: &["--url", "--reason"], ..Shape::default() },
        "browser screenshot" => {
            Shape { values: &["--target"], switches: &["--full-page", "--png"], ..Shape::default() }
        }
        "browser scroll" => Shape { values: &["--target", "--amount", "--element-ref"], ..Shape::default() },
        "browser inspect"
        | "browser click"
        | "browser hover"
        | "browser upload"
        | "browser download"
        | "browser select-tab"
        | "browser close-tab"
        | "browser close-session" => Shape { values: &["--target"], ..Shape::default() },
        _ => Shape::default(),
    };
    Shape { said_as: Some(said_as), ..shape }
}

fn shape_of(verb: &[&str]) -> Shape {
    match verb {
        [] => Shape { switches: &["--version"], ..Shape::default() },
        ["board" | "status", ..] => Shape { switches: &["--watch", "--active", "--waiting"], ..Shape::default() },
        ["session-role", ..] => Shape {
            switches: &[
                "--quiet",
                "--notify",
                "--turn",
                "--mid-turn",
                "--guard",
                "--stop",
                "--status-line",
                "--stop-failure",
                "--permission-timeout",
            ],
            ..Shape::default()
        },
        ["messages", ..] => Shape {
            values: &["--task", "--before", "--limit", "--find", "--message"],
            switches: &["--all", "--full", "--compact"],
            ..Shape::default()
        },
        ["models", ..] => Shape { switches: &["--refresh"], ..Shape::default() },
        ["project", "add"] => Shape {
            values: &["--name", "--harness", "--model", "--effort", "--chief-name"],
            switches: &["--new"],
            ..Shape::default()
        },
        ["project", "thread"] => Shape { values: &["--description"], switches: &["--fork"], ..Shape::default() },
        ["team", "add"] => Shape {
            values: &["--role", "--tier", "--harness", "--model", "--effort"],
            switches: &["--coordinator", "--in-consensus"],
            ..Shape::default()
        },
        ["consensus", "ask"] => Shape {
            values: &["--title", "--context", "--to", "--round", "--parent", "--file"],
            switches: &["--followup", "--verify", "--replace"],
            text_from: Some(2),
            ..Shape::default()
        },
        ["consensus", "note"] => Shape { values: &["--question", "--context"], ..Shape::default() },
        ["consensus", "amend" | "close" | "reply" | "clarify"] => {
            Shape { values: &["--round", "--file"], text_from: Some(2), ..Shape::default() }
        }
        ["consensus", "list"] => Shape { values: &["--find", "--before", "--limit"], ..Shape::default() },
        ["consensus", "skip" | "summarize-now"] => Shape { values: &["--round"], ..Shape::default() },
        ["routine", "draft"] => Shape {
            values: &["--name", "--prompt", "--file", "--members", "--days", "--times", "--timezone", "--timeout"],
            switches: &["--coordinated"],
            ..Shape::default()
        },
        ["team", "change"] => Shape { values: &["--harness", "--model", "--effort", "--name"], ..Shape::default() },
        ["team", "retry" | "retry-cancel" | "verify-access"] => {
            Shape { values: &["--incident", "--version"], ..Shape::default() }
        }
        ["team", "retry-schedule"] => Shape { values: &["--incident", "--version", "--at"], ..Shape::default() },
        ["history", ..] => Shape {
            values: &["--page", "--find", "--of", "--message", "--participant"],
            switches: &["--tools", "--dialogue"],
            ..Shape::default()
        },
        ["team", "switch"] => {
            Shape { values: &["--harness", "--model", "--effort"], switches: &["--now", "--fresh"], ..Shape::default() }
        }
        ["task", "assign"] => Shape { values: &["--role", "--tier"], ..Shape::default() },
        ["task", "new"] => Shape {
            values: &["--brief", "--file", "--to", "--tier", "--role", "--needs", "--checks", "--spec", "--after"],
            repeatable: &["--spec"],
            switches: &["--blind"],
            text_from: Some(2),
            ..Shape::default()
        },
        ["task", "edit"] => Shape { values: &["--brief", "--file", "--needs", "--checks"], ..Shape::default() },
        ["ask", ..] => Shape { values: &["--file"], text_from: Some(1), ..Shape::default() },
        ["say", ..] => Shape { values: &["--task", "--file"], text_from: Some(2), ..Shape::default() },
        ["answer", ..] => Shape { values: &["--file"], text_from: Some(2), ..Shape::default() },
        ["task", "finish"] => Shape {
            values: &[
                "--file",
                "--outcome",
                "--memory",
                "--topic",
                "--summary",
                "--limitation",
                "--verdict",
                "--supersedes",
            ],
            text_from: Some(2),
            optional_task_before_text: true,
            ..Shape::default()
        },
        ["task", "accept"] => Shape { values: &["--outcome"], ..Shape::default() },
        ["project", "rename" | "describe"] => Shape { text_from: Some(2), ..Shape::default() },
        ["memory", "search"] => Shape {
            values: &["--task", "--kind", "--topic", "--id", "--limit"],
            switches: &["--history"],
            text_from: Some(2),
            ..Shape::default()
        },
        ["memory", "save"] => Shape {
            values: &[
                "--kind",
                "--topic",
                "--summary",
                "--file",
                "--limitation",
                "--verdict",
                "--task",
                "--supersedes",
            ],
            ..Shape::default()
        },
        ["memory", "withdraw"] => Shape { said_as: Some("memory withdraw"), ..Shape::default() },
        ["task", "rework" | "cancel"] => Shape { values: &["--file"], text_from: Some(3), ..Shape::default() },
        ["message", "approve"] => Shape { values: &["--file", "--reviewed"], text_from: Some(3), ..Shape::default() },
        ["message", "decline" | "revise"] => Shape { values: &["--file"], text_from: Some(3), ..Shape::default() },
        ["rules", "set"] => Shape { values: &["--file"], text_from: Some(3), ..Shape::default() },
        ["specs", "set"] => {
            Shape { values: &["--folder", "--variant"], switches: &["--on", "--off"], ..Shape::default() }
        }
        ["spec", ..] => spec_shape(verb),
        ["browser", ..] => browser_shape(verb),
        ["desktop", ..] => desktop_shape(verb),
        ["project", "specs"] => {
            Shape { values: &["--folder", "--variant"], switches: &["--on", "--off", "--follow"], ..Shape::default() }
        }
        _ => Shape::default(),
    }
}

/// The role `word` names, as every input of `cf4` and its MCP server takes it: a retired word
/// (`advisor`) is refused with the board's own words on where its work went (`architect`, the
/// Architect / Advisor), and a word naming no role with what `unknown` says.
pub(crate) fn selectable_role(word: &str, unknown: impl FnOnce() -> String) -> Result<MemberRole, String> {
    let role = MemberRole::from_stored_word(word).ok_or_else(unknown)?;
    cf_engine::require_selectable_role(role).map_err(|why| why.to_string())?;
    Ok(role)
}

/// A role as it is written; a worker when none is.
fn role_of(word: Option<String>) -> Result<MemberRole, String> {
    match word {
        None => Ok(MemberRole::Worker),
        Some(word) => selectable_role(&word, || {
            format!("a team member's role is chief, counsel, {}, not {word}", MemberRole::taking_words())
        }),
    }
}

/// A work tier as it is written.
fn tier_of(word: Option<String>) -> Result<Option<Tier>, String> {
    word.map(|word| {
        Tier::from_word(&word).ok_or_else(|| format!("a work tier is critical, complex, standard or light, not {word}"))
    })
    .transpose()
}

/// The key of a block's retry opportunity, as `cf4 board` shows it to the person and the retry
/// commands take it (`--incident <n> --version <n>`): whole, or the command is not run. It is
/// copied as it is; whether it is still the current one is the host's to say.
fn retry_key_of(line: &mut Line) -> Result<RetryKey, String> {
    let mut number = |flag: &str| {
        let value = line.option(flag).ok_or_else(|| {
            format!("say the block's retry key as cf4 board shows it: --incident <n> --version <n> ({flag} is missing)")
        })?;
        value
            .trim()
            .parse::<u64>()
            .map_err(|_| format!("{flag} takes a whole number, as cf4 board shows it, not {value:?}"))
    };
    let incident = number("--incident")?;
    let version = number("--version")?;
    Ok(RetryKey { incident, version })
}

/// A UTC time as `--at` takes it, `2026-12-20T09:00Z` (seconds optional), in milliseconds since
/// the epoch. Only a time written in UTC is taken: the command line has no zone of its reader's to
/// go by, and the board says its times in UTC.
fn utc_ms_of(text: &str) -> Result<u64, String> {
    let refused = || format!("--at takes a UTC time like 2026-12-20T09:00Z, not {text:?}");
    let digits = |part: &str, len: usize| {
        (part.len() == len && part.bytes().all(|b| b.is_ascii_digit())).then(|| part.parse::<i64>().ok()).flatten()
    };
    let rest = text.strip_suffix('Z').ok_or_else(refused)?;
    let (date, time) = rest.split_once('T').ok_or_else(refused)?;
    let date: Vec<&str> = date.split('-').collect();
    let time: Vec<&str> = time.split(':').collect();
    let (year, month, day) = match date.as_slice() {
        [y, m, d] => (digits(y, 4), digits(m, 2), digits(d, 2)),
        _ => return Err(refused()),
    };
    let (hour, minute, second) = match time.as_slice() {
        [h, m] => (digits(h, 2), digits(m, 2), Some(0)),
        [h, m, s] => (digits(h, 2), digits(m, 2), digits(s, 2)),
        _ => return Err(refused()),
    };
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) =
        (year, month, day, hour, minute, second)
    else {
        return Err(refused());
    };
    if year < 1970 || !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 59
    {
        return Err(refused());
    }
    // Days since 1970-01-01 (Howard Hinnant's days_from_civil), the inverse of `utc_ymd`.
    let shifted = if month <= 2 { year - 1 } else { year };
    let era = shifted.div_euclid(400);
    let year_of_era = shifted - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    let seconds = days * 86_400 + hour * 3600 + minute * 60 + second;
    let ms = u64::try_from(seconds).map_err(|_| refused())? * 1000;
    // A day its month does not have (2026-02-30) is not moved on to the next month's.
    if cf_engine::history::utc_ymd(ms) != (year, month, day) {
        return Err(refused());
    }
    Ok(ms)
}

/// A task execution outcome as it is written.
fn outcome_of(word: Option<String>) -> Result<Option<TaskOutcome>, String> {
    word.map(|word| {
        TaskOutcome::from_word(&word)
            .ok_or_else(|| format!("a task outcome is success, partial or blocked, not {word}"))
    })
    .transpose()
}

/// A command line, read once from left to right.
///
/// Before a bare `--`, a word that begins with two dashes is an option: one every command
/// takes, one of this command's own, or `--help`. Any other is refused, a mistyped
/// `--projet` among them: left as a word of the text, the command ran on another project
/// with the option's name in what it wrote. An option's value is the word after it,
/// whatever that word looks like (`--brief "--json"` is a brief; so is `--brief --`), or
/// what follows its `=`. After `--`, every word is a word.
struct Line {
    options: Vec<(&'static str, String)>,
    switches: Vec<&'static str>,
    help: bool,
    words: Vec<String>,
    /// What came after `--`, when there was one.
    after: Vec<String>,
}

fn is_option(word: &str) -> bool {
    word.len() > 2 && word.starts_with("--")
}

impl Line {
    fn read(args: &[String]) -> Result<Self, String> {
        // The command is named by its first words, wherever the options that every
        // command takes stand; what it takes beside them is known from there.
        let mut verb: Vec<&str> = Vec::new();
        let mut words = args.iter();
        while let Some(word) = words.next() {
            if word == "--" || verb.len() == 2 {
                break;
            }
            let name = word.split_once('=').map_or(word.as_str(), |(name, _)| name);
            if EVERYWHERE_VALUES.contains(&name) {
                if name == word {
                    words.next();
                }
            } else if !is_option(word) {
                verb.push(word);
            }
        }
        Self::read_as(args, shape_of(&verb), &verb.join(" "))
    }

    fn read_as(args: &[String], shape: Shape, written: &str) -> Result<Self, String> {
        let written = shape.said_as.unwrap_or(written);
        let mut line =
            Line { options: Vec::new(), switches: Vec::new(), help: false, words: Vec::new(), after: Vec::new() };
        // One of the command's own options that stood after its free text had begun, and
        // how many words there were before it: more words after it, and it stands inside
        // the text.
        let mut in_text: Option<(&'static str, usize)> = None;
        let mut rest = args.iter();
        while let Some(word) = rest.next() {
            if word == "--" {
                line.after = rest.cloned().collect();
                break;
            }
            if !is_option(word) {
                line.words.push(word.clone());
                continue;
            }
            let (name, joined) = match word.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (word.as_str(), None),
            };
            let among = |names: &'static [&'static str]| names.iter().copied().find(|known| *known == name);
            let everywhere = among(EVERYWHERE_VALUES).or(among(EVERYWHERE_SWITCHES)).is_some() || name == "--help";
            let text_began = shape.text_from.is_some_and(|from| {
                let effective_from = if shape.optional_task_before_text
                    && line.words.get(from).is_some_and(|word| looks_like_a_task(word))
                {
                    from + 1
                } else {
                    from
                };
                line.words.len() > effective_from
            });
            // After the text has begun, one of the options every command takes may be a
            // word of the text: an agent that reports on `--json` writes it there. Taken
            // for the option, the text would go out without it and nobody would know.
            if everywhere && text_began {
                return Err(format!(
                    "{name} stands after the text began: is it an option, or a word of the \
                     text? An option goes before the text: cf4 {name} … {written} …. Text \
                     that holds {name} goes after --: cf4 {written} -- <text>"
                ));
            }
            // A switch takes no value. One written with one is most likely the beginning of
            // a quoted text (`'--help=warnings now lists …'`): it is not run as the switch,
            // and how to write it as text is said.
            let no_value = |switch: &str| match shape.said_as {
                Some(_) => format!("{switch} takes no value: cf4 {written} takes it alone"),
                None => format!(
                    "{switch} takes no value. If {word:?} is text, put it after --: cf4 \
                     {written} -- <text>"
                ),
            };
            if name == "--help" {
                if joined.is_some() {
                    return Err(no_value("--help"));
                }
                line.help = true;
                continue;
            }
            let option = if let Some(option) = among(EVERYWHERE_VALUES).or(among(shape.values)) {
                let value = match joined {
                    Some(value) => value.to_owned(),
                    None => rest.next().ok_or_else(|| format!("{option} needs a value"))?.clone(),
                };
                if line.options.iter().any(|(given, _)| *given == option) && !shape.repeatable.contains(&option) {
                    return Err(format!("{option} is given twice"));
                }
                line.options.push((option, value));
                option
            } else if let Some(switch) = among(EVERYWHERE_SWITCHES).or(among(shape.switches)) {
                if joined.is_some() {
                    return Err(no_value(switch));
                }
                if line.switches.contains(&switch) {
                    return Err(format!("{switch} is given twice"));
                }
                line.switches.push(switch);
                switch
            } else if shape.said_as.is_some() {
                return Err(format!("cf4 {written} has no option by that name"));
            } else {
                return Err(format!(
                    "{name} is not an option of cf4 {written}. If it is a word of the text, \
                     put the text after --: cf4 {written} -- <text>"
                ));
            };
            if text_began {
                in_text.get_or_insert((option, line.words.len()));
            }
        }
        // One of the command's own options before the text or after it is the option. With
        // text on both sides it may be a word of the text.
        if let Some((option, _)) = in_text.filter(|(_, words)| line.words.len() > *words) {
            return Err(format!(
                "{option} stands inside the text: is it an option, or a word of the text? \
                 Write the option before the text or after it; text that holds {option} \
                 goes after --: cf4 {written} -- <text>"
            ));
        }
        Ok(line)
    }

    /// Takes an option's value, if the option was given.
    fn option(&mut self, name: &str) -> Option<String> {
        let at = self.options.iter().position(|(given, _)| *given == name)?;
        Some(self.options.remove(at).1)
    }

    /// Takes every value of a repeatable option, in the order given.
    fn every(&mut self, name: &str) -> Vec<String> {
        let mut taken = Vec::new();
        self.options.retain(|(given, value)| {
            let this = *given == name;
            if this {
                taken.push(value.clone());
            }
            !this
        });
        taken
    }

    /// Takes a switch, and says whether it was given.
    fn switch(&mut self, name: &str) -> bool {
        match self.switches.iter().position(|given| *given == name) {
            Some(at) => {
                self.switches.remove(at);
                true
            }
            None => false,
        }
    }

    /// The words, with what came after `--`: all of it is what the command is about.
    fn all(&self) -> Vec<String> {
        [self.words.as_slice(), self.after.as_slice()].concat()
    }

    /// Whether help was asked for: `--help` before any text, or `-h` as the one word after
    /// the command's name. Never run as the command with "--help" for its text.
    fn asks_for_help(&self) -> bool {
        let named = match self.words.first().map(String::as_str) {
            Some(
                "project" | "team" | "task" | "host" | "memory" | "spec" | "consensus" | "routine" | "browser"
                | "desktop",
            ) => 2,
            _ => 1,
        };
        self.help
            || (self.after.is_empty()
                && (2..=named + 1).contains(&self.words.len())
                && self.words.last().is_some_and(|word| word == "-h"))
    }
}

fn text_of(words: &[String], what: &str) -> Result<String, String> {
    let text = words.join(" ");
    if text.trim().is_empty() {
        Err(format!("{what} is missing"))
    } else {
        Ok(text)
    }
}

fn one<'a>(words: &'a [String], at: usize, what: &str) -> Result<&'a str, String> {
    words.get(at).map(String::as_str).filter(|word| !word.is_empty()).ok_or_else(|| format!("{what} is missing"))
}

fn looks_like_a_task(word: &str) -> bool {
    let rest = word.strip_prefix("T-").or_else(|| word.strip_prefix("t-"));
    rest.is_some_and(|digits| !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()))
}

/// A command that takes just so many words takes no more: one left over was meant for
/// something, and the command is not run without it.
fn no_more(words: &[String], most: usize, written: &str) -> Result<(), String> {
    match words.get(most) {
        Some(extra) => Err(format!("cf4 {written} takes nothing more: {extra:?} would have been left unread")),
        None => Ok(()),
    }
}

/// As [`no_more`], for private commands (`cf4 spec`, `cf4 memory withdraw`), which say back
/// nothing written.
fn no_more_of_a_spec(words: &[String], most: usize, written: &str) -> Result<(), String> {
    if words.len() > most {
        return Err(format!("cf4 {written} takes nothing more: a word would have been left unread"));
    }
    Ok(())
}

fn parse_text_or_source(
    before: &[String],
    after: &[String],
    file: Option<String>,
    what: &str,
    required: bool,
) -> Result<(String, Option<TextSource>), String> {
    if let Some(path) = file {
        if !before.is_empty() || !after.is_empty() {
            return Err(format!("pass {what} inline or with --file, not both"));
        }
        if path.trim().is_empty() {
            return Err("--file needs a path".to_owned());
        }
        return Ok((String::new(), Some(TextSource::File(PathBuf::from(path)))));
    }
    if after.is_empty() && before.len() == 1 && before[0] == "-" {
        return Ok((String::new(), Some(TextSource::Stdin)));
    }
    let combined = [before, after].concat();
    if required {
        Ok((text_of(&combined, what)?, None))
    } else {
        Ok((combined.join(" "), None))
    }
}

/// The text of a `cf4 consensus` command: the words after its verb, `-` or `--file`.
fn consensus_text(
    line: &mut Line,
    after: &[String],
    what: &str,
    required: bool,
) -> Result<(String, Option<TextSource>), String> {
    let file = line.option("--file");
    parse_text_or_source(line.words.get(2..).unwrap_or(&[]), after, file, what, required)
}

/// How many a command is to bring at most (`--limit`).
fn limit_of(line: &mut Line) -> Result<Option<u32>, &'static str> {
    let positive = |raw: String| raw.parse().ok().filter(|n| *n > 0).ok_or("--limit takes a positive integer");
    line.option("--limit").map(positive).transpose()
}

/// The round an option of a `cf4 consensus` command names.
fn consensus_round(line: &mut Line, option: &str) -> Result<Option<u32>, String> {
    line.option(option).map(|raw| consensus_cmd::round_of(&raw)).transpose()
}

fn some_text(text: String) -> Option<String> {
    (!text.trim().is_empty()).then_some(text)
}

/// A command's text given with `flag`: inline, from stdin (`flag -`), or from `--file <path>`;
/// never two of them. Text read from stdin or a file is read before the call is sent.
fn text_option_or_source(
    flag: &str,
    inline: Option<String>,
    file: Option<String>,
) -> Result<(Option<String>, Option<TextSource>), String> {
    if inline.is_some() && file.is_some() {
        return Err(format!("pass {flag} or --file, not both"));
    }
    if let Some(path) = file {
        if path.trim().is_empty() {
            return Err("--file needs a path".to_owned());
        }
        return Ok((None, Some(TextSource::File(PathBuf::from(path)))));
    }
    if inline.as_deref() == Some("-") {
        return Ok((None, Some(TextSource::Stdin)));
    }
    Ok((inline, None))
}

fn parse_brief_or_source(brief: Option<String>, file: Option<String>) -> Result<(String, Option<TextSource>), String> {
    let (brief, source) = text_option_or_source("--brief", brief, file)?;
    Ok((brief.unwrap_or_default(), source))
}

fn parse_task_id_list(raw: Option<String>, flag: &str) -> Result<Option<Vec<String>>, String> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let mut ids = Vec::new();
    for part in raw.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            return Err(format!("{flag} takes comma-separated task IDs like T-12,T-19"));
        }
        ids.push(trimmed.to_owned());
    }
    if ids.is_empty() {
        return Err(format!("{flag} takes comma-separated task IDs like T-12,T-19"));
    }
    Ok(Some(ids))
}

pub(crate) const MEMORY_KINDS: [MemoryKind; 3] = [MemoryKind::Decision, MemoryKind::Finding, MemoryKind::Verification];

pub(crate) fn memory_kind_of(word: &str) -> Result<MemoryKind, String> {
    MEMORY_KINDS
        .into_iter()
        .find(|kind| kind.word() == word)
        .ok_or_else(|| "a memory kind is decision, finding, or verification".to_owned())
}

fn memory_topic_of(word: &str) -> Result<MemoryTopic, String> {
    MemoryTopic::from_word(word)
        .ok_or_else(|| format!("a memory topic is requirement, choice, change, risk, test, or gap, not {word}"))
}

fn memory_limitation_of(word: Option<String>) -> Result<Option<MemoryLimitation>, String> {
    word.map(|w| {
        MemoryLimitation::from_word(&w).ok_or_else(|| {
            format!("a memory limitation is unknown, partial, sample, environment, or none_stated, not {w}")
        })
    })
    .transpose()
}

fn memory_verdict_of(word: Option<String>) -> Result<Option<MemoryVerdict>, String> {
    word.map(|w| {
        MemoryVerdict::from_word(&w)
            .ok_or_else(|| format!("a memory verdict is pass, fail, inconclusive, or not_run, not {w}"))
    })
    .transpose()
}

/// What `cf4 spec` takes after its name.
fn spec_commands(member: bool) -> String {
    SPEC_COMMANDS
        .iter()
        .map(|command| command.trim_start_matches("spec "))
        .filter(|command| !member || *command != "export")
        .collect::<Vec<_>>()
        .join(", ")
}

/// What `cf4 browser` takes after its name.
fn browser_commands() -> String {
    let commands = browser_cmd::BROWSER_COMMANDS.iter().map(|command| command.trim_start_matches("browser "));
    commands.collect::<Vec<_>>().join(", ")
}

/// What `cf4 desktop` without one of its actions is told: where this host's are said, never a list
/// that could name one this host does not run (`T-1929` §4.2).
const DESKTOP_ACTIONS_ARE_SAID: &str = "cf4 desktop status says the actions this host runs now and how each is written";

/// A desktop action as the command line sends it, once its fields keep their rules together.
fn desktop_run(op: DesktopOp) -> Result<Command, String> {
    Ok(Command::Call(BoardCall::DesktopRun { op: desktop_cmd::checked(op)? }))
}

/// The spec a `cf4 spec` command names after its verb.
fn spec_slug(words: &[String]) -> Result<String, String> {
    specs_cmd::slug_of(one(words, 2, "the spec's slug")?)
}

/// One spec call per item of a list ([`specs_cmd::list_of`] reads at least one): a single one as
/// it always was, more as a batch sent in turn.
fn spec_calls<T>(items: Vec<T>, call: impl Fn(T) -> BoardCall) -> Command {
    let mut calls: Vec<BoardCall> = items.into_iter().map(call).collect();
    if calls.len() == 1 {
        Command::Call(calls.remove(0))
    } else {
        Command::SpecBatch { calls }
    }
}

/// Each of a repeatable option's values read by `read`; `None` when it was not given at all.
fn given<T>(values: Vec<String>, read: impl Fn(&str) -> Result<T, String>) -> Result<Option<Vec<T>>, String> {
    if values.is_empty() {
        return Ok(None);
    }
    values.iter().map(|value| read(value)).collect::<Result<_, _>>().map(Some)
}

fn parse_task_memory_flags(line: &mut Line) -> Result<Option<MemoryContribution>, String> {
    let memory_kind = line.option("--memory");
    let topic = line.option("--topic");
    let summary = line.option("--summary");
    let limitation = line.option("--limitation");
    let verdict = line.option("--verdict");
    let supersedes = line.option("--supersedes");
    let Some(kind_word) = memory_kind else {
        if topic.is_some() || summary.is_some() || limitation.is_some() || verdict.is_some() || supersedes.is_some() {
            return Err(
                "--topic, --summary, --limitation, --verdict, and --supersedes require --memory <kind>".to_owned()
            );
        }
        return Ok(None);
    };
    let kind = memory_kind_of(&kind_word)?;
    let topic = memory_topic_of(&topic.ok_or("--memory requires --topic <requirement|choice|change|risk|test|gap>")?)?;
    let limitation = memory_limitation_of(limitation)?;
    let verdict = memory_verdict_of(verdict)?;
    Ok(Some(MemoryContribution { kind, topic, summary, basis: None, limitation, attempt: None, verdict, supersedes }))
}

pub fn parse(args: &[String], cwd: &Path) -> Result<Invocation, String> {
    parse_for(args, cwd, false)
}

pub(crate) fn parse_for(args: &[String], cwd: &Path, member: bool) -> Result<Invocation, String> {
    let mut line = Line::read(args)?;
    let socket = line.option("--socket").map(PathBuf::from);
    let project = line.option("--project");
    let machine = line.option("--machine");
    let json = line.switch("--json");
    let mut spec_body = specs_cmd::SpecBodyMode::Compact;
    if line.asks_for_help() {
        return Ok(Invocation { socket, project, machine, json, spec_body, command: Command::Help, text_source: None });
    }
    let mut text_source: Option<TextSource> = None;

    // The command as it was written, for what is said of it afterwards.
    let written = line.words.iter().take(2).cloned().collect::<Vec<_>>().join(" ");
    // Its words, with what came after `--`. Two commands read what comes after `--` as
    // something of its own (the harness's arguments of a member) and say so.
    let all = line.all();
    let words = line.words.clone();
    let after = line.after.clone();
    let mut verb: Vec<&str> = all.iter().take(2).map(String::as_str).collect();
    if let ["desktop", command] = verb.as_mut_slice() {
        *command = desktop_cmd::subcommand_of(command);
    }
    let command = match verb.as_slice() {
        [] if line.switch("--version") => Command::Version,
        ["-V", ..] => {
            no_more(&all, 1, "-V")?;
            Command::Version
        }
        [] | ["help" | "--help" | "-h", ..] => Command::Help,
        // A harness's hook is never an error, whatever it is handed.
        ["session-role", ..] => {
            let mode = if line.switch("--notify") {
                SessionRoleMode::Notify
            } else if line.switch("--turn") {
                SessionRoleMode::Turn
            } else if line.switch("--mid-turn") {
                SessionRoleMode::MidTurn
            } else if line.switch("--quiet") {
                SessionRoleMode::Quiet
            } else if line.switch("--guard") {
                SessionRoleMode::Guard
            } else if line.switch("--status-line") {
                SessionRoleMode::StatusLine
            } else if line.switch("--stop-failure") {
                SessionRoleMode::StopFailure
            } else if line.switch("--stop") {
                SessionRoleMode::Stop
            } else if line.switch("--permission-timeout") {
                SessionRoleMode::PermissionTimeout
            } else {
                SessionRoleMode::Role
            };
            let notify = mode == SessionRoleMode::Notify;
            let first = words.get(1).cloned().or_else(|| after.first().cloned());
            return Ok(Invocation {
                socket,
                project,
                machine,
                json,
                spec_body,
                command: Command::SessionRole {
                    role: (!notify).then(|| first.as_ref().map(PathBuf::from)).flatten(),
                    mode,
                    payload: notify.then_some(first).flatten(),
                },
                text_source: None,
            });
        }
        // Exactly these two words, before any `--`: read before the plain server, which a
        // member's own must never become. Where its host and project are is the launch's to say.
        ["mcp", "member"] if words.len() == 2 && after.is_empty() => {
            if let Some(routed) =
                [("--socket", socket.is_some()), ("--project", project.is_some()), ("--machine", machine.is_some())]
                    .into_iter()
                    .find_map(|(name, given)| given.then_some(name))
            {
                return Err(format!(
                    "cf4 mcp member takes no {routed}: its host is CF4_SOCKET alone, as its terminal was started"
                ));
            }
            Command::McpMember
        }
        ["mcp", ..] => {
            no_more(&all, 1, "mcp")?;
            Command::Mcp
        }
        ["host", "stop"] => {
            no_more(&all, 2, &written)?;
            Command::HostStop
        }
        ["doctor", ..] => {
            no_more(&all, 1, "doctor")?;
            Command::Doctor
        }
        ["relay", ..] => {
            no_more(&all, 1, "relay")?;
            Command::Relay
        }
        ["remote", "start"] => {
            no_more(&all, 3, "remote start")?;
            Command::RemoteStart { machine: one(&all, 2, "the saved machine's name or id")?.to_owned() }
        }
        ["board" | "status", ..] => {
            no_more(&all, 1, verb[0])?;
            let watch = line.switch("--watch");
            let active = line.switch("--active");
            let waiting = line.switch("--waiting");
            if active && waiting {
                return Err("choose either --active or --waiting, not both".to_owned());
            }
            let tasks = if active {
                Some(BoardTaskFilter::Active)
            } else if waiting {
                Some(BoardTaskFilter::Waiting)
            } else {
                None
            };
            Command::Board { watch, tasks }
        }
        ["screen", ..] => {
            no_more(&all, 3, "screen")?;
            let task = all.get(2).map(|task| {
                if looks_like_a_task(task) {
                    Ok(task.to_uppercase())
                } else {
                    Err(format!("cf4 screen <name> [<T-n>]: {task:?} does not name a task"))
                }
            });
            Command::Screen { member: one(&all, 1, "which team member")?.to_owned(), task: task.transpose()? }
        }
        ["inbox", ..] => {
            no_more(&all, 1, "inbox")?;
            Command::Call(BoardCall::Inbox)
        }
        ["role", ..] => {
            no_more(&all, 1, "role")?;
            Command::Call(BoardCall::RoleBrief)
        }
        ["messages", ..] => {
            no_more(&all, 1, "messages")?;
            let all_flag = line.switch("--all");
            let full = line.switch("--full");
            let compact = line.switch("--compact");
            let task_id = line.option("--task");
            let before_id = line.option("--before");
            let find = line.option("--find");
            let message_id = line.option("--message");
            let limit = limit_of(&mut line)?;
            if !all_flag {
                if full
                    || compact
                    || task_id.is_some()
                    || before_id.is_some()
                    || limit.is_some()
                    || find.is_some()
                    || message_id.is_some()
                {
                    return Err(
                        "--task, --before, --limit, --find, --compact, --message, and --full require --all".to_owned()
                    );
                }
                Command::Call(BoardCall::ForYou)
            } else if message_id.is_some() {
                if full || compact || task_id.is_some() || before_id.is_some() || limit.is_some() || find.is_some() {
                    return Err(
                        "--message cannot be combined with --full, --task, --before, --limit, --find, or --compact"
                            .to_owned(),
                    );
                }
                Command::Call(BoardCall::LogPage {
                    task_id: None,
                    before_id: None,
                    limit: None,
                    find: None,
                    compact: false,
                    message_id,
                })
            } else if full {
                if compact || task_id.is_some() || before_id.is_some() || limit.is_some() || find.is_some() {
                    return Err(
                        "--full cannot be combined with --task, --before, --limit, --find, --compact, or --message"
                            .to_owned(),
                    );
                }
                Command::MessagesFull
            } else {
                Command::Call(BoardCall::LogPage { task_id, before_id, limit, find, compact, message_id: None })
            }
        }
        ["ask", ..] => {
            let file = line.option("--file");
            // A task ID before `--` asserts the caller's task scope.
            let before = words.get(1..).unwrap_or(&[]);
            let (task_id, before) = match before.split_first() {
                Some((first, more))
                    if looks_like_a_task(first) && (file.is_some() || !(more.is_empty() && after.is_empty())) =>
                {
                    (Some(first.clone()), more)
                }
                _ => (None, before),
            };
            let (question, src) = parse_text_or_source(before, &after, file, "the question", true)?;
            text_source = src;
            Command::Call(BoardCall::Ask { question, task_id })
        }
        ["say", ..] => {
            let task_id = line.option("--task");
            let file = line.option("--file");
            let to = one(&all, 1, "who to write to")?.to_owned();
            // Words after `<to>`: if `<to>` was before `--`, inline body comes from `words[2..]` + `after`;
            // if `<to>` itself came after `--`, inline body comes from `after[1..]`.
            let (before_body, after_body): (&[String], &[String]) = if words.len() >= 2 {
                (words.get(2..).unwrap_or(&[]), &after)
            } else {
                (&[], after.get(1..).unwrap_or(&[]))
            };
            let (body, src) = parse_text_or_source(before_body, after_body, file, "the text", true)?;
            text_source = src;
            Command::Call(BoardCall::Say { to, body, task_id })
        }
        ["answer", ..] => {
            let file = line.option("--file");
            let message_id = one(&all, 1, "which question (m-<n>)")?.to_owned();
            let (before_body, after_body): (&[String], &[String]) = if words.len() >= 2 {
                (words.get(2..).unwrap_or(&[]), &after)
            } else {
                (&[], after.get(1..).unwrap_or(&[]))
            };
            let (body, src) = parse_text_or_source(before_body, after_body, file, "the answer", true)?;
            text_source = src;
            Command::Call(BoardCall::Answer { message_id, body })
        }
        ["project", "list"] => {
            no_more(&all, 2, &written)?;
            Command::Call(BoardCall::ProjectList)
        }
        ["project", "resume"] => {
            no_more(&all, 2, &written)?;
            Command::Call(BoardCall::ProjectResume)
        }
        ["project", "close"] => {
            no_more(&all, 2, &written)?;
            Command::Call(BoardCall::ProjectClose)
        }
        ["project", "archive"] => {
            no_more(&all, 2, &written)?;
            Command::Call(BoardCall::ProjectArchive)
        }
        ["project", "restore"] => {
            no_more(&all, 2, &written)?;
            Command::Call(BoardCall::ProjectRestore)
        }
        ["project", "remove"] => {
            no_more(&all, 2, &written)?;
            Command::Call(BoardCall::ProjectRemove)
        }
        ["message", "approve"] => {
            let file = line.option("--file");
            let reviewed = line
                .option("--reviewed")
                .map(|word| {
                    word.trim().parse::<u32>().map_err(|_| {
                        format!(
                            "--reviewed takes the revision of the draft you reviewed (0, 1, 2, …, as cf4 history \
                             --message shows it), not {word:?}"
                        )
                    })
                })
                .transpose()?;
            let message_id = one(&all, 2, "which message (m-<n>)")?.to_owned();
            let (before_body, after_body) = if line.words.len() >= 3 {
                (&line.words[3..], after.as_slice())
            } else {
                (&[][..], after.get(3 - line.words.len()..).unwrap_or(&[]))
            };
            let written = !before_body.is_empty() || !after_body.is_empty();
            let (body_text, src) = parse_text_or_source(before_body, after_body, file, "the approved text", false)?;
            // Text left out approves the draft as it reads; text given is the person's edit, and a
            // blank edit is refused, never taken for none (`T-606`). Read from `-` or a file, it is
            // refused when it is read.
            if src.is_none() && written && body_text.trim().is_empty() {
                return Err("the approved text is blank: leave it out to send the draft as it reads, or write \
                            your edit"
                    .to_owned());
            }
            text_source = src;
            let body = (!body_text.trim().is_empty()).then_some(body_text);
            Command::Call(BoardCall::MessageApprove { message_id, body, reviewed })
        }
        ["message", "revise"] => {
            let file = line.option("--file");
            let message_id = one(&all, 2, "which draft (m-<n>)")?.to_owned();
            let (before_body, after_body) = if line.words.len() >= 3 {
                (&line.words[3..], after.as_slice())
            } else {
                (&[][..], after.get(3 - line.words.len()..).unwrap_or(&[]))
            };
            let (body, src) = parse_text_or_source(before_body, after_body, file, "the revised text", true)?;
            text_source = src;
            Command::Call(BoardCall::MessageRevise { message_id, body })
        }
        ["message", "decline"] => {
            let file = line.option("--file");
            let message_id = one(&all, 2, "which message (m-<n>)")?.to_owned();
            let (before_body, after_body) = if line.words.len() >= 3 {
                (&line.words[3..], after.as_slice())
            } else {
                (&[][..], after.get(3 - line.words.len()..).unwrap_or(&[]))
            };
            let (reason_text, src) = parse_text_or_source(before_body, after_body, file, "the reason", false)?;
            text_source = src;
            let reason = (!reason_text.trim().is_empty()).then_some(reason_text);
            Command::Call(BoardCall::MessageDecline { message_id, reason })
        }
        ["project", "specs"] => {
            no_more(&all, 2, &written)?;
            let on_flag = line.switch("--on");
            let off_flag = line.switch("--off");
            let follow_flag = line.switch("--follow");
            if [on_flag, off_flag, follow_flag].into_iter().filter(|b| *b).count() > 1 {
                return Err("choose at most one of --on, --off, or --follow".to_owned());
            }
            let on = if on_flag {
                Some(true)
            } else if off_flag {
                Some(false)
            } else {
                None
            };
            let folder = line.option("--folder").filter(|s| !s.trim().is_empty());
            let variant = match line.option("--variant") {
                None => None,
                Some(raw) => Some(
                    cf_proto::SpecVariant::from_name(&raw)
                        .ok_or_else(|| format!("spec variant must be core, core-html, tdd, or tdd-html, not {raw}"))?,
                ),
            };
            Command::Call(BoardCall::ProjectSpecsSet { on, folder, variant })
        }
        ["specs", "set"] => {
            no_more(&all, 2, &written)?;
            let on_flag = line.switch("--on");
            let off_flag = line.switch("--off");
            if on_flag == off_flag {
                return Err("pass either --on or --off to `cf4 specs set`".to_owned());
            }
            let folder = line.option("--folder").filter(|s| !s.trim().is_empty());
            let variant = match line.option("--variant") {
                None => None,
                Some(raw) => Some(
                    cf_proto::SpecVariant::from_name(&raw)
                        .ok_or_else(|| format!("spec variant must be core, core-html, tdd, or tdd-html, not {raw}"))?,
                ),
            };
            Command::Call(BoardCall::SpecsSet { on: on_flag, folder, variant })
        }
        ["specs", "tree"] => {
            no_more(&all, 2, &written)?;
            Command::Call(BoardCall::SpecsTree)
        }
        ["specs"] => {
            no_more(&all, 1, "specs")?;
            Command::Call(BoardCall::SpecsGet)
        }
        ["rules"] => {
            no_more(&all, 1, "rules")?;
            Command::RulesShow { block: None }
        }
        ["rules", "show"] => {
            no_more(&all, 3, &written)?;
            Command::RulesShow { block: all.get(2).map(|word| RulesBlock::from_word(word)).transpose()? }
        }
        ["rules", "set"] => {
            let file = line.option("--file");
            let block = RulesBlock::from_word(one(&all, 2, "whose rules (all or a role)")?)?;
            let (before, after_text) = if line.words.len() >= 3 {
                (&line.words[3..], after.as_slice())
            } else {
                (&[][..], after.get(3 - line.words.len()..).unwrap_or(&[]))
            };
            let (text, src) = parse_text_or_source(before, after_text, file, "the rules' text", false)?;
            // Piped or from a file, it is checked once it is read (`apply_text_source`).
            let text = match src {
                Some(_) => text,
                None if before.is_empty() && after_text.is_empty() => {
                    return Err("the rules' text is missing".to_owned());
                }
                None => block.checked_text(&text)?,
            };
            text_source = src;
            Command::Call(block.set(text))
        }
        ["rules", "clear"] => {
            no_more(&all, 3, &written)?;
            let block = RulesBlock::from_word(one(&all, 2, "whose rules (all or a role)")?)?;
            Command::Call(block.set(String::new()))
        }
        ["project", "add"] => {
            // One optional folder before `--`; what comes after `--` are the Chief harness's own
            // arguments (`-- <chief-args...>`).
            if words.len() > 3 {
                return Err("project add takes one folder".to_owned());
            }
            // From the person's home it goes as it is written, and the host reads it: a
            // shell leaves `~` as it is inside quotes, and joined to where the person is it
            // named a folder of that spelling there.
            let from_home = |dir: &str| dir == "~" || dir.starts_with("~/") || dir.starts_with("~\\");
            let dir = match words.get(2) {
                None if machine.is_some() => {
                    return Err("with --machine, pass the folder path on the remote host explicitly".to_owned());
                }
                None => cwd.to_string_lossy().into_owned(),
                Some(dir) if dir.trim().is_empty() => {
                    return Err("the folder to add is empty; with no folder named, the \
                                one you are in is added"
                        .to_owned());
                }
                // On a remote machine, forward the raw folder string untouched so the remote host
                // resolves `~`, Windows drive letters, or POSIX paths on its own OS (`RM-05`).
                Some(dir) if machine.is_some() || from_home(dir) => dir.clone(),
                Some(dir) => cwd.join(dir).to_string_lossy().into_owned(),
            };
            let name = line.option("--name");
            let new_project = line.switch("--new");
            let harness = line.option("--harness");
            let model = line.option("--model");
            let effort = line.option("--effort");
            let chief_name = line.option("--chief-name");
            if new_project && harness.is_none() {
                return Err("a new project requires a Chief: pass --harness <harness>".to_owned());
            }
            Command::ProjectAdd { dir, name, new_project, harness, model, effort, chief_name, chief_args: after }
        }
        ["team", "add"] => {
            let is_consensus_coordinator = line.switch("--coordinator");
            let in_consensus = line.switch("--in-consensus");
            let role = match line.option("--role") {
                // Only a Counsel has a place in the Consensus Group.
                None if is_consensus_coordinator || in_consensus => MemberRole::Counsel,
                role => role_of(role)?,
            };
            let tier = tier_of(line.option("--tier"))?;
            let harness =
                line.option("--harness").ok_or("say which harness the team member runs: --harness <harness>")?;
            let model = line.option("--model");
            let effort = line.option("--effort");
            // What comes after `--` is the harness's own arguments for this member.
            no_more(&words, 3, &written)?;
            Command::Call(BoardCall::MemberAdd {
                session_id: None,
                name: one(&words, 2, "the team member's name")?.to_owned(),
                role,
                tier,
                harness,
                model,
                effort,
                // Checked against a read of the harness's models the host makes for it.
                read: None,
                args: after,
                is_consensus_coordinator,
                in_consensus,
            })
        }
        ["team", "consensus"] => {
            no_more(&all, 4, &written)?;
            let name = one(&all, 2, "the Counsel's name")?.to_owned();
            let in_consensus = match one(&all, 3, "on or off")? {
                "on" => true,
                "off" => false,
                other => return Err(format!("a Counsel's part in the Consensus Group is on or off, not {other}")),
            };
            Command::Call(BoardCall::MemberConsensusSet { name, in_consensus })
        }
        ["consensus", "ask"] => {
            let kind = match (line.switch("--followup"), line.switch("--verify")) {
                (false, false) => ConsensusCallKind::First,
                (true, false) => ConsensusCallKind::Followup,
                (false, true) => ConsensusCallKind::Verify,
                (true, true) => return Err("choose one of --followup or --verify".to_owned()),
            };
            let (question, src) = consensus_text(&mut line, &after, "the question", false)?;
            text_source = src;
            Command::Call(BoardCall::ConsensusAsk {
                kind,
                round: consensus_round(&mut line, "--round")?,
                title: line.option("--title"),
                question: some_text(question),
                context: line.option("--context"),
                to: line
                    .option("--to")
                    .map(|names| names.split(',').map(|name| name.trim().to_owned()).collect())
                    .unwrap_or_default(),
                parent: consensus_round(&mut line, "--parent")?,
                replace: line.switch("--replace"),
            })
        }
        ["consensus", "amend"] => {
            let (body, src) = consensus_text(&mut line, &after, "the amendment", true)?;
            text_source = src;
            Command::Call(BoardCall::ConsensusAmend { round: consensus_round(&mut line, "--round")?, body })
        }
        ["consensus", "note"] => {
            let title = text_of(all.get(2..).unwrap_or(&[]), "the title")?;
            let question = line.option("--question").ok_or("say what question to note: --question \"<question>\"")?;
            Command::Call(BoardCall::ConsensusNote { title, question, context: line.option("--context") })
        }
        ["consensus", "close"] => {
            let (synthesis, src) = consensus_text(&mut line, &after, "the synthesis", false)?;
            text_source = src;
            Command::Call(BoardCall::ConsensusClose {
                round: consensus_round(&mut line, "--round")?,
                synthesis: some_text(synthesis),
            })
        }
        ["consensus", "list"] => {
            no_more(&all, 2, &written)?;
            Command::Call(consensus_cmd::list_call(
                line.option("--find"),
                consensus_round(&mut line, "--before")?,
                limit_of(&mut line)?,
            ))
        }
        ["consensus", "show"] => {
            no_more(&all, 3, &written)?;
            let round = all.get(2).map(|raw| consensus_cmd::round_of(raw)).transpose()?;
            Command::Call(BoardCall::ConsensusShow { round })
        }
        ["consensus", "reply"] => {
            let (body, src) = consensus_text(&mut line, &after, "the reply", true)?;
            text_source = src;
            Command::Call(BoardCall::ConsensusReply { round: consensus_round(&mut line, "--round")?, body })
        }
        ["consensus", "clarify"] => {
            let (body, src) = consensus_text(&mut line, &after, "the question", true)?;
            text_source = src;
            Command::Call(BoardCall::ConsensusClarify { round: consensus_round(&mut line, "--round")?, body })
        }
        ["consensus", "skip"] => {
            no_more(&all, 3, &written)?;
            let member = one(&all, 2, "who to go on without")?.trim_start_matches('@').to_owned();
            Command::Call(BoardCall::ConsensusSkip { round: consensus_round(&mut line, "--round")?, member })
        }
        ["consensus", "summarize-now"] => {
            no_more(&all, 2, &written)?;
            Command::Call(BoardCall::ConsensusSummarizeNow { round: consensus_round(&mut line, "--round")? })
        }
        ["consensus", ..] => return Err(format!("cf4 consensus takes one of: {}", consensus_cmd::COMMANDS)),
        ["routine", "list"] => {
            no_more(&all, 2, &written)?;
            Command::Call(BoardCall::RoutineList)
        }
        ["routine", "draft"] => {
            no_more(&all, 2, &written)?;
            let (prompt, src) = text_option_or_source("--prompt", line.option("--prompt"), line.option("--file"))?;
            if prompt.is_none() && src.is_none() {
                return Err(
                    "say what the routine asks: --prompt \"<text>\" (or --prompt - or --file <path>)".to_owned()
                );
            }
            text_source = src;
            let mut need = |option: &str| {
                line.option(option).ok_or_else(|| format!("cf4 {written} needs {option} (see cf4 --help)"))
            };
            let (name, members) = (need("--name")?, routines_cmd::listed(&need("--members")?));
            let schedule = routines_cmd::schedule_of(
                line.option("--days").map(|raw| routines_cmd::days_of(&raw)).transpose()?,
                line.option("--times").map(|raw| routines_cmd::listed(&raw)),
                line.option("--timezone"),
            )
            .map_err(routines_cmd::ScheduleError::into_message)?;
            let timeout =
                line.option("--timeout").map(|raw| routines_cmd::timeout_of(raw.trim().parse().ok())).transpose()?;
            let prompt = prompt.unwrap_or_default();
            Command::Call(routines_cmd::draft(name, prompt, members, line.switch("--coordinated"), schedule, timeout))
        }
        ["routine", ..] => return Err("cf4 routine takes one of: list, draft".to_owned()),
        ["project", "thread"] => Command::Call(BoardCall::ProjectThreadStart {
            name: text_of(all.get(2..).unwrap_or(&[]), "the thread's name")?,
            description: line.option("--description"),
            fork: line.switch("--fork"),
        }),
        ["project", "rename"] => Command::Call(BoardCall::ProjectRename {
            name: text_of(all.get(2..).unwrap_or(&[]), "the name")?,
            workspace: false,
        }),
        // Empty takes the description away, so no text is not an error here.
        ["project", "describe"] => {
            Command::Call(BoardCall::ProjectDescribe { description: all.get(2..).unwrap_or(&[]).join(" ") })
        }
        ["harnesses", ..] => {
            no_more(&all, 1, "harnesses")?;
            Command::Call(BoardCall::Harnesses)
        }
        ["models", ..] => {
            no_more(&all, 2, "models")?;
            Command::Call(BoardCall::Models {
                harness: one(&all, 1, "which harness")?.to_owned(),
                refresh: line.switch("--refresh"),
            })
        }
        ["team", "change"] => {
            let harness =
                line.option("--harness").ok_or("say which harness the team member runs: --harness <harness>")?;
            let model = line.option("--model");
            let effort = line.option("--effort");
            let new_name = line.option("--name");
            no_more(&words, 3, &written)?;
            Command::Call(BoardCall::MemberChange {
                name: one(&words, 2, "the team member's name")?.to_owned(),
                new_name,
                harness,
                model,
                effort,
                read: None,
                args: after,
            })
        }
        ["history", ..] => {
            no_more(&all, 1, "history")?;
            let page = match line.option("--page") {
                Some(page) => Some(
                    page.parse::<u32>()
                        .ok()
                        .filter(|n| *n > 0)
                        .ok_or("--page takes a page's number: 1 is the most recent")?,
                ),
                None => None,
            };
            let message_id = line.option("--message");
            let of = line.option("--of");
            let find = line.option("--find");
            let participant = line.option("--participant");
            let tools = line.switch("--tools");
            let dialogue = line.switch("--dialogue");
            if message_id.is_some() && (page.is_some() || find.is_some() || tools || participant.is_some() || dialogue)
            {
                return Err("--message cannot be combined with --page, --find, --tools, --participant, or --dialogue"
                    .to_owned());
            }
            if dialogue && tools {
                return Err("--dialogue cannot be combined with --tools".to_owned());
            }
            Command::Call(BoardCall::History {
                message_id,
                of,
                page,
                find,
                tools,
                before: None,
                limit: None,
                participant,
                dialogue,
            })
        }
        ["team", "switch"] => {
            let harness = line.option("--harness");
            let model = line.option("--model");
            let effort = line.option("--effort");
            let now = line.switch("--now");
            let skip_history = line.switch("--fresh");
            no_more(&all, 3, &written)?;
            let name = one(&all, 2, "the Chief's or Counsel's name")?.to_owned();
            match harness {
                Some(harness) => Command::Call(BoardCall::MemberSwitch {
                    name,
                    harness,
                    model,
                    effort,
                    read: None,
                    now,
                    skip_history,
                }),
                None if now && model.is_none() && effort.is_none() && !skip_history => {
                    Command::Call(BoardCall::MemberSwitchNow { name })
                }
                None if now => {
                    return Err("cf4 team switch <name> --now executes a pending switch and cannot be combined with \
                         --model, --effort, or --fresh without --harness <harness>"
                        .to_owned());
                }
                None => {
                    return Err("say which harness it is switched to: --harness <harness> (or pass --now alone to \
                         execute a pending switch)"
                        .to_owned());
                }
            }
        }
        ["team", "retry"] => {
            no_more(&all, 3, &written)?;
            let name = one(&all, 2, "the team member's name")?.to_owned();
            Command::Call(BoardCall::MemberRetry { name, key: retry_key_of(&mut line)? })
        }
        ["team", "verify-access"] => {
            no_more(&all, 3, &written)?;
            let name = one(&all, 2, "the team member's name")?.to_owned();
            Command::Call(BoardCall::MemberVerifyAccess { name, key: retry_key_of(&mut line)? })
        }
        ["team", "retry-schedule"] => {
            no_more(&all, 3, &written)?;
            let name = one(&all, 2, "the team member's name")?.to_owned();
            let key = retry_key_of(&mut line)?;
            let at_ms = line.option("--at").map(|at| utc_ms_of(&at)).transpose()?;
            Command::Call(BoardCall::MemberRetrySchedule { name, key, at_ms })
        }
        ["team", "retry-cancel"] => {
            no_more(&all, 3, &written)?;
            let name = one(&all, 2, "the team member's name")?.to_owned();
            Command::Call(BoardCall::MemberRetryCancel { name, key: retry_key_of(&mut line)? })
        }
        ["project", "retry-all"] => {
            no_more(&all, 2, &written)?;
            Command::Call(BoardCall::ProjectRetryQuota)
        }
        ["team", "stop"] => {
            no_more(&all, 3, &written)?;
            Command::Call(BoardCall::MemberStop { name: one(&all, 2, "the team member's name")?.to_owned() })
        }
        ["team", "start"] => {
            no_more(&all, 3, &written)?;
            Command::Call(BoardCall::MemberStart { name: one(&all, 2, "the team member's name")?.to_owned() })
        }
        ["team", "tier"] => {
            no_more(&all, 4, &written)?;
            let tier = tier_of(Some(one(&all, 3, "the tier: critical, complex, standard or light")?.to_owned()))?
                .ok_or("say the tier: critical, complex, standard or light")?;
            Command::Call(BoardCall::MemberTier { name: one(&all, 2, "the team member's name")?.to_owned(), tier })
        }
        ["team", "remove"] => {
            no_more(&all, 3, &written)?;
            Command::Call(BoardCall::MemberRemove { name: one(&all, 2, "the team member's name")?.to_owned() })
        }
        ["task", "new"] => {
            let (brief, src) = parse_brief_or_source(line.option("--brief"), line.option("--file"))?;
            text_source = src;
            let assignee = line.option("--to");
            let tier = tier_of(line.option("--tier"))?;
            let role = line.option("--role").map(|word| role_of(Some(word))).transpose()?;
            let needs = parse_task_id_list(line.option("--needs"), "--needs")?;
            let checks = parse_task_id_list(line.option("--checks"), "--checks")?;
            let specs = specs_cmd::task_specs(line.every("--spec").iter().flat_map(|value| value.split(',')))?;
            let blind = line.switch("--blind");
            let after = line.option("--after");
            Command::Call(BoardCall::TaskNew {
                title: text_of(all.get(2..).unwrap_or(&[]), "the title")?,
                brief,
                assignee,
                tier,
                role,
                needs,
                after,
                checks,
                specs,
                blind,
            })
        }
        // By role and tier, its own route's when neither is named; or to a member the person names.
        ["task", "assign"] => {
            no_more(&all, 4, &written)?;
            let task_id = one(&all, 2, "which task (T-<n>)")?.to_owned();
            let member = all.get(3).cloned();
            let role = line.option("--role").map(|word| role_of(Some(word))).transpose()?;
            let tier = tier_of(line.option("--tier"))?;
            if member.is_some() && (role.is_some() || tier.is_some()) {
                return Err("give the task to a member by name, or by --role and --tier, not both".to_owned());
            }
            Command::Call(BoardCall::TaskAssign { task_id, member, role, tier })
        }
        // A brief given (inline, `-` or `--file`) replaces it; `--needs` and `--checks` replace
        // their whole list, and `none` (or nothing) clears them. Left out, each stays as it is.
        ["task", "edit"] => {
            no_more(&all, 3, &written)?;
            let task_id = one(&all, 2, "which task (T-<n>)")?.to_owned();
            let (inline, file) = (line.option("--brief"), line.option("--file"));
            let edits_brief = inline.is_some() || file.is_some();
            let (brief, src) = parse_brief_or_source(inline, file)?;
            text_source = src;
            let needs = match line.option("--needs") {
                Some(raw) if raw.trim().is_empty() || raw.trim().eq_ignore_ascii_case("none") => Some(Vec::new()),
                raw => parse_task_id_list(raw, "--needs")?,
            };
            let checks = match line.option("--checks") {
                Some(raw) if raw.trim().is_empty() || raw.trim().eq_ignore_ascii_case("none") => Some(Vec::new()),
                raw => parse_task_id_list(raw, "--checks")?,
            };
            if !edits_brief && needs.is_none() && checks.is_none() {
                return Err("say what to edit: --brief \"<text>\" (or - or --file <path>), --needs <T-12,T-19|none>, \
                            --checks <T-1,T-2|none>, or any combination"
                    .to_owned());
            }
            Command::Call(BoardCall::TaskEdit { task_id, brief: edits_brief.then_some(brief), needs, checks })
        }
        // With no task named, a member's own.
        ["task", "show"] => {
            no_more(&all, 3, &written)?;
            Command::Call(BoardCall::TaskShow { task_id: all.get(2).cloned() })
        }
        ["task", "accept"] => {
            let outcome = outcome_of(line.option("--outcome"))?;
            no_more(&all, 3, &written)?;
            Command::Call(BoardCall::TaskAccept { task_id: one(&all, 2, "which task (T-<n>)")?.to_owned(), outcome })
        }
        ["task", "rework"] => {
            let file = line.option("--file");
            let task_id = one(&all, 2, "which task (T-<n>)")?.to_owned();
            let (before_body, after_body): (&[String], &[String]) = if words.len() >= 3 {
                (words.get(3..).unwrap_or(&[]), &after)
            } else {
                (&[], after.get(3 - words.len()..).unwrap_or(&[]))
            };
            let (note, src) = parse_text_or_source(before_body, after_body, file, "what to change", true)?;
            text_source = src;
            Command::Call(BoardCall::TaskRework { task_id, note })
        }
        ["task", "cancel"] => {
            let file = line.option("--file");
            let task_id = one(&all, 2, "which task (T-<n>)")?.to_owned();
            let (before_body, after_body): (&[String], &[String]) = if words.len() >= 3 {
                (words.get(3..).unwrap_or(&[]), &after)
            } else {
                (&[], after.get(3 - words.len()..).unwrap_or(&[]))
            };
            let (reason_text, src) = parse_text_or_source(before_body, after_body, file, "the reason", false)?;
            text_source = src;
            let reason = (!reason_text.trim().is_empty()).then_some(reason_text);
            Command::Call(BoardCall::TaskCancel { task_id, reason })
        }
        ["task", "delete"] => {
            let task_id = one(&all, 2, "which task (T-<n>)")?.to_owned();
            no_more(&all, 3, "task delete")?;
            Command::Call(BoardCall::TaskDelete { task_id })
        }
        ["task", "delete-finished"] => {
            no_more(&all, 2, "task delete-finished")?;
            Command::Call(BoardCall::TasksDeleteFinished)
        }
        ["task", "finish"] => {
            let file = line.option("--file");
            let outcome = outcome_of(line.option("--outcome"))?;
            let memory = parse_task_memory_flags(&mut line)?;
            // A task may be named first; without one it is the task the member holds. Named
            // before `--` only: after it every word is the result's, one that looks like a
            // task's name too.
            let before = words.get(2..).unwrap_or(&[]);
            let (task_id, before) = match before.split_first() {
                Some((first, more))
                    if looks_like_a_task(first) && (file.is_some() || !(more.is_empty() && after.is_empty())) =>
                {
                    (Some(first.clone()), more)
                }
                _ => (None, before),
            };
            let (result, src) = parse_text_or_source(before, &after, file, "the result", true)?;
            text_source = src;
            Command::Call(BoardCall::TaskFinish { task_id, result, outcome, memory })
        }
        ["memory"] => return Err("cf4 memory takes one of: search, save, withdraw".to_owned()),
        ["memory", "search"] => {
            let task_id = line.option("--task");
            let kind = line.option("--kind").map(|w| memory_kind_of(&w)).transpose()?;
            let topic = line.option("--topic").map(|w| memory_topic_of(&w)).transpose()?;
            let handle = line.option("--id");
            let history = line.switch("--history");
            let limit = limit_of(&mut line)?;
            let query_text = all.get(2..).unwrap_or(&[]).join(" ");
            let query = (!query_text.trim().is_empty()).then_some(query_text);
            Command::Call(BoardCall::MemorySearch { query, task_id, kind, topic, handle, history, limit })
        }
        ["memory", "save"] => {
            no_more(&all, 2, &written)?;
            let kind = memory_kind_of(
                &line
                    .option("--kind")
                    .ok_or("say what kind of memory entry: --kind <decision|finding|verification>")?,
            )?;
            let topic = memory_topic_of(
                &line
                    .option("--topic")
                    .ok_or("say the memory topic: --topic <requirement|choice|change|risk|test|gap>")?,
            )?;
            let (summary, src) = text_option_or_source("--summary", line.option("--summary"), line.option("--file"))?;
            text_source = src;
            let limitation = memory_limitation_of(line.option("--limitation"))?;
            let verdict = memory_verdict_of(line.option("--verdict"))?;
            let task_id = line.option("--task");
            let supersedes = line.option("--supersedes");
            Command::Call(BoardCall::MemorySave {
                kind,
                topic,
                summary,
                basis: None,
                limitation,
                attempt: None,
                verdict,
                task_id,
                supersedes,
            })
        }
        ["memory", "withdraw"] => {
            no_more_of_a_spec(&all, 3, "memory withdraw")?;
            let handle = one(&all, 2, "which memory entry (M-<n>)")?.to_owned();
            Command::Call(BoardCall::MemoryWithdraw { handle })
        }
        ["spec"] => return Err(format!("cf4 spec takes one of: {}", spec_commands(member))),
        ["spec", "list"] => {
            no_more_of_a_spec(&all, 2, &written)?;
            let status = line.option("--status").map(|word| specs_cmd::status_of(&word)).transpose()?;
            Command::Call(BoardCall::NativeSpecList { status })
        }
        ["spec", "get"] => {
            no_more_of_a_spec(&all, 3, &written)?;
            spec_body = specs_cmd::SpecBodyMode::parse(
                line.option("--section"),
                line.switch("--full"),
                cf_engine::text::Channel::Cli,
            )?;
            Command::Call(BoardCall::NativeSpecGet { slug: spec_slug(&all)? })
        }
        ["spec", "create"] => {
            no_more_of_a_spec(&all, 3, &written)?;
            let slug = spec_slug(&all)?;
            let title =
                specs_cmd::title_of(&line.option("--title").ok_or("say the spec's title: --title \"<title>\"")?)?;
            let priority = line.option("--priority").map(|word| specs_cmd::priority_of(&word)).transpose()?;
            let objective = line.option("--objective").unwrap_or_default();
            let (body_md, src) = text_option_or_source("--body", line.option("--body"), line.option("--file"))?;
            text_source = src;
            let criteria = given(line.every("--criterion"), specs_cmd::new_criterion)?.unwrap_or_default();
            let milestones = given(line.every("--milestone"), specs_cmd::milestone_of)?.unwrap_or_default();
            Command::Call(BoardCall::NativeSpecCreate {
                slug,
                title,
                priority: priority.unwrap_or_default(),
                objective,
                body_md: body_md.unwrap_or_default(),
                milestones,
                criteria,
            })
        }
        ["spec", "update"] => {
            no_more_of_a_spec(&all, 3, &written)?;
            let slug = spec_slug(&all)?;
            let title = line.option("--title").map(|title| specs_cmd::title_of(&title)).transpose()?;
            let priority = line.option("--priority").map(|word| specs_cmd::priority_of(&word)).transpose()?;
            let objective = line.option("--objective");
            let (body_md, src) = text_option_or_source("--body", line.option("--body"), line.option("--file"))?;
            // Read from stdin or a file, the body is filled in before the call is sent.
            let body_md = body_md.or_else(|| src.as_ref().map(|_| String::new()));
            text_source = src;
            let criteria = given(line.every("--criterion"), specs_cmd::criterion_of)?
                .map(specs_cmd::distinct_criteria)
                .transpose()?;
            let milestones = given(line.every("--milestone"), specs_cmd::milestone_of)?;
            let recheck_seqs = line.option("--recheck").map(|raw| specs_cmd::seqs_of(&raw)).transpose()?;
            if title.is_none()
                && priority.is_none()
                && objective.is_none()
                && body_md.is_none()
                && criteria.is_none()
                && milestones.is_none()
                && recheck_seqs.is_none()
            {
                return Err("say what to update: --title, --priority, --objective, --body, --file, --criterion, \
                            --milestone, or --recheck"
                    .to_owned());
            }
            Command::Call(BoardCall::NativeSpecUpdate {
                slug,
                title,
                priority,
                objective,
                body_md,
                milestones,
                criteria,
                recheck_seqs: recheck_seqs.unwrap_or_default(),
            })
        }
        ["spec", "status"] => {
            no_more_of_a_spec(&all, 4, &written)?;
            let slug = spec_slug(&all)?;
            let status = specs_cmd::status_of(one(&all, 3, "the status (active, paused, completed or archived)")?)?;
            Command::Call(BoardCall::NativeSpecSetStatus { slug, status })
        }
        ["spec", "accept"] => {
            no_more_of_a_spec(&all, 4, &written)?;
            let undo = line.switch("--undo");
            let unaccept = line.switch("--unaccept");
            let slug = spec_slug(&all)?;
            let seqs = specs_cmd::seqs_of(one(&all, 3, "the criterion's number")?)?;
            let accepted = !(undo || unaccept);
            spec_calls(seqs, |seq| BoardCall::NativeSpecCriterionAccept { slug: slug.clone(), seq, accepted })
        }
        ["spec", "link"] => {
            no_more_of_a_spec(&all, 4, &written)?;
            let slug = spec_slug(&all)?;
            let remove = line.switch("--remove");
            let ids = one(&all, 3, "a task or memory ID (T-<n> or M-<n>)")?;
            let targets = specs_cmd::list_of(ids, specs_cmd::LinkTarget::parse)?;
            spec_calls(targets, |target| target.call(slug.clone(), remove))
        }
        ["spec", "export"] => {
            no_more_of_a_spec(&all, 3, &written)?;
            let slug = all.get(2).map(|slug| specs_cmd::slug_of(slug)).transpose()?;
            match line.option("--out") {
                Some(dir) if dir.trim().is_empty() => return Err("--out needs a folder".to_owned()),
                Some(dir) => Command::SpecExport { slug, dir: PathBuf::from(dir) },
                None => Command::Call(BoardCall::NativeSpecExport { slug }),
            }
        }
        ["spec", _] => return Err(format!("cf4 spec has no such command. It takes one of: {}", spec_commands(member))),
        ["browser"] => return Err(format!("cf4 browser takes one of: {}", browser_commands())),
        ["browser", "open"] => {
            no_more_of_a_spec(&all, 3, &written)?;
            let target =
                line.option("--target").map(|word| browser_cmd::target_of(&word)).transpose()?.unwrap_or_default();
            let viewport = line.option("--viewport").map(|word| browser_cmd::viewport_of(&word)).transpose()?;
            let color_scheme =
                line.option("--color-scheme").map(|word| browser_cmd::color_scheme_of(&word)).transpose()?;
            let url = browser_cmd::url_of(one(&all, 2, "the URL")?)?;
            Command::Call(BoardCall::BrowserRun { target, action: BrowserAction::Open { url, viewport, color_scheme } })
        }
        ["browser", "inspect"] => {
            no_more_of_a_spec(&all, 2, &written)?;
            let target =
                line.option("--target").map(|word| browser_cmd::target_of(&word)).transpose()?.unwrap_or_default();
            Command::Call(BoardCall::BrowserRun { target, action: BrowserAction::Inspect })
        }
        ["browser", "screenshot"] => {
            no_more_of_a_spec(&all, 2, &written)?;
            let target =
                line.option("--target").map(|word| browser_cmd::target_of(&word)).transpose()?.unwrap_or_default();
            let call = BoardCall::BrowserRun {
                target,
                action: BrowserAction::Screenshot { full_page: line.switch("--full-page") },
            };
            match (line.switch("--png"), json) {
                (true, true) => return Err("cf4 browser screenshot takes --png or --json, not both".to_owned()),
                (true, false) => Command::Png(call),
                (false, true) => Command::Call(call),
                (false, false) => {
                    return Err("cf4 browser screenshot needs --png (binary PNG to a file or a pipe) or the reply as \
                                JSON: cf4 --json browser screenshot"
                        .to_owned())
                }
            }
        }
        ["browser", "click" | "hover" | "download"] => {
            no_more_of_a_spec(&all, 3, &written)?;
            let target =
                line.option("--target").map(|word| browser_cmd::target_of(&word)).transpose()?.unwrap_or_default();
            let element_ref = browser_cmd::element_ref_of(one(&all, 2, "the element reference")?)?;
            let action = match verb[1] {
                "click" => BrowserAction::Click { element_ref },
                "hover" => BrowserAction::Hover { element_ref },
                _ => BrowserAction::Download { element_ref },
            };
            Command::Call(BoardCall::BrowserRun { target, action })
        }
        ["browser", "scroll"] => {
            no_more_of_a_spec(&all, 3, &written)?;
            let target =
                line.option("--target").map(|word| browser_cmd::target_of(&word)).transpose()?.unwrap_or_default();
            let amount = line.option("--amount").map(|word| browser_cmd::scroll_amount_of(&word)).transpose()?;
            let element_ref =
                line.option("--element-ref").map(|word| browser_cmd::element_ref_of(&word)).transpose()?;
            let direction = browser_cmd::scroll_direction_of(one(&all, 2, "the scroll direction")?)?;
            Command::Call(BoardCall::BrowserRun {
                target,
                action: BrowserAction::Scroll { direction, amount, element_ref },
            })
        }
        ["browser", "upload"] => {
            let target =
                line.option("--target").map(|word| browser_cmd::target_of(&word)).transpose()?.unwrap_or_default();
            let element_ref = browser_cmd::element_ref_of(one(&all, 2, "the element reference")?)?;
            one(&all, 3, "the file to upload")?;
            let paths = browser_cmd::cli_upload_paths_of(&all[3..], cwd)?;
            Command::Call(BoardCall::BrowserRun { target, action: BrowserAction::Upload { element_ref, paths } })
        }
        ["browser", "fill"] => {
            let target =
                line.option("--target").map(|word| browser_cmd::target_of(&word)).transpose()?.unwrap_or_default();
            let value_opt = line.option("--value");
            let element_ref = browser_cmd::element_ref_of(one(&all, 2, "the element reference")?)?;
            let value = if let Some(val) = value_opt {
                if all.len() > 3 {
                    return Err("pass the fill value positionally or with --value, not both".to_owned());
                }
                if val == "-" {
                    text_source = Some(TextSource::Stdin);
                    String::new()
                } else {
                    val
                }
            } else {
                no_more_of_a_spec(&all, 4, &written)?;
                if words.len() == 4 && after.is_empty() && words[3] == "-" {
                    text_source = Some(TextSource::Stdin);
                    String::new()
                } else if let Some(val) = all.get(3) {
                    val.clone()
                } else {
                    return Err("the value to fill is missing".to_owned());
                }
            };
            Command::Call(BoardCall::BrowserRun { target, action: BrowserAction::Fill { element_ref, value } })
        }
        ["browser", "fill-fields"] => {
            no_more_of_a_spec(&all, 2, &written)?;
            let target =
                line.option("--target").map(|word| browser_cmd::target_of(&word)).transpose()?.unwrap_or_default();
            if target == BrowserTarget::Authenticated {
                return Err(
                    "fill-fields is only supported on isolated browser sessions; use single-field browser fill on \
                     authenticated sessions"
                        .to_owned(),
                );
            }
            let (inline, source) = text_option_or_source("--fields", line.option("--fields"), line.option("--file"))?;
            let fields = if let Some(src) = source {
                text_source = Some(src);
                Vec::new()
            } else if let Some(raw_json) = inline {
                browser_cmd::cli_fill_fields_of(&raw_json)?
            } else {
                return Err("pass --fields '<json>', --fields -, or --file <path>".to_owned());
            };
            Command::Call(BoardCall::BrowserRun { target, action: BrowserAction::FillFields { fields } })
        }
        ["browser", "press"] => {
            no_more_of_a_spec(&all, 3, &written)?;
            let target =
                line.option("--target").map(|word| browser_cmd::target_of(&word)).transpose()?.unwrap_or_default();
            let element_ref =
                line.option("--element-ref").map(|word| browser_cmd::element_ref_of(&word)).transpose()?;
            let key = browser_cmd::key_of(one(&all, 2, "the key")?)?;
            Command::Call(BoardCall::BrowserRun { target, action: BrowserAction::Press { key, element_ref } })
        }
        ["browser", "wait"] => {
            no_more_of_a_spec(&all, 2, &written)?;
            let target =
                line.option("--target").map(|word| browser_cmd::target_of(&word)).transpose()?.unwrap_or_default();
            let text = line.option("--text").map(|word| browser_cmd::wait_text_of(&word)).transpose()?;
            let selector = line.option("--selector").map(|word| browser_cmd::selector_of(&word)).transpose()?;
            let timeout_ms = line.option("--timeout-ms").map(|word| browser_cmd::timeout_ms_of(&word)).transpose()?;
            Command::Call(BoardCall::BrowserRun { target, action: BrowserAction::Wait { text, selector, timeout_ms } })
        }
        ["browser", "select-tab" | "close-tab"] => {
            no_more_of_a_spec(&all, 3, &written)?;
            let target =
                line.option("--target").map(|word| browser_cmd::target_of(&word)).transpose()?.unwrap_or_default();
            let tab_ref = browser_cmd::tab_ref_of(one(&all, 2, "the tab reference")?)?;
            let action = if verb[1] == "select-tab" {
                BrowserAction::SelectTab { tab_ref }
            } else {
                BrowserAction::CloseTab { tab_ref }
            };
            Command::Call(BoardCall::BrowserRun { target, action })
        }
        ["browser", "close-session"] => {
            no_more_of_a_spec(&all, 2, &written)?;
            let target =
                line.option("--target").map(|word| browser_cmd::target_of(&word)).transpose()?.unwrap_or_default();
            Command::Call(BoardCall::BrowserRun { target, action: BrowserAction::CloseSession })
        }
        ["browser", "request-login"] => {
            no_more_of_a_spec(&all, 2, &written)?;
            let url = browser_cmd::login_url_of(&line.option("--url").ok_or("--url <url> is missing")?)?;
            let reason =
                browser_cmd::login_reason_of(&line.option("--reason").ok_or("--reason \"<text>\" is missing")?)?;
            Command::Call(BoardCall::BrowserRun {
                target: BrowserTarget::Authenticated,
                action: BrowserAction::RequestLogin { url, reason },
            })
        }
        ["browser", "diagnose"] => {
            no_more_of_a_spec(&all, 3, &written)?;
            let target = line
                .option("--target")
                .map(|word| browser_cmd::target_of(&word))
                .transpose()?
                .unwrap_or(BrowserTarget::Isolated);
            let url = line.option("--url").map(|word| browser_cmd::url_of(&word)).transpose()?;
            let kind = browser_cmd::cli_diagnostic_kind_of(one(
                &all,
                2,
                "the diagnostic kind (lighthouse or trace-metrics)",
            )?)?;
            Command::Call(BoardCall::BrowserDiagnose { target, kind, url })
        }
        ["browser", _] => {
            return Err(format!("cf4 browser has no such command. It takes one of: {}", browser_commands()))
        }
        ["desktop"] => return Err(format!("cf4 desktop takes an action: {DESKTOP_ACTIONS_ARE_SAID}")),
        ["desktop", "list-apps"] => {
            no_more_of_a_spec(&all, 2, &written)?;
            desktop_run(DesktopOp::ListApps)?
        }
        ["desktop", "list-windows"] => {
            no_more_of_a_spec(&all, 2, &written)?;
            let app = line.option("--app").map(|w| desktop_cmd::app_of(&w)).transpose()?;
            desktop_run(DesktopOp::ListWindows { app })?
        }
        ["desktop", "inspect-window"] => {
            no_more_of_a_spec(&all, 3, &written)?;
            // Neither scope is sent unless given: a plain inspection is one every host takes.
            desktop_run(DesktopOp::InspectWindow {
                window_handle: desktop_cmd::handle_of(one(&all, 2, "the window handle")?, "a window handle")?,
                max_depth: line
                    .option("--max-depth")
                    .map(|w| desktop_cmd::number_of(&w, "--max-depth", desktop_cmd::MAX_DEPTH))
                    .transpose()?,
                max_nodes: line
                    .option("--max-nodes")
                    .map(|w| desktop_cmd::number_of(&w, "--max-nodes", desktop_cmd::MAX_NODES))
                    .transpose()?,
                root_handle: line.option("--root").map(|w| desktop_cmd::handle_of(&w, "a root handle")).transpose()?,
                surface: line.option("--surface").map(|w| desktop_cmd::surface_of(&w)).transpose()?,
            })?
        }
        ["desktop", "find"] => {
            no_more_of_a_spec(&all, 3, &written)?;
            desktop_run(DesktopOp::Find {
                window_handle: desktop_cmd::handle_of(one(&all, 2, "the window handle")?, "a window handle")?,
                root_handle: line.option("--root").map(|w| desktop_cmd::handle_of(&w, "a root handle")).transpose()?,
                surface: line.option("--surface").map(|w| desktop_cmd::surface_of(&w)).transpose()?,
                role: line.option("--role").map(|w| desktop_cmd::role_of(&w)).transpose()?,
                name: line.option("--name").map(|w| desktop_cmd::name_of(&w)).transpose()?,
                exact: line.switch("--exact").then_some(true),
                limit: line
                    .option("--limit")
                    .map(|w| desktop_cmd::number_of(&w, "--limit", desktop_cmd::FIND_LIMIT))
                    .transpose()?,
            })?
        }
        ["desktop", "invoke-control" | "focus-control"] => {
            no_more_of_a_spec(&all, 3, &written)?;
            let element_handle = desktop_cmd::handle_of(one(&all, 2, "the element handle")?, "an element handle")?;
            desktop_run(if verb[1] == "invoke-control" {
                DesktopOp::InvokeControl { element_handle }
            } else {
                DesktopOp::FocusControl { element_handle }
            })?
        }
        ["desktop", "set-text"] => {
            let mode = line.option("--mode").map(|w| desktop_cmd::text_mode_of(&w)).transpose()?.unwrap_or_default();
            let text_opt = line.option("--text");
            let element_handle = desktop_cmd::handle_of(one(&all, 2, "the element handle")?, "an element handle")?;
            let text = if let Some(val) = text_opt {
                if all.len() > 3 {
                    return Err("pass the text positionally or with --text, not both".to_owned());
                }
                if val == "-" {
                    text_source = Some(TextSource::Stdin);
                    String::new()
                } else {
                    desktop_cmd::text_of(&val, mode)?
                }
            } else {
                no_more_of_a_spec(&all, 4, &written)?;
                if words.len() == 4 && after.is_empty() && words[3] == "-" {
                    text_source = Some(TextSource::Stdin);
                    String::new()
                } else if let Some(val) = all.get(3) {
                    desktop_cmd::text_of(val, mode)?
                } else {
                    return Err("the text to set is missing".to_owned());
                }
            };
            desktop_run(DesktopOp::SetText { element_handle, text, mode })?
        }
        ["desktop", "scroll"] => {
            no_more_of_a_spec(&all, 4, &written)?;
            let element_handle = desktop_cmd::handle_of(one(&all, 2, "the element handle")?, "an element handle")?;
            let direction =
                desktop_cmd::direction_of(one(&all, 3, "the scroll direction (up, down, left, or right)")?)?;
            let amount = line
                .option("--amount")
                .map(|w| desktop_cmd::number_of(&w, "--amount", desktop_cmd::SCROLL_AMOUNT))
                .transpose()?;
            desktop_run(DesktopOp::Scroll { element_handle, direction, amount })?
        }
        ["desktop", "focus-window"] => {
            no_more_of_a_spec(&all, 3, &written)?;
            let window_handle = desktop_cmd::handle_of(one(&all, 2, "the window handle")?, "a window handle")?;
            desktop_run(DesktopOp::FocusWindow { window_handle })?
        }
        ["desktop", "press-key"] => {
            no_more_of_a_spec(&all, 4, &written)?;
            let window_handle = desktop_cmd::handle_of(one(&all, 2, "the window handle")?, "a window handle")?;
            let key = desktop_cmd::key_of(one(&all, 3, "the key")?)?;
            desktop_run(DesktopOp::PressKey { window_handle, key })?
        }
        ["desktop", "hotkey"] => {
            no_more_of_a_spec(&all, 4, &written)?;
            let window_handle = desktop_cmd::handle_of(one(&all, 2, "the window handle")?, "a window handle")?;
            let (modifiers, key) = desktop_cmd::chord_of(one(&all, 3, "the hotkey (<modifier>+<key>)")?)?;
            desktop_run(DesktopOp::Hotkey { window_handle, modifiers, key })?
        }
        // An image is never written where it would be read as text: the bytes to a file or a
        // pipe (`--png`), or the reply as JSON (`--json`); refused with neither, before it is sent.
        ["desktop", "screenshot"] => {
            no_more_of_a_spec(&all, 3, &written)?;
            let window_handle = desktop_cmd::handle_of(one(&all, 2, "the window handle")?, "a window handle")?;
            match (line.switch("--png"), json) {
                (true, true) => return Err("cf4 desktop screenshot takes --png or --json, not both".to_owned()),
                (true, false) => Command::Png(BoardCall::DesktopRun { op: DesktopOp::Screenshot { window_handle } }),
                (false, true) => desktop_run(DesktopOp::Screenshot { window_handle })?,
                (false, false) => {
                    return Err("cf4 desktop screenshot needs --png (binary PNG to a file or a pipe) or the reply \
                                as JSON: cf4 --json desktop screenshot <window>"
                        .to_owned())
                }
            }
        }
        ["desktop", "pointer"] => {
            no_more_of_a_spec(&all, 7, &written)?;
            let coordinate = |raw: Option<String>, what: &str| {
                raw.map(|w| desktop_cmd::number_of(&w, what, desktop_cmd::COORDINATE)).transpose()
            };
            desktop_run(DesktopOp::Pointer {
                window_handle: desktop_cmd::handle_of(one(&all, 2, "the window handle")?, "a window handle")?,
                frame_handle: desktop_cmd::handle_of(one(&all, 3, "the frame handle")?, "a frame handle")?,
                gesture: desktop_cmd::gesture_of(one(&all, 4, "the gesture")?)?,
                x: desktop_cmd::number_of(one(&all, 5, "the x coordinate")?, "x", desktop_cmd::COORDINATE)?,
                y: desktop_cmd::number_of(one(&all, 6, "the y coordinate")?, "y", desktop_cmd::COORDINATE)?,
                to_x: coordinate(line.option("--to-x"), "--to-x")?,
                to_y: coordinate(line.option("--to-y"), "--to-y")?,
            })?
        }
        ["desktop", "status"] => {
            no_more_of_a_spec(&all, 2, &written)?;
            Command::Call(BoardCall::DesktopStatus)
        }
        ["desktop", "done"] => {
            no_more_of_a_spec(&all, 2, &written)?;
            Command::Call(BoardCall::DesktopDone)
        }
        ["desktop", _] => return Err(format!("cf4 desktop has no such action: {DESKTOP_ACTIONS_ARE_SAID}")),
        other => return Err(format!("cf4 has no command {:?}", other.join(" "))),
    };
    // Every option a command lists is taken above. One left here is a slip in this file,
    // and it is said rather than dropped.
    if let Some(unread) = line.options.first().map(|(name, _)| *name).or_else(|| line.switches.first().copied()) {
        return Err(format!("cf4 {written} takes no {unread}. To write {unread} as text, put it after --"));
    }
    Ok(Invocation { socket, project, machine, json, spec_body, command, text_source })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cf_proto::{BrowserScrollDirection, NativeSpecStatus};

    /// The folder each command is given in: a whole path on this system.
    const HERE: &str = if cfg!(windows) { r"C:\work\demo" } else { "/work/demo" };

    /// `path` as a command given [`HERE`] makes it whole.
    fn whole(path: &str) -> String {
        Path::new(HERE).join(path).to_string_lossy().into_owned()
    }

    fn parsed(line: &[&str]) -> Result<Invocation, String> {
        let args: Vec<String> = line.iter().map(|word| (*word).to_owned()).collect();
        parse(&args, Path::new(HERE))
    }

    fn call(line: &[&str]) -> BoardCall {
        match parsed(line).unwrap().command {
            Command::Call(call) => call,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn what_comes_after_two_dashes_is_read_or_refused_and_never_dropped() {
        // `project add`: one optional folder before `--`; what comes after `--` are Chief args.
        let added = |line: &[&str]| match parsed(line).unwrap().command {
            Command::ProjectAdd { dir, chief_args, .. } => (dir, chief_args),
            other => panic!("{other:?}"),
        };
        assert_eq!(added(&["project", "add"]), (HERE.to_owned(), Vec::new()));
        assert_eq!(added(&["project", "add", "/src/new"]), (whole("/src/new"), Vec::new()));
        assert_eq!(added(&["project", "add", "-odd"]), (whole("-odd"), Vec::new()));
        assert_eq!(added(&["project", "add", "~/Fresh Repo"]), ("~/Fresh Repo".to_owned(), Vec::new()));
        assert_eq!(
            added(&["project", "add", "/src/new", "--harness", "codex", "--", "--sandbox", "workspace-write"]),
            (whole("/src/new"), vec!["--sandbox".to_owned(), "workspace-write".to_owned()])
        );
        assert_eq!(parsed(&["project", "add", "/a", "/b"]).unwrap_err(), "project add takes one folder");
        assert_eq!(
            parsed(&["project", "add", ""]).unwrap_err().split(';').next().unwrap(),
            "the folder to add is empty"
        );
        assert!(parsed(&["project", "add", "  "]).is_err());
        // A command that takes just so many words is not run with one left over.
        for line in [
            &["project", "list", "--", "x"][..],
            &["board", "--", "x"],
            &["inbox", "x"],
            &["team", "stop", "w1", "--", "now"],
            &["team", "stop", "w1", "w2"],
            &["task", "accept", "T-1", "--", "anyway"],
            &["task", "assign", "T-1", "w1", "w2"],
            &["host", "stop", "--", "x"],
        ] {
            let why = parsed(line).unwrap_err();
            assert!(why.contains("takes nothing more") && why.contains("left unread"), "{line:?}: {why}");
        }
        // What comes after `--` is what the command is about, as before it: a script that
        // puts `--` before a name is understood.
        assert_eq!(call(&["team", "stop", "--", "alpha"]), BoardCall::MemberStop { name: "alpha".to_owned() });
        // After `--` every word is a word, dashes and all, and one that looks like a task's
        // name or like an option too.
        assert_eq!(
            call(&["say", "w1", "--", "-v", "is", "a", "flag", "and", "so", "is", "--json"]),
            BoardCall::Say { to: "w1".to_owned(), body: "-v is a flag and so is --json".to_owned(), task_id: None }
        );
        assert_eq!(
            call(&["task", "finish", "--", "Implemented", "--dry-run", "support"]),
            BoardCall::TaskFinish {
                task_id: None,
                result: "Implemented --dry-run support".to_owned(),
                outcome: None,
                memory: None
            }
        );
        assert_eq!(
            call(&["task", "finish", "--", "T-99", "now", "passes"]),
            BoardCall::TaskFinish { task_id: None, result: "T-99 now passes".to_owned(), outcome: None, memory: None }
        );
        assert_eq!(
            call(&["task", "finish", "T-3", "--", "T-99", "now", "passes"]),
            BoardCall::TaskFinish {
                task_id: Some("T-3".to_owned()),
                result: "T-99 now passes".to_owned(),
                outcome: None,
                memory: None,
            }
        );
        assert_eq!(
            call(&["task", "finish", "--", "--help"]),
            BoardCall::TaskFinish { task_id: None, result: "--help".to_owned(), outcome: None, memory: None }
        );
        // A harness's hook is never an error.
        assert!(matches!(parsed(&["session-role", "/x", "--", "y"]).unwrap().command, Command::SessionRole { .. }));
        let hook = |args: &[&str]| match parsed(args).unwrap().command {
            Command::SessionRole { role, mode, payload } => (role, mode, payload),
            other => panic!("{other:?}"),
        };
        assert_eq!(hook(&["session-role", "/r.md"]), (Some(PathBuf::from("/r.md")), SessionRoleMode::Role, None));
        assert_eq!(hook(&["session-role", "--quiet"]), (None, SessionRoleMode::Quiet, None));
        assert_eq!(hook(&["session-role", "--turn"]), (None, SessionRoleMode::Turn, None));
        assert_eq!(hook(&["session-role", "--mid-turn"]), (None, SessionRoleMode::MidTurn, None));
        assert_eq!(hook(&["session-role", "--guard"]), (None, SessionRoleMode::Guard, None));
        assert_eq!(hook(&["session-role", "--stop"]), (None, SessionRoleMode::Stop, None));
        assert_eq!(hook(&["session-role", "--permission-timeout"]), (None, SessionRoleMode::PermissionTimeout, None));
        assert_eq!(hook(&["session-role", "--notify", "{}"]), (None, SessionRoleMode::Notify, Some("{}".to_owned())));
    }

    /// `m-4335`: a project is archived and restored by name of the project alone.
    #[test]
    fn a_project_is_archived_and_restored_with_nothing_more() {
        assert_eq!(call(&["project", "archive"]), BoardCall::ProjectArchive);
        assert_eq!(call(&["project", "restore"]), BoardCall::ProjectRestore);
        let named = parsed(&["project", "archive", "--project", "alpha"]).unwrap();
        assert_eq!(
            (named.project.as_deref(), named.command),
            (Some("alpha"), Command::Call(BoardCall::ProjectArchive))
        );
        for line in [&["project", "archive", "now"][..], &["project", "restore", "--", "x"]] {
            assert!(parsed(line).unwrap_err().contains("takes nothing more"), "{line:?}");
        }
    }

    #[test]
    fn a_thread_is_asked_for_by_name_and_forked_only_when_said() {
        let thread = |name: &str, description: Option<&str>, fork| BoardCall::ProjectThreadStart {
            name: name.to_owned(),
            description: description.map(str::to_owned),
            fork,
        };
        assert_eq!(call(&["project", "thread", "Billing"]), thread("Billing", None, false));
        assert_eq!(call(&["project", "thread", "Billing", "page", "--fork"]), thread("Billing page", None, true));
        let named = ["project", "thread", "Billing", "--project", "site", "--description", "Invoices first"];
        let named = parsed(&named).unwrap();
        assert_eq!(
            (named.project.as_deref(), named.command),
            (Some("site"), Command::Call(thread("Billing", Some("Invoices first"), false)))
        );
        assert_eq!(parsed(&["project", "thread", "--fork"]).unwrap_err(), "the thread's name is missing");
        assert!(parsed(&["project", "thread", "Billing", "--workspace"]).is_err());
        // A plain rename is the thread's own, and goes to an older host as it always did.
        assert_eq!(
            serde_json::to_value(call(&["project", "rename", "Site"])).unwrap(),
            serde_json::json!({"call": "projectRename", "name": "Site"})
        );
    }

    #[test]
    fn an_option_is_read_as_it_is_written_or_the_command_is_not_run() {
        // `--option=value` is the option, as `--option value` is: left as a word, the
        // command ran on the project the person was in.
        let stop = parsed(&["team", "stop", "beta", "--project=docs"]).unwrap();
        assert_eq!(stop.project.as_deref(), Some("docs"));
        assert_eq!(stop.command, Command::Call(BoardCall::MemberStop { name: "beta".to_owned() }));
        for line in [
            &["--project=docs", "project", "describe", "release notes"][..],
            &["project", "describe", "--project", "docs", "release notes"],
        ] {
            let describe = parsed(line).unwrap();
            assert_eq!(describe.project.as_deref(), Some("docs"), "{line:?}");
            assert_eq!(
                describe.command,
                Command::Call(BoardCall::ProjectDescribe { description: "release notes".to_owned() }),
                "{line:?}"
            );
        }
        assert_eq!(parsed(&["--socket=/tmp/a b.sock", "board"]).unwrap().socket, Some(PathBuf::from("/tmp/a b.sock")));
        assert!(parsed(&["--json", "say", "w1", "hello", "there"]).unwrap().json);
        assert_eq!(parsed(&["board", "--watch"]).unwrap().command, Command::Board { watch: true, tasks: None });

        // An option's value is the word after it, whatever that word looks like: a brief
        // about a flag is a brief, and what follows it is read as before.
        let new = parsed(&["task", "new", "Document output", "--brief", "--json", "--to", "alpha"]).unwrap();
        assert!(!new.json);
        assert_eq!(
            new.command,
            Command::Call(BoardCall::TaskNew {
                title: "Document output".to_owned(),
                brief: "--json".to_owned(),
                assignee: Some("alpha".to_owned()),
                tier: None,
                role: None,
                needs: None,
                after: None,
                checks: None,
                specs: None,
                blind: false,
            })
        );
        assert_eq!(
            call(&["task", "new", "A", "--brief=--to", "--to=w1"]),
            BoardCall::TaskNew {
                title: "A".to_owned(),
                brief: "--to".to_owned(),
                assignee: Some("w1".to_owned()),
                tier: None,
                role: None,
                needs: None,
                after: None,
                checks: None,
                specs: None,
                blind: false,
            }
        );
        assert_eq!(
            call(&["task", "new", "A", "--brief", "--"]),
            BoardCall::TaskNew {
                title: "A".to_owned(),
                brief: "--".to_owned(),
                assignee: None,
                tier: None,
                role: None,
                needs: None,
                after: None,
                checks: None,
                specs: None,
                blind: false,
            }
        );
        assert_eq!(
            call(&["task", "new", "--to", "w1", "Fix", "it", "--brief", "As said."]),
            BoardCall::TaskNew {
                title: "Fix it".to_owned(),
                brief: "As said.".to_owned(),
                assignee: Some("w1".to_owned()),
                tier: None,
                role: None,
                needs: None,
                after: None,
                checks: None,
                specs: None,
                blind: false,
            }
        );

        // A word with two dashes that is no option of the command is not run as text: a
        // mistyped `--projet` wrote "--projet=docs" into another project's description.
        // It is said, with how to write it if it is text.
        for line in [
            &["project", "describe", "Release notes", "--projet=docs"][..],
            &["task", "finish", "Implemented", "--dry-run", "support"],
            &["ask", "Should", "we", "keep", "--model", "selection"],
            &["say", "w1", "go", "--to", "the", "store"],
            &["team", "stop", "w1", "--watch"],
            &["inbox", "--anyway"],
            &["board", "--model", "x"],
        ] {
            let why = parsed(line).unwrap_err();
            assert!(why.contains("is not an option of cf4") && why.contains("after --"), "{line:?}: {why}");
        }
        // One of the options every command takes, after the text has begun: an agent that
        // reports on `--json` writes it there. Taken for the option, the report went out
        // without the flag it was about. It is asked, at the end of the text as inside it.
        for line in [
            &["task", "finish", "Implemented", "--json", "support"][..],
            &["task", "finish", "Added", "support", "for", "--json"],
            &["say", "you", "Use", "--json", "for", "machine-readable", "output"],
            &["say", "w1", "use", "--project", "docs", "next", "time"],
            &["project", "describe", "Release notes", "--project=docs"],
            &["say", "w1", "see", "--help"],
        ] {
            let why = parsed(line).unwrap_err();
            assert!(why.contains("stands after the text began"), "{line:?}: {why}");
        }
        // One of the command's own with text on both sides of it.
        let why = parsed(&["task", "new", "Fix", "--to", "w1", "it"]).unwrap_err();
        assert!(why.contains("stands inside the text"), "{why}");
        // In quotes, the text holds what it holds.
        assert_eq!(
            call(&["say", "w1", "the --json flag is broken"]),
            BoardCall::Say { to: "w1".to_owned(), body: "the --json flag is broken".to_owned(), task_id: None }
        );

        // One given twice, a switch with a value, an option with none.
        for (line, says) in [
            (&["board", "--project", "a", "--project=b"][..], "--project is given twice"),
            (&["board", "--json", "--json"], "--json is given twice"),
            (&["board", "--json=1"], "--json takes no value"),
            (&["task", "new", "A", "--brief"], "--brief needs a value"),
        ] {
            let why = parsed(line).unwrap_err();
            assert!(why.contains(says), "{line:?}: {why}");
        }
    }

    #[test]
    fn the_help_says_where_a_task_takers_notes_go() {
        let say = USAGE
            .lines()
            .skip_while(|line| !line.contains("cf4 say"))
            .take_while(|line| !line.trim().is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let say = say.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(say.contains("whoever gave you your task"), "{say}");
        assert!(say.contains("leave a note in the user's Inbox"), "{say}");
    }

    #[test]
    fn asking_for_help_is_never_run_as_the_command() {
        // `cf4 task finish --help` marked the task done, with "--help" for its result.
        for line in [
            &["task", "finish", "--help"][..],
            &["task", "finish", "-h"],
            &["project", "describe", "--help"],
            &["say", "-h"],
            &["say", "--help"],
            &["--help"],
            &["-h"],
            &["help"],
            &["task", "new", "--help", "--to", "w1"],
            &["team", "stop", "--help"],
            &["board", "-h"],
        ] {
            assert_eq!(parsed(line).unwrap().command, Command::Help, "{line:?}");
        }
        // A text in quotes that begins like the switch is not the switch: taken for it, the
        // report printed help, and its task stayed open with nothing said.
        for line in [
            &["task", "finish", "--help=warnings now lists the new diagnostic"][..],
            &["say", "w1", "--help=is broken"],
            &["task", "finish", "--json=true is now supported"],
        ] {
            let why = parsed(line).unwrap_err();
            assert!(why.contains("takes no value") && why.contains("after --"), "{line:?}: {why}");
        }
        assert_eq!(
            call(&["task", "finish", "--", "--help=warnings now lists the new diagnostic"]),
            BoardCall::TaskFinish {
                task_id: None,
                result: "--help=warnings now lists the new diagnostic".to_owned(),
                outcome: None,
                memory: None,
            }
        );
        // A word of the text that is `-h` is a word.
        assert_eq!(
            call(&["say", "w1", "-h", "prints", "help"]),
            BoardCall::Say { to: "w1".to_owned(), body: "-h prints help".to_owned(), task_id: None }
        );
    }

    #[test]
    fn an_agents_commands_read_as_their_calls() {
        assert_eq!(call(&["inbox"]), BoardCall::Inbox);
        assert_eq!(call(&["messages"]), BoardCall::ForYou);
        assert_eq!(
            call(&["messages", "--all"]),
            BoardCall::LogPage {
                task_id: None,
                before_id: None,
                limit: None,
                find: None,
                compact: false,
                message_id: None,
            }
        );
        assert_eq!(
            call(&["messages", "--all", "--task", "T-3", "--before", "m-9", "--limit", "25"]),
            BoardCall::LogPage {
                task_id: Some("T-3".to_owned()),
                before_id: Some("m-9".to_owned()),
                limit: Some(25),
                find: None,
                compact: false,
                message_id: None,
            }
        );
        assert_eq!(
            call(&["messages", "--all", "--limit", "5"]),
            BoardCall::LogPage {
                task_id: None,
                before_id: None,
                limit: Some(5),
                find: None,
                compact: false,
                message_id: None,
            }
        );
        assert_eq!(
            call(&["messages", "--all", "--find", "Hello World"]),
            BoardCall::LogPage {
                task_id: None,
                before_id: None,
                limit: None,
                find: Some("Hello World".to_owned()),
                compact: false,
                message_id: None,
            }
        );
        assert_eq!(
            call(&["messages", "--all", "--task", "T-3", "--find", "needle", "--limit", "5"]),
            BoardCall::LogPage {
                task_id: Some("T-3".to_owned()),
                before_id: None,
                limit: Some(5),
                find: Some("needle".to_owned()),
                compact: false,
                message_id: None,
            }
        );
        assert_eq!(parsed(&["messages", "--all", "--full"]).unwrap().command, Command::MessagesFull);
        // --limit must be a positive integer.
        for bad in [&["messages", "--all", "--limit", "0"][..], &["messages", "--all", "--limit", "abc"]] {
            let why = parsed(bad).unwrap_err();
            assert!(why.contains("--limit takes a positive integer"), "{bad:?}: {why}");
        }
        // Flags without --all are refused.
        for line in [
            &["messages", "--task", "T-1"][..],
            &["messages", "--before", "m-1"],
            &["messages", "--limit", "5"],
            &["messages", "--find", "needle"],
            &["messages", "--full"],
        ] {
            let why = parsed(line).unwrap_err();
            assert!(why.contains("require --all"), "{line:?}: {why}");
        }
        // --full cannot be combined with filters.
        for line in [
            &["messages", "--all", "--full", "--task", "T-1"][..],
            &["messages", "--all", "--full", "--before", "m-1"],
            &["messages", "--all", "--full", "--limit", "5"],
            &["messages", "--all", "--full", "--find", "needle"],
        ] {
            let why = parsed(line).unwrap_err();
            assert!(why.contains("--full cannot be combined"), "{line:?}: {why}");
        }
        assert!(parsed(&["messages", "--some"]).is_err());
        assert!(parsed(&["feature", "open", "Say", "hi"]).is_err());
        assert_eq!(
            call(&["task", "finish", "hello.txt", "says", "hi"]),
            BoardCall::TaskFinish {
                task_id: None,
                result: "hello.txt says hi".to_owned(),
                outcome: None,
                memory: None
            }
        );
        assert_eq!(
            call(&["task", "finish", "T-3", "done as asked"]),
            BoardCall::TaskFinish {
                task_id: Some("T-3".to_owned()),
                result: "done as asked".to_owned(),
                outcome: None,
                memory: None,
            }
        );
        // A result that is only a task's name is a result.
        assert_eq!(
            call(&["task", "finish", "T-3"]),
            BoardCall::TaskFinish { task_id: None, result: "T-3".to_owned(), outcome: None, memory: None }
        );
        assert_eq!(
            call(&["ask", "Which greeting?"]),
            BoardCall::Ask { question: "Which greeting?".to_owned(), task_id: None }
        );
        assert_eq!(
            call(&["ask", "T-1", "Is", "a", "line", "end", "a", "defect?"]),
            BoardCall::Ask { question: "Is a line end a defect?".to_owned(), task_id: Some("T-1".to_owned()) }
        );
        // A question that is only a task's name is the question, and one after -- is all text.
        assert_eq!(call(&["ask", "T-1"]), BoardCall::Ask { question: "T-1".to_owned(), task_id: None });
        assert_eq!(
            call(&["ask", "--", "T-1", "or", "T-2?"]),
            BoardCall::Ask { question: "T-1 or T-2?".to_owned(), task_id: None }
        );
        assert_eq!(
            call(&["answer", "m-4", "Use", "hi."]),
            BoardCall::Answer { message_id: "m-4".to_owned(), body: "Use hi.".to_owned() }
        );
        assert!(parsed(&["ask"]).is_err());
        assert!(parsed(&["task", "finish"]).is_err());
    }

    #[test]
    fn setting_up_reads_folders_roles_and_the_persons_own_arguments() {
        let project_add = |line: &[&str]| parsed(line).unwrap().command;
        assert_eq!(
            project_add(&["project", "add"]),
            Command::ProjectAdd {
                dir: HERE.to_owned(),
                name: None,
                new_project: false,
                harness: None,
                model: None,
                effort: None,
                chief_name: None,
                chief_args: Vec::new(),
            }
        );
        assert_eq!(
            project_add(&["project", "add", "sub"]),
            Command::ProjectAdd {
                dir: whole("sub"),
                name: None,
                new_project: false,
                harness: None,
                model: None,
                effort: None,
                chief_name: None,
                chief_args: Vec::new(),
            }
        );
        assert_eq!(
            project_add(&[
                "project",
                "add",
                "./shared",
                "--new",
                "--name",
                "App 2",
                "--harness",
                "agy",
                "--chief-name",
                "boss",
                "--model",
                "gemini-4-neon-xhigh",
                "--effort",
                "high",
                "--",
                "--flag",
                "v",
            ]),
            Command::ProjectAdd {
                dir: whole("./shared"),
                name: Some("App 2".to_owned()),
                new_project: true,
                harness: Some("agy".to_owned()),
                model: Some("gemini-4-neon-xhigh".to_owned()),
                effort: Some("high".to_owned()),
                chief_name: Some("boss".to_owned()),
                chief_args: vec!["--flag".to_owned(), "v".to_owned()],
            }
        );
        assert_eq!(
            parsed(&["project", "add", "--new"]).unwrap_err(),
            "a new project requires a Chief: pass --harness <harness>"
        );
        assert!(parsed(&["project", "add", "--harness", "pi", "--no-start"]).is_err());
        assert!(parsed(&["project", "add", "--harness", "pi", "--own-hands"]).is_err());
        assert!(parsed(&["team", "add", "chief", "--role", "chief", "--harness", "pi", "--own-hands"]).is_err());
        assert_eq!(
            call(&[
                "team",
                "add",
                "w1",
                "--harness",
                "pi",
                "--model",
                "openai/small",
                "--",
                "--no-session",
                "--thinking",
                "off"
            ]),
            BoardCall::MemberAdd {
                session_id: None,
                name: "w1".to_owned(),
                role: MemberRole::Worker,
                tier: None,
                harness: "pi".to_owned(),
                model: Some("openai/small".to_owned()),
                effort: None,
                read: None,
                args: vec!["--no-session".to_owned(), "--thinking".to_owned(), "off".to_owned()],
                is_consensus_coordinator: false,
                in_consensus: false,
            }
        );
        assert!(matches!(
            call(&["team", "add", "chief", "--role", "chief", "--harness", "pi"]),
            BoardCall::MemberAdd { role: MemberRole::Chief, .. }
        ));
        for (switch, coordinator, taking_part) in [("--coordinator", true, false), ("--in-consensus", false, true)] {
            let BoardCall::MemberAdd { role, is_consensus_coordinator, in_consensus, .. } =
                call(&["team", "add", "c1", "--harness", "pi", switch])
            else {
                panic!("{switch}")
            };
            assert_eq!((role, is_consensus_coordinator, in_consensus), (MemberRole::Counsel, coordinator, taking_part));
        }
        for (word, in_consensus) in [("on", true), ("off", false)] {
            let set = BoardCall::MemberConsensusSet { name: "c1".to_owned(), in_consensus };
            assert_eq!(call(&["team", "consensus", "c1", word]), set);
        }
        assert!(parsed(&["team", "consensus", "c1"]).is_err());
        assert!(parsed(&["team", "consensus", "c1", "maybe"]).is_err());
        assert!(parsed(&["team", "add", "w1"]).is_err());
        assert!(parsed(&["team", "add", "w1", "--harness", "pi", "--role", "boss"]).is_err());
    }

    #[test]
    fn a_routine_draft_says_what_it_lacks() {
        let whole =
            "routine draft --name N --prompt What? --members @c1,c2 --days mon,fri --times 09:00 --timezone UTC";
        let whole: Vec<&str> = whole.split(' ').collect();
        let BoardCall::RoutineDraft { routine } = call(&whole) else { panic!("not a draft") };
        assert_eq!((routine.members, routine.timeout_minutes), (vec!["@c1".to_owned(), "c2".to_owned()], 45));
        assert!(!routine.enabled && !routine.coordinated);
        for at in (2..whole.len()).step_by(2) {
            let mut without = whole.clone();
            without.drain(at..at + 2);
            let why = parsed(&without).unwrap_err();
            assert!(why.contains(whole[at].trim_start_matches("--")), "{why}");
        }
        // Each option with its value: --days, --times and --timezone are the last three.
        let (rest, schedule) = whole.split_at(8);
        let BoardCall::RoutineDraft { routine } = call(rest) else { panic!("not a draft") };
        assert_eq!(routine.schedule, cf_proto::RoutineSchedule::on_demand());
        for alone in schedule.chunks(2) {
            let why = parsed(&[rest, alone].concat()).unwrap_err();
            assert!(why.contains("days, times and timezone, all three"), "{why}");
        }
        // Explicitly empty schedule flags are refused, never silently turned into on-demand.
        assert!(parsed(&[rest, &["--days", "", "--times", "", "--timezone", ""]].concat()).is_err());
        assert!(parsed(&[rest, &["--days", "mon", "--times", "", "--timezone", "UTC"]].concat()).is_err());
        assert!(parsed(&[rest, &["--days", "mon", "--times", "09:00", "--timezone", "  "]].concat()).is_err());
        let with = |more: &[&'static str]| parsed(&[whole.as_slice(), more].concat()).map(drop);
        assert_eq!(with(&["--timeout", "240", "--coordinated"]), Ok(()));
        for wrong in [&["--timeout", "4"][..], &["--timeout", "soon"], &["--file", "p.md"], &["--enabled"], &["now"]] {
            assert!(with(wrong).is_err(), "{wrong:?}");
        }
        let monday = whole.iter().map(|word| if *word == "mon,fri" { "monday" } else { word }).collect::<Vec<_>>();
        assert!(parsed(&monday).unwrap_err().contains("one of mon, tue"));
        assert_eq!(call(&["routine", "list"]), BoardCall::RoutineList);
        for wrong in [&["routine"][..], &["routine", "save"], &["routine", "list", "all"]] {
            assert!(parsed(wrong).is_err(), "{wrong:?}");
        }
    }

    #[test]
    fn a_model_and_its_effort_are_named_by_their_own_options_and_a_harness_lists_its_models() {
        assert!(matches!(
            call(&["team", "add", "w1", "--harness", "codex", "--model", "gpt-5.6-luna", "--effort", "low"]),
            BoardCall::MemberAdd { model: Some(m), effort: Some(e), read: None, .. } if m == "gpt-5.6-luna" && e == "low"
        ));
        assert!(matches!(
            call(&["team", "change", "w1", "--harness", "pi", "--model", "openai/gpt-5.6-luna", "--effort", "high"]),
            BoardCall::MemberChange { effort: Some(e), read: None, .. } if e == "high"
        ));
        assert_eq!(
            call(&["team", "switch", "c1", "--harness", "codex", "--model", "gpt-6.2-sol", "--now"]),
            BoardCall::MemberSwitch {
                name: "c1".to_owned(),
                harness: "codex".to_owned(),
                model: Some("gpt-6.2-sol".to_owned()),
                effort: None,
                read: None,
                now: true,
                skip_history: false,
            }
        );
        assert!(matches!(
            call(&["team", "switch", "chief", "--harness", "pi"]),
            BoardCall::MemberSwitch { now: false, model: None, skip_history: false, .. }
        ));
        assert!(parsed(&["team", "switch", "chief"]).is_err());
        assert_eq!(
            call(&["history"]),
            BoardCall::History {
                message_id: None,
                of: None,
                page: None,
                find: None,
                tools: false,
                before: None,
                limit: None,
                participant: None,
                dialogue: false,
            }
        );
        assert_eq!(
            call(&["history", "--tools"]),
            BoardCall::History {
                message_id: None,
                of: None,
                page: None,
                find: None,
                tools: true,
                before: None,
                limit: None,
                participant: None,
                dialogue: false,
            }
        );
        assert_eq!(
            call(&["history", "--page", "2", "--find", "hi there", "--of", "c1"]),
            BoardCall::History {
                message_id: None,
                of: Some("c1".to_owned()),
                page: Some(2),
                find: Some("hi there".to_owned()),
                tools: false,
                before: None,
                limit: None,
                participant: None,
                dialogue: false,
            }
        );
        assert!(parsed(&["history", "--page", "0"]).is_err());
        assert_eq!(call(&["models", "pi"]), BoardCall::Models { harness: "pi".to_owned(), refresh: false });
        assert_eq!(call(&["models", "pi", "--refresh"]), BoardCall::Models { harness: "pi".to_owned(), refresh: true });
        assert!(parsed(&["models"]).is_err());
        assert!(parsed(&["models", "pi", "codex"]).is_err());
    }

    #[test]
    fn a_fresh_switch_skips_the_handover_and_new_session_is_gone() {
        assert_eq!(
            call(&["team", "switch", "c1", "--harness", "codex", "--fresh"]),
            BoardCall::MemberSwitch {
                name: "c1".to_owned(),
                harness: "codex".to_owned(),
                model: None,
                effort: None,
                read: None,
                now: false,
                skip_history: true,
            }
        );
        assert!(matches!(
            call(&["team", "switch", "c1", "--harness", "codex", "--fresh", "--now"]),
            BoardCall::MemberSwitch { now: true, skip_history: true, .. }
        ));
        assert!(parsed(&["team", "switch", "c1", "--harness", "codex", "--fresh", "--fresh"]).is_err());
        assert!(parsed(&["team", "switch", "c1", "--harness", "codex", "--fresh=yes"]).is_err());
        // A new session is a Switch onto what it runs on now: `team new-session` is no command.
        assert!(parsed(&["team", "new-session", "c1"]).is_err());
        assert!(parsed(&["team", "use-backup", "c1", "--fresh"]).is_err());
    }

    #[test]
    fn team_switch_now_promotes_pending_switch_and_validates_flags_and_help() {
        // Promoting an already-pending switch without re-specifying `--harness`.
        assert_eq!(
            call(&["team", "switch", "chief", "--now"]),
            BoardCall::MemberSwitchNow { name: "chief".to_owned() }
        );
        assert_eq!(
            call(&["team", "switch", "--now", "counsel"]),
            BoardCall::MemberSwitchNow { name: "counsel".to_owned() }
        );
        // Missing member name names Chief and Counsel.
        for missing in [&["team", "switch", "--now"][..], &["team", "switch", "--harness", "codex"]] {
            let err = parsed(missing).unwrap_err();
            assert!(err.contains("Chief") && err.contains("Counsel"), "{missing:?}: {err}");
        }
        // Omitting `--harness` without `--now` is refused cleanly.
        for missing_harness in [
            &["team", "switch", "chief"][..],
            &["team", "switch", "chief", "--model", "m-2"],
            &["team", "switch", "chief", "--effort", "high"],
            &["team", "switch", "chief", "--fresh"],
        ] {
            let err = parsed(missing_harness).unwrap_err();
            assert!(err.contains("--harness <harness>") && err.contains("--now"), "{missing_harness:?}: {err}");
        }
        // Combining `--now` without `--harness` with `--model`/`--effort`/`--fresh` is refused cleanly.
        for bad_now in [
            &["team", "switch", "chief", "--now", "--model", "m-2"][..],
            &["team", "switch", "chief", "--now", "--effort", "high"],
            &["team", "switch", "chief", "--now", "--fresh"],
        ] {
            let err = parsed(bad_now).unwrap_err();
            assert!(err.contains("--harness <harness>") && err.contains("pending switch"), "{bad_now:?}: {err}");
        }
        assert!(parsed(&["team", "switch", "chief", "--now", "extra"]).is_err());
        // Help text names Chief and Counsel, documents `--now`, and drops misleading copy.
        assert!(USAGE.contains("cf4 team switch <name> --now"), "help documents --now promotion");
        assert!(USAGE.contains("the Chief or Counsel"), "help names Counsel");
        assert!(
            USAGE.contains("--fresh starts a new")
                && USAGE.contains("no handover")
                && USAGE.contains("earlier history stays in cf4 history"),
            "help has accurate SW-04 --fresh copy"
        );
        for banned in ["0 tokens", "waiting for your message", "idle until it is told something"] {
            assert!(!USAGE.contains(banned), "USAGE must not contain {banned:?}");
        }
    }

    #[test]
    fn a_task_is_written_with_its_brief_and_who_it_is_for() {
        assert_eq!(
            call(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]),
            BoardCall::TaskNew {
                title: "Say hi".to_owned(),
                brief: "Write hi.".to_owned(),
                assignee: Some("w1".to_owned()),
                tier: None,
                role: None,
                needs: None,
                after: None,
                checks: None,
                specs: None,
                blind: false,
            }
        );
        assert_eq!(
            call(&["task", "rework", "T-1", "also", "say", "bye"]),
            BoardCall::TaskRework { task_id: "T-1".to_owned(), note: "also say bye".to_owned() }
        );
        // Given on by role and tier, its own route's when neither is named, or to a member named.
        let assign = |member: Option<&str>, role, tier| BoardCall::TaskAssign {
            task_id: "T-1".to_owned(),
            member: member.map(str::to_owned),
            role,
            tier,
        };
        assert_eq!(call(&["task", "assign", "T-1"]), assign(None, None, None));
        assert_eq!(call(&["task", "assign", "T-1", "w2"]), assign(Some("w2"), None, None));
        assert_eq!(
            call(&["task", "assign", "T-1", "--role", "reviewer", "--tier", "complex"]),
            assign(None, Some(MemberRole::Reviewer), Some(Tier::Complex))
        );
        assert_eq!(call(&["task", "assign", "T-1", "--tier", "light"]), assign(None, None, Some(Tier::Light)));
        assert!(parsed(&["task", "assign", "--role", "lead", "T-1"]).is_err());
        for both in [
            &["task", "assign", "T-1", "w2", "--role", "worker"][..],
            &["task", "assign", "T-1", "w2", "--tier", "light"],
        ] {
            assert!(parsed(both).unwrap_err().contains("not both"), "{both:?}");
        }
        assert!(parsed(&["task", "assign"]).is_err());
        assert!(parsed(&["task", "assign", "T-1", "--tier", "hard"]).is_err());
        assert!(parsed(&["task", "assign", "T-1", "--role", "boss"]).is_err());
        assert!(parsed(&["task", "check", "T-1", "verified"]).is_err());
        assert_eq!(
            call(&["team", "tier", "w1", "complex"]),
            BoardCall::MemberTier { name: "w1".to_owned(), tier: Tier::Complex }
        );
        // Independent members (m-6321): no backup is added, nor work moved to one.
        for gone in [
            &["team", "backup", "w1", "--harness", "codex", "--model", "gpt-6", "--", "-x"][..],
            &["team", "backup", "w1"],
            &["team", "use-backup", "w1"],
            &["team", "use-backup", "c1", "--now"],
        ] {
            assert!(parsed(gone).is_err(), "{gone:?}");
        }
        assert_eq!(call(&["team", "remove", "w1"]), BoardCall::MemberRemove { name: "w1".to_owned() });
        assert!(parsed(&["team", "remove", "w1", "--handover", "chief"]).is_err());
        assert!(parsed(&["team", "tier", "w1", "hard"]).is_err());
        assert_eq!(
            call(&["task", "new", "Look", "--tier", "light", "--role", "reviewer"]),
            BoardCall::TaskNew {
                title: "Look".to_owned(),
                brief: String::new(),
                assignee: None,
                tier: Some(Tier::Light),
                role: Some(MemberRole::Reviewer),
                needs: None,
                after: None,
                checks: None,
                specs: None,
                blind: false,
            }
        );
        assert!(parsed(&["task", "new", "Look", "--tier", "hard"]).is_err());
        assert!(parsed(&["task", "new", "Fix", "--for", "T-3", "--to", "w1"]).is_err());
        // `T-606`: the person approves the revision reviewed; a Counsel revises its own draft.
        assert_eq!(
            call(&["message", "approve", "m-3", "--reviewed", "2"]),
            BoardCall::MessageApprove { message_id: "m-3".to_owned(), body: None, reviewed: Some(2) }
        );
        assert_eq!(
            call(&["message", "approve", "m-3", "--reviewed", "1", "Edited", "text"]),
            BoardCall::MessageApprove {
                message_id: "m-3".to_owned(),
                body: Some("Edited text".to_owned()),
                reviewed: Some(1)
            }
        );
        assert_eq!(
            call(&["message", "approve", "m-3"]),
            BoardCall::MessageApprove { message_id: "m-3".to_owned(), body: None, reviewed: None }
        );
        for wrong in ["two", "-1", ""] {
            let said = parsed(&["message", "approve", "m-3", "--reviewed", wrong]).unwrap_err();
            assert!(said.contains("--reviewed takes the revision"), "{said}");
        }
        // A blank edit given is refused before anything is sent, never taken for no edit; an
        // edit left out, or after a bare `--`, approves the draft as it reads.
        for blank in [
            &["message", "approve", "m-3", ""][..],
            &["message", "approve", "m-3", "  "],
            &["message", "approve", "m-3", "", " "],
            &["message", "approve", "m-3", "--reviewed", "1", ""],
            &["message", "approve", "m-3", "--reviewed", "1", "--", " \n "],
            &["message", "approve", "m-3", "--", ""],
        ] {
            let said = parsed(blank).unwrap_err();
            assert!(said.contains("the approved text is blank"), "{blank:?}: {said}");
        }
        assert_eq!(
            call(&["message", "approve", "m-3", "--reviewed", "0", "--"]),
            BoardCall::MessageApprove { message_id: "m-3".to_owned(), body: None, reviewed: Some(0) }
        );
        assert_eq!(
            call(&["message", "approve", "m-3", "--", " Edited "]),
            BoardCall::MessageApprove {
                message_id: "m-3".to_owned(),
                body: Some(" Edited ".to_owned()),
                reviewed: None
            }
        );
        assert_eq!(
            call(&["message", "revise", "m-4", "Check", "auth.rs."]),
            BoardCall::MessageRevise { message_id: "m-4".to_owned(), body: "Check auth.rs.".to_owned() }
        );
        assert!(parsed(&["message", "revise", "m-4"]).is_err(), "a draft revised has text");
        assert!(parsed(&["message", "revise", "m-4", "--reviewed", "1", "x"]).is_err());
        // Human approval is gone (the owner, 2026-12-02): no command of it is known.
        for gone in [&["project", "approvals", "on"][..], &["approvals"], &["approve", "m-3"], &["decline", "m-3"]] {
            assert!(parsed(gone).is_err(), "{gone:?}");
        }
        assert!(parsed(&["team", "hands", "chief", "on"]).is_err(), "own hands is gone");
    }

    /// `QM-05`..`QM-07`, `QM-10`: the person's Try again, Schedule retry (at a UTC time or the
    /// provider's reset), cancel and Retry all read as their calls, each single-member one with the
    /// whole key its block showed, copied as written. A key not whole, not a number, or a time not
    /// written in UTC is refused before anything is sent.
    #[test]
    fn the_persons_retry_commands_carry_the_whole_key_their_block_showed() {
        let key = RetryKey { incident: 7, version: 3 };
        let name = || "w1".to_owned();
        assert_eq!(
            call(&["team", "retry", "w1", "--incident", "7", "--version", "3"]),
            BoardCall::MemberRetry { name: name(), key }
        );
        assert_eq!(
            call(&["team", "retry", "--version=3", "--incident=7", "w1"]),
            BoardCall::MemberRetry { name: name(), key }
        );
        assert_eq!(
            call(&["team", "retry-schedule", "w1", "--incident", "7", "--version", "3"]),
            BoardCall::MemberRetrySchedule { name: name(), key, at_ms: None }
        );
        // Tuesday 2026-12-15 14:30 UTC, seconds optional.
        for at in ["2026-12-15T14:30Z", "2026-12-15T14:30:00Z"] {
            assert_eq!(
                call(&["team", "retry-schedule", "w1", "--incident", "7", "--version", "3", "--at", at]),
                BoardCall::MemberRetrySchedule { name: name(), key, at_ms: Some(1_797_345_000_000) },
                "{at}"
            );
        }
        assert_eq!(utc_ms_of("1970-01-01T00:00Z"), Ok(0));
        assert_eq!(
            utc_ms_of("2028-02-29T23:59:59Z").map(cf_engine::history::utc_seconds).as_deref(),
            Ok("2028-02-29 23:59:59 UTC")
        );
        assert_eq!(
            call(&["team", "retry-cancel", "w1", "--incident", "4294967296", "--version", "4294967297"]),
            BoardCall::MemberRetryCancel {
                name: name(),
                key: RetryKey { incident: 4_294_967_296, version: 4_294_967_297 }
            }
        );
        assert_eq!(call(&["project", "retry-all"]), BoardCall::ProjectRetryQuota);
        // m-6485: the person's one access check for a blocked member with no task to retry.
        assert_eq!(
            call(&["team", "verify-access", "w1", "--incident", "7", "--version", "3"]),
            BoardCall::MemberVerifyAccess { name: name(), key }
        );
        let verify =
            USAGE.split("cf4 team verify-access").nth(1).unwrap().split("cf4 team retry-schedule").next().unwrap();
        let verify = verify.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(verify.contains("That request may use some of its quota."), "{verify}");

        for (line, says) in [
            (&["team", "retry", "w1"][..], "--incident is missing"),
            (&["team", "retry", "w1", "--incident", "7"], "--version is missing"),
            (&["team", "retry-cancel", "w1", "--version", "3"], "--incident is missing"),
            (&["team", "verify-access", "w1", "--incident", "7"], "--version is missing"),
            (
                &["team", "verify-access", "w1", "--incident", "7", "--version", "3", "--at", "2026-12-15T14:30Z"],
                "not an option",
            ),
            (&["team", "retry", "w1", "--incident", "-1", "--version", "3"], "--incident takes a whole number"),
            (&["team", "retry", "w1", "--incident", "7", "--version", "3.5"], "--version takes a whole number"),
            (&["team", "retry", "--incident", "7", "--version", "3"], "the team member's name is missing"),
            (&["team", "retry", "w1", "w2", "--incident", "7", "--version", "3"], "takes nothing more"),
            (
                &["team", "retry", "w1", "--incident", "7", "--version", "3", "--at", "2026-12-15T14:30Z"],
                "not an option",
            ),
            (
                &["team", "retry-cancel", "w1", "--incident", "7", "--version", "3", "--at", "2026-12-15T14:30Z"],
                "not an option",
            ),
            (&["project", "retry-all", "now"], "takes nothing more"),
        ] {
            let why = parsed(line).unwrap_err();
            assert!(why.contains(says), "{line:?}: {why}");
        }
        for at in [
            "2026-12-15 14:30",
            "2026-12-15T14:30",
            "2026-12-15T14:30+01:00",
            "2026-02-30T09:00Z",
            "2026-13-01T09:00Z",
            "2026-12-15T24:00Z",
            "2026-12-15T14:60Z",
            "1969-12-31T23:59Z",
            "26-12-15T14:30Z",
            "1797345000000",
            "",
        ] {
            let line = ["team", "retry-schedule", "w1", "--incident", "7", "--version", "3", "--at", at];
            assert!(parsed(&line).unwrap_err().contains("--at takes a UTC time"), "{at}");
        }
    }

    #[test]
    fn where_and_how_are_said_anywhere_on_the_line() {
        let it = parsed(&["--json", "board", "--project", "demo", "--socket", "/tmp/h.sock", "--watch"]).unwrap();
        assert!(it.json);
        assert_eq!(it.project.as_deref(), Some("demo"));
        assert_eq!(it.socket, Some(PathBuf::from("/tmp/h.sock")));
        assert_eq!(it.command, Command::Board { watch: true, tasks: None });
        assert_eq!(parsed(&[]).unwrap().command, Command::Help);
        assert_eq!(parsed(&["screen", "w1"]).unwrap().command, Command::Screen { member: "w1".to_owned(), task: None });
        assert_eq!(
            parsed(&["screen", "w1", "t-7"]).unwrap().command,
            Command::Screen { member: "w1".to_owned(), task: Some("T-7".to_owned()) }
        );
        assert!(parsed(&["screen"]).is_err());
        assert!(parsed(&["screen", "w1", "seven"]).is_err());
        assert!(parsed(&["dance"]).is_err());
        assert!(parsed(&["board", "--project"]).is_err());
    }

    /// `cf4 rules`: every block or one shown, one block set (inline, from stdin or a file) or
    /// cleared; a word that names no block is refused with every one there is (`GR-07`).
    #[test]
    fn rules_name_one_block_and_take_its_text_inline_from_stdin_or_a_file() {
        use cf_proto::RoleRules;
        let shown = |line: &[&str]| parsed(line).unwrap().command;
        assert_eq!(shown(&["rules"]), Command::RulesShow { block: None });
        assert_eq!(shown(&["rules", "show"]), Command::RulesShow { block: None });
        assert_eq!(shown(&["rules", "show", "all"]), Command::RulesShow { block: Some(RulesBlock::All) });
        assert_eq!(
            shown(&["rules", "show", "designer"]),
            Command::RulesShow { block: Some(RulesBlock::Role(MemberRole::Designer)) }
        );
        // As the person's other commands take them: as JSON, and on a saved remote machine.
        let json = parsed(&["--json", "rules", "show", "worker"]).unwrap();
        assert!(json.json && json.command == Command::RulesShow { block: Some(RulesBlock::Role(MemberRole::Worker)) });
        let remote = parsed(&["--machine", "box", "rules", "set", "all", "Be brief."]).unwrap();
        assert_eq!(remote.machine.as_deref(), Some("box"));
        assert_eq!(remote.command, Command::Call(RulesBlock::All.set("Be brief.".to_owned())));

        let one = |role, text: &str| BoardCall::GlobalRulesSet {
            all: None,
            roles: vec![RoleRules { role, text: text.to_owned() }],
            consensus_coordinator: None,
        };
        assert_eq!(
            call(&["rules", "set", "worker", "Write", "tests", "first."]),
            one(MemberRole::Worker, "Write tests first.")
        );
        assert_eq!(
            call(&["rules", "set", "all", "Be brief."]),
            BoardCall::GlobalRulesSet {
                all: Some("Be brief.".to_owned()),
                roles: Vec::new(),
                consensus_coordinator: None,
            }
        );
        // Text that holds an option's name goes after `--`.
        assert_eq!(
            call(&["rules", "set", "all", "--", "--json", "is", "a", "word"]),
            BoardCall::GlobalRulesSet {
                all: Some("--json is a word".to_owned()),
                roles: Vec::new(),
                consensus_coordinator: None,
            }
        );
        // From stdin, or a file: read and put in its one block as the command runs.
        let stdin = parsed(&["rules", "set", "chief", "-"]).unwrap();
        assert_eq!(
            (stdin.command, stdin.text_source),
            (Command::Call(one(MemberRole::Chief, "")), Some(TextSource::Stdin))
        );
        let file = parsed(&["rules", "set", "all", "--file", "rules.md"]).unwrap();
        assert_eq!(file.text_source, Some(TextSource::File(PathBuf::from("rules.md"))));
        // Clearing is an empty block.
        assert!(parsed(&["rules", "clear", "lead"]).is_err());
        assert_eq!(
            call(&["rules", "clear", "all"]),
            BoardCall::GlobalRulesSet { all: Some(String::new()), roles: Vec::new(), consensus_coordinator: None }
        );
        // Each block names the one it sets, and what it is called.
        let standalone = [RulesBlock::All, RulesBlock::ConsensusCoordinator];
        for block in standalone.into_iter().chain(MemberRole::ALL.map(RulesBlock::Role)) {
            assert_eq!(RulesBlock::from_word(block.word()), Ok(block));
            assert_eq!(RulesBlock::set_by(&block.set("x".to_owned())), Some(block));
        }
        let words = "all, chief, counsel, worker, frontend, architect, reviewer, tester, designer, \
                     consensus-coordinator";
        for (line, said) in [
            (
                &["rules", "set", "workers", "x"][..],
                format!("global rules are for all or one role: {words}; not \"workers\""),
            ),
            (&["rules", "show", "person"], format!("global rules are for all or one role: {words}; not \"person\"")),
            (&["rules", "clear"], "whose rules (all or a role) is missing".to_owned()),
            (&["rules", "set", "worker"], "the rules' text is missing".to_owned()),
            (&["rules", "set", "worker", "x", "--file", "f.md"], "inline or with --file, not both".to_owned()),
            (&["rules", "show", "worker", "tester"], "takes nothing more".to_owned()),
            (&["rules", "clear", "worker", "now"], "takes nothing more".to_owned()),
            (&["rules", "worker"], "cf4 has no command \"rules worker\"".to_owned()),
        ] {
            let refused = parsed(line).unwrap_err();
            assert!(refused.contains(&said), "{line:?}: {refused}");
        }
        // The person's alone: no member is given a tool for them.
        for role in MemberRole::ALL {
            assert!(!crate::catalog::tool_names_for(role).iter().any(|tool| tool.contains("rules")), "{role:?}");
        }
    }

    /// `advisor` is part of the Architect / Advisor now: every role a command line takes refuses
    /// it with where its work went, and nothing is sent; a member named `advisor` stays a name.
    #[test]
    fn the_advisor_role_is_refused_everywhere_with_where_its_work_went_and_stays_a_name() {
        let merged =
            "the `advisor` role has been merged into `architect` (Architect / Advisor): use `architect` instead";
        for line in [
            &["team", "add", "ad1", "--harness", "pi", "--role", "advisor"][..],
            &["team", "add", "ad1", "--harness", "pi", "--role", "advisor", "--tier", "complex"],
            &["task", "new", "Find", "--brief", "b", "--tier", "standard", "--role", "advisor"],
            &["task", "new", "Find", "--brief", "b", "--to", "ar1", "--role", "advisor"],
            &["task", "new", "Find", "--brief", "b", "--after", "T-3", "--role", "advisor"],
            &["rules", "show", "advisor"],
            &["rules", "set", "advisor", "Stay read-only."],
            &["rules", "set", "advisor", "--file", "rules.md"],
            &["rules", "clear", "advisor"],
        ] {
            assert_eq!(parsed(line).unwrap_err(), merged, "{line:?}");
        }
        // The roles a refusal lists name the Architect / Advisor once, as `architect`.
        let unknown = parsed(&["team", "add", "x", "--harness", "pi", "--role", "painter"]).unwrap_err();
        assert_eq!(
            unknown,
            "a team member's role is chief, counsel, worker, frontend, architect, reviewer, tester or designer, \
             not painter"
        );
        // `architect` is how it is asked for; `@advisor` is a name like any other, a Counsel's too.
        assert!(matches!(
            call(&["team", "add", "advisor", "--harness", "pi", "--role", "counsel"]),
            BoardCall::MemberAdd { ref name, role: MemberRole::Counsel, .. } if name == "advisor"
        ));
        assert!(matches!(
            call(&["task", "new", "Find", "--brief", "b", "--tier", "standard", "--role", "architect"]),
            BoardCall::TaskNew { role: Some(MemberRole::Architect), .. }
        ));
        assert!(matches!(
            call(&["task", "new", "Find", "--brief", "b", "--to", "advisor"]),
            BoardCall::TaskNew { assignee: Some(ref to), role: None, .. } if to == "advisor"
        ));
        assert_eq!(
            parsed(&["rules", "show", "architect"]).unwrap().command,
            Command::RulesShow { block: Some(RulesBlock::Role(MemberRole::Architect)) }
        );
        // The help names no `advisor` role beside `architect`; Counsel stays the person's advisor.
        let roles_said = USAGE.lines().filter(|line| line.contains("architect")).collect::<Vec<_>>().join("\n");
        assert!(roles_said.contains("Architect / Advisor"), "{roles_said}");
        assert!(!roles_said.contains("architect, advisor"), "{roles_said}");
        assert!(USAGE.contains("counsel (your read-only advisor; up to 3)"));
    }

    /// `[OE-09]`: `cf4 rules resolve` is removed; rules commands stay person-only (never exposed as
    /// member MCP tools), and USAGE omits `rules resolve`.
    #[test]
    fn rules_resolve_is_removed_and_no_member_has_rules_tools() {
        assert!(parsed(&["rules", "resolve", "--keep-architect", "--token", "tok-1"]).is_err());
        assert!(!USAGE.contains("cf4 rules resolve"));
        for role in MemberRole::STORED_ALL {
            assert!(!crate::catalog::tool_names_for(role).iter().any(|tool| tool.contains("rules")), "{role:?}");
        }
    }

    /// Rules written inline go as the host keeps them, and are refused here as it refuses them:
    /// over what a block holds once trimmed, or nothing left at all (`clear` empties a block).
    #[test]
    fn rules_text_written_inline_is_normalized_and_checked_before_it_is_sent() {
        let call = |line: &[&str]| parsed(line).unwrap().command;
        assert_eq!(
            call(&["rules", "set", "all", "  Be brief.\r\n  "]),
            Command::Call(RulesBlock::All.set("Be brief.".to_owned()))
        );
        let padded = format!("{}{}{}", " ".repeat(5_000), "x".repeat(2_500), "\n".repeat(5_000));
        assert_eq!(call(&["rules", "set", "all", &padded]), Command::Call(RulesBlock::All.set("x".repeat(2_500))));
        assert_eq!(
            parsed(&["rules", "set", "all", &format!(" {} ", "x".repeat(2_501))]).unwrap_err(),
            "Rules for all roles: A rules block may hold at most 2500 bytes (UTF-8); this one holds 2501."
        );
        assert_eq!(
            parsed(&["rules", "set", "designer", &"é".repeat(1_251)]).unwrap_err(),
            "Rules for designer: A rules block may hold at most 2500 bytes (UTF-8); this one holds 2502."
        );
        // Only whitespace, before `--` or after it: refused with the way to empty a block.
        for line in [&["rules", "set", "worker", "   "][..], &["rules", "set", "worker", "--", " \t\r\n "]] {
            assert_eq!(
                parsed(line).unwrap_err(),
                "the rules' text is empty after trimming; to remove the block use: cf4 rules clear worker"
            );
        }
        assert_eq!(parsed(&["rules", "set", "worker"]).unwrap_err(), "the rules' text is missing");
    }

    /// `BC-04` (BC-A20): `cf4 mcp member`, exactly those two words, is a member's own server,
    /// read before the plain one; it takes no host, project or machine of the command line's.
    /// Plain `cf4 mcp` is as it was, and nothing else is taken for the member's.
    #[test]
    fn mcp_member_parses_before_mcp() {
        let command = |line: &[&str]| parsed(line).map(|invocation| invocation.command);
        assert_eq!(command(&["mcp", "member"]), Ok(Command::McpMember));
        // Plain `cf4 mcp`, with what it took before.
        assert_eq!(command(&["mcp"]), Ok(Command::Mcp));
        let plain = parsed(&["--socket", "/s.sock", "--project", "demo", "--json", "mcp"]).unwrap();
        assert_eq!(
            (plain.command, plain.socket, plain.project.as_deref(), plain.json),
            (Command::Mcp, Some(PathBuf::from("/s.sock")), Some("demo"), true)
        );
        assert_eq!(parsed(&["--machine", "far", "mcp"]).unwrap().machine.as_deref(), Some("far"));
        // A member's own server is told where its host is by its launch alone.
        for line in [
            &["mcp", "member", "--socket", "/s.sock"][..],
            &["--socket=/s.sock", "mcp", "member"],
            &["mcp", "member", "--project", "demo"],
            &["--machine", "far", "mcp", "member"],
        ] {
            let why = parsed(line).unwrap_err();
            assert!(
                why.starts_with("cf4 mcp member takes no --") && why.contains("CF4_SOCKET alone"),
                "{line:?}: {why}"
            );
        }
        // Only the two words, as they stand: anything else is not the member's server, nor
        // the plain one with a word dropped.
        for line in [
            &["mcp", "member", "extra"][..],
            &["mcp", "--", "member"],
            &["mcp", "member", "--", "x"],
            &["mcp", "members"],
            &["mcp", "Member"],
            &["mcp", "person"],
        ] {
            let why = parsed(line).unwrap_err();
            assert!(why.contains("takes nothing more"), "{line:?}: {why}");
        }
        assert_eq!(command(&["member", "mcp"]), Err("cf4 has no command \"member mcp\"".to_owned()));
        // Asking for help runs neither.
        assert_eq!(command(&["mcp", "member", "--help"]), Ok(Command::Help));
        assert!(USAGE.contains("\n  cf4 mcp member "), "the help names it");
    }

    /// `TO-03`: `--outcome success|partial|blocked` parses on `task finish` (with or without task
    /// id, before or after text, with `-` or `--file`), and `task accept`, while
    /// invalid values and mid-text `--outcome` are refused.
    #[test]
    fn task_outcome_flags_parse_and_validate() {
        assert_eq!(
            call(&["task", "finish", "--outcome", "partial", "Half done"]),
            BoardCall::TaskFinish {
                task_id: None,
                result: "Half done".to_owned(),
                outcome: Some(TaskOutcome::Partial),
                memory: None,
            }
        );
        assert_eq!(
            call(&["task", "finish", "T-3", "--outcome", "blocked", "Blocked on push"]),
            BoardCall::TaskFinish {
                task_id: Some("T-3".to_owned()),
                result: "Blocked on push".to_owned(),
                outcome: Some(TaskOutcome::Blocked),
                memory: None,
            }
        );
        assert_eq!(
            call(&["task", "finish", "T-3", "All good", "--outcome=success"]),
            BoardCall::TaskFinish {
                task_id: Some("T-3".to_owned()),
                result: "All good".to_owned(),
                outcome: Some(TaskOutcome::Success),
                memory: None,
            }
        );
        let piped = parsed(&["task", "finish", "T-3", "--outcome", "blocked", "-"]).unwrap();
        assert_eq!(piped.text_source, Some(TextSource::Stdin));
        assert_eq!(
            piped.command,
            Command::Call(BoardCall::TaskFinish {
                task_id: Some("T-3".to_owned()),
                result: String::new(),
                outcome: Some(TaskOutcome::Blocked),
                memory: None,
            })
        );
        let filed = parsed(&["task", "finish", "--outcome", "partial", "--file", "res.md"]).unwrap();
        assert_eq!(filed.text_source, Some(TextSource::File(PathBuf::from("res.md"))));
        assert_eq!(
            filed.command,
            Command::Call(BoardCall::TaskFinish {
                task_id: None,
                result: String::new(),
                outcome: Some(TaskOutcome::Partial),
                memory: None,
            })
        );
        assert_eq!(
            call(&["task", "accept", "T-2", "--outcome", "blocked"]),
            BoardCall::TaskAccept { task_id: "T-2".to_owned(), outcome: Some(TaskOutcome::Blocked) }
        );
        assert_eq!(
            call(&["task", "accept", "--outcome=partial", "T-2"]),
            BoardCall::TaskAccept { task_id: "T-2".to_owned(), outcome: Some(TaskOutcome::Partial) }
        );
        // Invalid outcome words are refused on both commands.
        for bad in
            [&["task", "finish", "--outcome", "failed", "oops"][..], &["task", "accept", "T-1", "--outcome", "maybe"]]
        {
            let err = parsed(bad).unwrap_err();
            assert!(err.contains("success, partial or blocked"), "{bad:?}: {err}");
        }
        // `--outcome` inside free text is refused.
        let err = parsed(&["task", "finish", "Half", "--outcome", "partial", "done"]).unwrap_err();
        assert!(err.contains("stands inside the text"), "{err}");
        // `--outcome` is not accepted on unrelated commands like `task rework` or `answer`.
        assert!(parsed(&["task", "rework", "T-1", "--outcome", "blocked", "fix"]).is_err());
        assert!(parsed(&["answer", "m-1", "--outcome", "success", "yes"]).is_err());
    }

    /// `ITCS-02`: `messages --all` (`--compact`, `--message`), `history` (`--participant`,
    /// `--dialogue`), and `board`/`status` (`--active`, `--waiting`) parse cleanly and reject
    /// invalid flag combinations before hitting the host.
    #[test]
    fn inspection_tools_flags_parse_and_validate() {
        // `messages --all --compact` and valid combinations with filters/paging.
        assert_eq!(
            call(&["messages", "--all", "--compact"]),
            BoardCall::LogPage {
                task_id: None,
                before_id: None,
                limit: None,
                find: None,
                compact: true,
                message_id: None,
            }
        );
        assert_eq!(
            call(&["messages", "--all", "--compact", "--task", "T-4", "--find", "needle", "--limit", "10"]),
            BoardCall::LogPage {
                task_id: Some("T-4".to_owned()),
                before_id: None,
                limit: Some(10),
                find: Some("needle".to_owned()),
                compact: true,
                message_id: None,
            }
        );
        // `messages --all --message <m-n>` standalone.
        assert_eq!(
            call(&["messages", "--all", "--message", "m-42"]),
            BoardCall::LogPage {
                task_id: None,
                before_id: None,
                limit: None,
                find: None,
                compact: false,
                message_id: Some("m-42".to_owned()),
            }
        );
        // `--compact` and `--message` require `--all`.
        for line in [&["messages", "--compact"][..], &["messages", "--message", "m-42"]] {
            let err = parsed(line).unwrap_err();
            assert!(err.contains("require --all"), "{line:?}: {err}");
        }
        // `--message` cannot be combined with `--full`, `--task`, `--before`, `--limit`, `--find`, or `--compact`.
        for line in [
            &["messages", "--all", "--message", "m-1", "--full"][..],
            &["messages", "--all", "--message", "m-1", "--task", "T-1"],
            &["messages", "--all", "--message", "m-1", "--before", "m-9"],
            &["messages", "--all", "--message", "m-1", "--limit", "5"],
            &["messages", "--all", "--message", "m-1", "--find", "abc"],
            &["messages", "--all", "--message", "m-1", "--compact"],
        ] {
            let err = parsed(line).unwrap_err();
            assert!(err.contains("--message cannot be combined"), "{line:?}: {err}");
        }
        // `--full` cannot be combined with `--compact`.
        let err = parsed(&["messages", "--all", "--full", "--compact"]).unwrap_err();
        assert!(err.contains("--full cannot be combined"), "{err}");

        // `history` `--participant` and `--dialogue`.
        assert_eq!(
            call(&["history", "--of", "chief", "--participant", "user", "--dialogue"]),
            BoardCall::History {
                message_id: None,
                of: Some("chief".to_owned()),
                page: None,
                find: None,
                tools: false,
                before: None,
                limit: None,
                participant: Some("user".to_owned()),
                dialogue: true,
            }
        );
        assert_eq!(
            call(&["history", "--participant", "c1", "--find", "spec", "--page", "2"]),
            BoardCall::History {
                message_id: None,
                of: None,
                page: Some(2),
                find: Some("spec".to_owned()),
                tools: false,
                before: None,
                limit: None,
                participant: Some("c1".to_owned()),
                dialogue: false,
            }
        );
        assert_eq!(
            call(&["history", "--message", "m-12"]),
            BoardCall::History {
                message_id: Some("m-12".to_owned()),
                of: None,
                page: None,
                find: None,
                tools: false,
                before: None,
                limit: None,
                participant: None,
                dialogue: false,
            }
        );
        // `--dialogue` conflicts with `--tools`; `--message` conflicts with `--page`/`--find`/`--tools`/`--participant`/`--dialogue`.
        let err = parsed(&["history", "--dialogue", "--tools"]).unwrap_err();
        assert!(err.contains("--dialogue cannot be combined with --tools"), "{err}");
        for line in [
            &["history", "--message", "m-1", "--page", "1"][..],
            &["history", "--message", "m-1", "--find", "hi"],
            &["history", "--message", "m-1", "--tools"],
            &["history", "--message", "m-1", "--participant", "user"],
            &["history", "--message", "m-1", "--dialogue"],
        ] {
            let err = parsed(line).unwrap_err();
            assert!(err.contains("--message cannot be combined"), "{line:?}: {err}");
        }

        // `board` / `status` `--active` and `--waiting` (with or without `--watch`).
        assert_eq!(
            parsed(&["board", "--active"]).unwrap().command,
            Command::Board { watch: false, tasks: Some(BoardTaskFilter::Active) }
        );
        assert_eq!(
            parsed(&["status", "--waiting", "--watch"]).unwrap().command,
            Command::Board { watch: true, tasks: Some(BoardTaskFilter::Waiting) }
        );
        let err = parsed(&["board", "--active", "--waiting"]).unwrap_err();
        assert!(err.contains("--active") && err.contains("--waiting"), "{err}");
        let err = parsed(&["status", "--active", "--waiting"]).unwrap_err();
        assert!(err.contains("--active") && err.contains("--waiting"), "{err}");

        // Help text documents the new inspection flags cleanly.
        let usage_flat = USAGE.split_whitespace().collect::<Vec<_>>().join(" ");
        for snippet in [
            "--active",
            "--waiting",
            "--compact",
            "--message <m-n>",
            "--participant",
            "--dialogue",
            "cf4 memory search",
            "cf4 memory save",
            "cf4 memory withdraw <M-n>",
            "superseded, withdrawn, and cancelled",
            "--supersedes <M-n>",
            "--checks",
            "--blind",
            "shared workspace files, external tools, and personal harness memory lie outside CF4's host boundary",
        ] {
            assert!(usage_flat.contains(snippet), "USAGE missing {snippet:?}");
        }
    }

    #[test]
    fn memory_checks_and_blind_cli_flags_validate_and_reject_orphan_companion_flags() {
        let cwd = Path::new(HERE);
        let parsed = |words: &[&str]| parse(&words.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(), cwd);

        // `memory save` supports `--summary -` (stdin) and `--file <path>`, refusing both together.
        let stdin_inv = parsed(&["memory", "save", "--kind", "finding", "--topic", "gap", "--summary", "-"]).unwrap();
        assert_eq!(stdin_inv.text_source, Some(TextSource::Stdin));
        let file_inv =
            parsed(&["memory", "save", "--kind", "finding", "--topic", "gap", "--file", "note.txt"]).unwrap();
        assert_eq!(file_inv.text_source, Some(TextSource::File(PathBuf::from("note.txt"))));
        assert!(parsed(&[
            "memory",
            "save",
            "--kind",
            "finding",
            "--topic",
            "gap",
            "--summary",
            "inline",
            "--file",
            "note.txt",
        ])
        .is_err());

        for bad in [
            &["memory", "save", "--kind", "attempt", "--topic", "test"][..],
            &["memory", "search", "--kind", "attempt"],
            &["task", "finish", "--memory", "attempt", "--topic", "test", "Done"],
        ] {
            assert!(parsed(bad).is_err(), "{bad:?}");
        }
        for flag in ["--basis", "--attempt"] {
            for bad in [
                &["memory", "save", "--kind", "finding", "--topic", "test", flag, "observed"][..],
                &["memory", "search", flag, "observed"],
                &["task", "finish", "--memory", "finding", "--topic", "test", flag, "observed", "Done"],
            ] {
                assert!(parsed(bad).is_err(), "{bad:?}");
            }
        }

        // Orphan memory companion flags on `task finish` without `--memory` are refused.
        for bad in [
            &["task", "finish", "--topic", "gap", "Done"][..],
            &["task", "finish", "--summary", "Note", "Done"],
            &["task", "finish", "--limitation", "sample", "Done"],
            &["task", "finish", "--verdict", "pass", "Done"],
            &["task", "finish", "--supersedes", "M-2", "Done"],
        ] {
            let err = parsed(bad).unwrap_err();
            assert!(err.contains("require --memory") && err.contains("--supersedes"), "{bad:?}: {err}");
        }
        // `--memory` with `--supersedes` parses on `task finish`.
        assert_eq!(
            call(&[
                "task",
                "finish",
                "T-4",
                "--memory",
                "verification",
                "--topic",
                "test",
                "--verdict",
                "pass",
                "--supersedes",
                "M-3",
                "Fixed and verified",
            ]),
            BoardCall::TaskFinish {
                task_id: Some("T-4".to_owned()),
                result: "Fixed and verified".to_owned(),
                outcome: None,
                memory: Some(MemoryContribution {
                    kind: MemoryKind::Verification,
                    topic: MemoryTopic::Test,
                    summary: None,
                    basis: None,
                    limitation: None,
                    attempt: None,
                    verdict: Some(MemoryVerdict::Pass),
                    supersedes: Some("M-3".to_owned()),
                }),
            }
        );
        // `memory withdraw <M-n>` parses cleanly and rejects missing or extra positional args.
        assert_eq!(call(&["memory", "withdraw", "M-7"]), BoardCall::MemoryWithdraw { handle: "M-7".to_owned() });
        assert!(parsed(&["memory", "withdraw"]).is_err());
        let extra_err = parsed(&["memory", "withdraw", "M-7", "extra"]).unwrap_err();
        assert!(extra_err.contains("takes nothing more"), "{extra_err}");
        assert!(parsed(&["memory"]).unwrap_err().contains("withdraw"));
        // `--memory` without `--topic` is refused on `task finish`.
        assert!(parsed(&["task", "finish", "--memory", "finding", "Done"]).unwrap_err().contains("--topic"));

        // `memory search -h`, `memory save -h`, and `memory withdraw -h` ask for help.
        assert_eq!(parsed(&["memory", "search", "-h"]).unwrap().command, Command::Help);
        assert_eq!(parsed(&["memory", "save", "-h"]).unwrap().command, Command::Help);
        assert_eq!(parsed(&["memory", "withdraw", "-h"]).unwrap().command, Command::Help);
    }

    #[test]
    fn spec_get_options_are_local_and_mutually_exclusive() {
        use specs_cmd::SpecBodyMode;
        let get = |opts: &[&str]| parsed(&[&["spec", "get", "plan"][..], opts].concat());
        for (opts, mode) in [
            (&[][..], SpecBodyMode::Compact),
            (&["--full"], SpecBodyMode::Full),
            (&["--section", "  Știri importante  "], SpecBodyMode::Section("Știri importante".into())),
        ] {
            let invocation = get(opts).unwrap();
            assert_eq!(invocation.spec_body, mode);
            assert_eq!(invocation.command, Command::Call(BoardCall::NativeSpecGet { slug: "plan".into() }));
        }
        for blank in ["", " \t"] {
            assert_eq!(get(&["--section", blank]).unwrap_err(), "--section needs a non-blank heading");
        }
        assert_eq!(get(&["--section", "PRIVATE", "--full"]).unwrap_err(), "--section cannot be combined with --full");
    }

    /// `cf4 spec …` (`[NS-02]`, `[NS-04]`): each subcommand reads as its call; `--criterion` and
    /// `--milestone` repeat, in order; a body comes inline, from stdin or from a file; and a word
    /// or option left over, or a bad value, keeps the command from running.
    #[test]
    fn spec_commands_read_as_their_native_spec_calls() {
        use cf_proto::{NativeSpecPriority, SpecCriterionInput, SpecMilestoneView};
        let slug = || "native-specs".to_owned();
        assert_eq!(call(&["spec", "list"]), BoardCall::NativeSpecList { status: None });
        assert_eq!(
            call(&["spec", "list", "--status", "archived"]),
            BoardCall::NativeSpecList { status: Some(NativeSpecStatus::Archived) }
        );
        assert_eq!(call(&["spec", "get", "native-specs"]), BoardCall::NativeSpecGet { slug: slug() });
        assert_eq!(
            call(&[
                "spec",
                "create",
                "native-specs",
                "--title",
                "Native Specs",
                "--criterion",
                "First: one",
                "--milestone",
                "m1:Schema",
                "--criterion",
                "2:second",
                "--milestone",
                "m2:CLI:done",
            ]),
            BoardCall::NativeSpecCreate {
                slug: slug(),
                title: "Native Specs".to_owned(),
                priority: NativeSpecPriority::Medium,
                objective: String::new(),
                body_md: String::new(),
                milestones: vec![
                    SpecMilestoneView { id: "m1".into(), title: "Schema".into(), status: String::new(), summary: None },
                    SpecMilestoneView { id: "m2".into(), title: "CLI".into(), status: "done".into(), summary: None },
                ],
                // On create, a criterion is its text as written, number and colon too.
                criteria: vec![
                    SpecCriterionInput { seq: None, text: "First: one".into() },
                    SpecCriterionInput { seq: None, text: "2:second".into() },
                ],
            }
        );
        assert_eq!(
            call(&["spec", "update", "native-specs", "--criterion", "3:Changed", "--criterion", "Added: new"]),
            BoardCall::NativeSpecUpdate {
                slug: slug(),
                title: None,
                priority: None,
                objective: None,
                body_md: None,
                milestones: None,
                criteria: Some(vec![
                    SpecCriterionInput { seq: Some(3), text: "Changed".into() },
                    SpecCriterionInput { seq: None, text: "Added: new".into() },
                ]),
                recheck_seqs: Vec::new(),
            }
        );
        assert_eq!(
            call(&["spec", "update", "native-specs", "--recheck", "1,4", "--objective", "Sharper"]),
            BoardCall::NativeSpecUpdate {
                slug: slug(),
                title: None,
                priority: None,
                objective: Some("Sharper".into()),
                body_md: None,
                milestones: None,
                criteria: None,
                recheck_seqs: vec![1, 4],
            }
        );
        let status = |status| BoardCall::NativeSpecSetStatus { slug: slug(), status };
        assert_eq!(call(&["spec", "status", "native-specs", "paused"]), status(NativeSpecStatus::Paused));
        assert_eq!(call(&["spec", "status", "native-specs", "active"]), status(NativeSpecStatus::Active));
        assert_eq!(call(&["spec", "status", "native-specs", "completed"]), status(NativeSpecStatus::Completed));
        let accept = |accepted| BoardCall::NativeSpecCriterionAccept { slug: slug(), seq: 2, accepted };
        assert_eq!(call(&["spec", "accept", "native-specs", "2"]), accept(true));
        assert_eq!(call(&["spec", "accept", "native-specs", "2", "--undo"]), accept(false));
        assert_eq!(call(&["spec", "accept", "--unaccept", "native-specs", "2"]), accept(false));
        assert_eq!(
            call(&["spec", "link", "native-specs", "T-9"]),
            BoardCall::NativeSpecLinkTask { slug: slug(), task_id: "T-9".into() }
        );
        assert_eq!(
            call(&["spec", "link", "native-specs", "T-9", "--remove"]),
            BoardCall::NativeSpecUnlinkTask { slug: slug(), task_id: "T-9".into() }
        );
        assert_eq!(
            call(&["spec", "link", "native-specs", "M-2"]),
            BoardCall::NativeSpecLinkMemory { slug: slug(), handle: "M-2".into() }
        );
        assert_eq!(
            call(&["spec", "link", "native-specs", "M-2", "--remove"]),
            BoardCall::NativeSpecUnlinkMemory { slug: slug(), handle: "M-2".into() }
        );
        assert_eq!(call(&["spec", "export"]), BoardCall::NativeSpecExport { slug: None });
        assert_eq!(call(&["spec", "export", "native-specs"]), BoardCall::NativeSpecExport { slug: Some(slug()) });
        assert_eq!(
            parsed(&["spec", "export", "native-specs", "--out", "exports", "--json"]).unwrap(),
            Invocation {
                socket: None,
                project: None,
                machine: None,
                json: true,
                spec_body: specs_cmd::SpecBodyMode::Compact,
                command: Command::SpecExport { slug: Some(slug()), dir: PathBuf::from("exports") },
                text_source: None,
            }
        );

        // A body from stdin or a file is read before the call is sent; never both, never with one inline.
        let piped = parsed(&["spec", "create", "native-specs", "--title", "T", "--body", "-"]).unwrap();
        assert_eq!(piped.text_source, Some(TextSource::Stdin));
        let filed = parsed(&["spec", "update", "native-specs", "--file", "body.md"]).unwrap();
        assert_eq!(filed.text_source, Some(TextSource::File(PathBuf::from("body.md"))));
        assert!(matches!(filed.command, Command::Call(BoardCall::NativeSpecUpdate { body_md: Some(_), .. })));
        assert!(parsed(&["spec", "update", "native-specs", "--body", "x", "--file", "body.md"])
            .unwrap_err()
            .contains("pass --body or --file, not both"));

        for (line, says) in [
            (&["spec"][..], "cf4 spec takes one of"),
            (&["spec", "get"], "the spec's slug is missing"),
            (&["spec", "get", "Bad/Slug"], "path separators"),
            (&["spec", "get", "a", "b"], "takes nothing more"),
            (&["spec", "list", "--status", "done"], "active, paused, completed, or archived"),
            (&["spec", "create", "native-specs"], "--title"),
            (&["spec", "create", "native-specs", "--title", " "], "title is empty"),
            (&["spec", "create", "native-specs", "--title", "T", "--priority", "urgent"], "high, medium, or low"),
            (&["spec", "create", "native-specs", "--title", "T", "--milestone", "m1"], "<id>:<title>"),
            (&["spec", "create", "native-specs", "--title", "T", "--title", "U"], "--title is given twice"),
            (&["spec", "create", "native-specs", "--title", "T", "--recheck", "1"], "has no option by that name"),
            (&["spec", "update", "native-specs"], "say what to update"),
            (&["spec", "update", "native-specs", "--criterion", "2: "], "text is empty"),
            (&["spec", "update", "native-specs", "--criterion", "1:a", "--criterion", "1:b"], "same number"),
            (&["spec", "update", "native-specs", "--recheck", "1,x"], "positive integer"),
            (&["spec", "accept", "native-specs"], "the criterion's number is missing"),
            (&["spec", "accept", "native-specs", "first"], "positive integer"),
            (&["spec", "status", "native-specs", "on-hold"], "active, paused, completed, or archived"),
            (&["spec", "link", "native-specs", "3"], "like T-12"),
            (&["spec", "link", "native-specs", "M3"], "like T-12"),
            (&["spec", "export", "--out", " "], "--out needs a folder"),
            (&["spec", "remove", "native-specs"], "cf4 spec has no such command. It takes one of: list, get,"),
        ] {
            let why = parsed(line).unwrap_err();
            assert!(why.contains(says), "{line:?}: {why}");
        }

        // `[T-1568 #7]`: a spec's words may be private, and no refusal repeats one of them.
        const CANARY: &str = "PRIVATE_CANARY";
        for (line, says) in [
            (&["spec", "accept", "x", "1", "--undo=PRIVATE_CANARY"][..], "--undo takes no value: cf4 spec accept"),
            (&["spec", "create", "x", "--title", "T", "--body", "two", CANARY], "cf4 spec create takes nothing more"),
            (&["spec", "get", "x", "--PRIVATE_CANARY"], "cf4 spec get has no option by that name"),
            (&["spec", "get", "x", "--PRIVATE_CANARY=1"], "cf4 spec get has no option by that name"),
            (&["spec", "export", "--json=PRIVATE_CANARY"], "--json takes no value: cf4 spec export"),
            (&["spec", "PRIVATE_CANARY", "x"], "cf4 spec has no such command"),
            (&["spec", "PRIVATE_CANARY", "--bogus=PRIVATE_CANARY"], "cf4 spec has no option by that name"),
            (&["spec", "PRIVATE_CANARY", "--help=PRIVATE_CANARY"], "--help takes no value: cf4 spec takes"),
            (&["spec", "link", "x", "PRIVATE_CANARY"], "like T-12"),
            (&["spec", "link", "x", "M-1", CANARY], "takes nothing more"),
            (&["spec", "status", "x", "PRIVATE_CANARY"], "active, paused, completed, or archived"),
            (&["spec", "list", "--status", CANARY], "active, paused, completed, or archived"),
            (&["spec", "update", "x", "--recheck", CANARY], "positive integer"),
            (&["spec", "update", "x", "--priority", CANARY], "high, medium, or low"),
            (&["spec", "update", "x", "--milestone", CANARY], "<id>:<title>"),
            (&["spec", "get", "PRIVATE_CANARY/x"], "path separators"),
        ] {
            let why = parsed(line).unwrap_err();
            assert!(why.contains(says), "{line:?}: {why}");
            assert!(!why.contains(CANARY), "{line:?} repeats what was written: {why}");
        }

        for retired in ["pause", "resume", "link-task", "unlink-task", "link-memory", "unlink-memory"] {
            assert!(parsed(&["spec", retired, "slug", "T-1"]).unwrap_err().contains("no such command"));
        }

        // Help is help, never the command.
        for line in [&["spec", "-h"][..], &["spec", "create", "-h"], &["spec", "accept", "--help"], &["task", "-h"]] {
            assert_eq!(parsed(line).unwrap().command, Command::Help, "{line:?}");
        }
        let usage = USAGE.split_whitespace().collect::<Vec<_>>().join(" ");
        for verb in crate::catalog::OPERATIONS.iter().filter(|op| op.cli_verb[0] == "spec") {
            let written = format!("cf4 {}", verb.cli_verb.join(" "));
            assert!(usage.contains(&written), "USAGE lacks {written}");
        }
    }

    /// `accept` and `link` take a list
    /// `a,b,…`: read whole, each item once in its first place; one item is the call it always was,
    /// more a batch of them in order. A list that does not read whole is refused, unsent.
    #[test]
    fn spec_lists_read_whole_into_one_call_or_a_batch_in_order() {
        let batch = |line: &[&str]| match parsed(line).unwrap().command {
            Command::SpecBatch { calls } => calls,
            other => panic!("{line:?}: {other:?}"),
        };
        let slug = || "s".to_owned();
        let accept = |seq, accepted| BoardCall::NativeSpecCriterionAccept { slug: slug(), seq, accepted };
        assert_eq!(batch(&["spec", "accept", "s", "1,2,3"]), [accept(1, true), accept(2, true), accept(3, true)]);
        assert_eq!(batch(&["spec", "accept", "s", "3, 1,3", "--undo"]), [accept(3, false), accept(1, false)]);
        assert_eq!(call(&["spec", "accept", "s", "2,2"]), accept(2, true), "one item, once: the call as ever");
        let task = |id: &str| BoardCall::NativeSpecLinkTask { slug: slug(), task_id: id.to_owned() };
        assert_eq!(batch(&["spec", "link", "s", "T-1,T-2,T-1"]), [task("T-1"), task("T-2")]);
        let untask = |id: &str| BoardCall::NativeSpecUnlinkTask { slug: slug(), task_id: id.to_owned() };
        assert_eq!(batch(&["spec", "link", "s", "T-2,T-1", "--remove"]), [untask("T-2"), untask("T-1")]);
        let memory = |handle: &str| BoardCall::NativeSpecLinkMemory { slug: slug(), handle: handle.to_owned() };
        assert_eq!(batch(&["spec", "link", "s", "M-1,M-2"]), [memory("M-1"), memory("M-2")]);
        let unmemory = |handle: &str| BoardCall::NativeSpecUnlinkMemory { slug: slug(), handle: handle.to_owned() };
        assert_eq!(batch(&["spec", "link", "s", "M-2,M-1", "--remove", "--json"]), [unmemory("M-2"), unmemory("M-1")]);
        assert_eq!(batch(&["spec", "link", "s", "M-1,T-1,M-1"]), [memory("M-1"), task("T-1")]);
        assert_eq!(batch(&["spec", "link", "s", "T-2,M-1", "--remove"]), [untask("T-2"), unmemory("M-1")]);
        assert!(parsed(&["spec", "link", "s", "M-1,M-2", "--json"]).unwrap().json);

        for (line, says) in [
            (&["spec", "accept", "s", "1,,2"][..], "none of them empty"),
            (&["spec", "accept", "s", ","], "none of them empty"),
            (&["spec", "accept", "s", "1,0"], "positive integer"),
            (&["spec", "link", "s", "T-1,PRIVATE_CANARY"], "like T-12"),
            (&["spec", "link", "s", "T-1,", "--remove"], "none of them empty"),
            (&["spec", "link", "s", "M-1,T-0"], "like T-12"),
            (&["spec", "link", "s", "PRIVATE_CANARY,M-1", "--remove"], "like T-12"),
        ] {
            let why = parsed(line).unwrap_err();
            assert!(why.contains(says) && !why.contains("PRIVATE_CANARY"), "{line:?}: {why}");
        }
    }

    #[test]
    fn a_browser_screenshot_is_a_png_or_json_and_never_plain_text() {
        let shot = |full_page| BoardCall::BrowserRun {
            target: BrowserTarget::Authenticated,
            action: BrowserAction::Screenshot { full_page },
        };
        let png = parsed(&["browser", "screenshot", "--target", "authenticated", "--full-page", "--png"]).unwrap();
        assert_eq!(png.command, Command::Png(shot(true)));
        assert!(!png.command.is_desktop() && !png.json);
        let json = parsed(&["--json", "browser", "screenshot", "--target", "authenticated"]).unwrap();
        assert_eq!((json.command, json.json), (Command::Call(shot(false)), true));
        assert!(parsed(&["browser", "screenshot"]).unwrap_err().contains("--png"));
    }

    #[test]
    fn browser_commands_parse_validate_and_never_echo_inputs() {
        assert_eq!(
            call(&[
                "browser",
                "open",
                "http://127.0.0.1:3000/app",
                "--target",
                "authenticated",
                "--viewport",
                "desktop",
                "--color-scheme",
                "dark",
            ]),
            BoardCall::BrowserRun {
                target: BrowserTarget::Authenticated,
                action: BrowserAction::Open {
                    url: "http://127.0.0.1:3000/app".to_owned(),
                    viewport: Some("desktop".to_owned()),
                    color_scheme: Some("dark".to_owned()),
                },
            }
        );
        assert_eq!(
            call(&["browser", "inspect"]),
            BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::Inspect }
        );
        assert_eq!(
            call(&["browser", "click", "el-1", "--target", "isolated"]),
            BoardCall::BrowserRun {
                target: BrowserTarget::Isolated,
                action: BrowserAction::Click { element_ref: "el-1".to_owned() },
            }
        );
        let element_ref = || "el-1".to_owned();
        for (line, action) in [
            (&["browser", "hover", "el-1"][..], BrowserAction::Hover { element_ref: element_ref() }),
            (&["browser", "download", "el-1"], BrowserAction::Download { element_ref: element_ref() }),
            (
                &["browser", "scroll", "down"],
                BrowserAction::Scroll { direction: BrowserScrollDirection::Down, amount: None, element_ref: None },
            ),
            (
                &["browser", "scroll", "left", "--amount", "300", "--element-ref", "el-1"],
                BrowserAction::Scroll {
                    direction: BrowserScrollDirection::Left,
                    amount: Some(300),
                    element_ref: Some(element_ref()),
                },
            ),
            (
                &["browser", "upload", "el-1", "a.csv", "b.csv"],
                BrowserAction::Upload { element_ref: element_ref(), paths: vec![whole("a.csv"), whole("b.csv")] },
            ),
        ] {
            assert_eq!(call(line), BoardCall::BrowserRun { target: BrowserTarget::Isolated, action }, "{line:?}");
        }
        assert_eq!(
            call(&["browser", "fill", "el-2", "hello world"]),
            BoardCall::BrowserRun {
                target: BrowserTarget::Isolated,
                action: BrowserAction::Fill { element_ref: "el-2".to_owned(), value: "hello world".to_owned() },
            }
        );
        assert_eq!(
            call(&["browser", "fill", "el-2", ""]),
            BoardCall::BrowserRun {
                target: BrowserTarget::Isolated,
                action: BrowserAction::Fill { element_ref: "el-2".to_owned(), value: String::new() },
            }
        );
        assert_eq!(
            call(&["browser", "fill", "el-2", "--value", "secret-val"]),
            BoardCall::BrowserRun {
                target: BrowserTarget::Isolated,
                action: BrowserAction::Fill { element_ref: "el-2".to_owned(), value: "secret-val".to_owned() },
            }
        );
        assert_eq!(
            call(&[
                "browser",
                "fill-fields",
                "--fields",
                r#"[{"elementRef":"el-1-1","value":"Alice"},{"element_ref":"el-1-2","value":"Bob"}]"#,
            ]),
            BoardCall::BrowserRun {
                target: BrowserTarget::Isolated,
                action: BrowserAction::FillFields {
                    fields: vec![
                        cf_proto::BrowserFillField { element_ref: "el-1-1".to_owned(), value: "Alice".to_owned() },
                        cf_proto::BrowserFillField { element_ref: "el-1-2".to_owned(), value: "Bob".to_owned() },
                    ],
                },
            }
        );
        let ff_stdin = parsed(&["browser", "fill-fields", "--fields", "-"]).unwrap();
        assert_eq!(ff_stdin.text_source, Some(TextSource::Stdin));
        assert_eq!(
            ff_stdin.command,
            Command::Call(BoardCall::BrowserRun {
                target: BrowserTarget::Isolated,
                action: BrowserAction::FillFields { fields: Vec::new() },
            })
        );
        let ff_file = parsed(&["browser", "fill-fields", "--file", "form.json"]).unwrap();
        assert_eq!(ff_file.text_source, Some(TextSource::File(PathBuf::from("form.json"))));
        assert!(parsed(&[
            "browser",
            "fill-fields",
            "--target",
            "authenticated",
            "--fields",
            r#"[{"elementRef":"el-1-1","value":"x"}]"#,
        ])
        .unwrap_err()
        .contains("isolated"));
        assert!(parsed(&["browser", "fill-fields", "--fields", "[]", "--file", "f.json"])
            .unwrap_err()
            .contains("not both"));
        assert!(parsed(&["browser", "fill-fields"]).unwrap_err().contains("--fields"));
        assert_eq!(
            call(&["browser", "fill", "el-2", "--", "-"]),
            BoardCall::BrowserRun {
                target: BrowserTarget::Isolated,
                action: BrowserAction::Fill { element_ref: "el-2".to_owned(), value: "-".to_owned() },
            }
        );
        assert_eq!(
            call(&["browser", "fill", "el-2", "-h"]),
            BoardCall::BrowserRun {
                target: BrowserTarget::Isolated,
                action: BrowserAction::Fill { element_ref: "el-2".to_owned(), value: "-h".to_owned() },
            }
        );
        for stdin_fill in [&["browser", "fill", "el-2", "--value", "-"][..], &["browser", "fill", "el-2", "-"]] {
            let inv = parsed(stdin_fill).unwrap();
            assert_eq!(inv.text_source, Some(TextSource::Stdin), "{stdin_fill:?}");
            assert_eq!(
                inv.command,
                Command::Call(BoardCall::BrowserRun {
                    target: BrowserTarget::Isolated,
                    action: BrowserAction::Fill { element_ref: "el-2".to_owned(), value: String::new() },
                })
            );
        }
        for (line, target, key, element_ref) in [
            (&["browser", "press", "Enter"][..], BrowserTarget::Isolated, "Enter", None),
            (&["browser", "press", " "], BrowserTarget::Isolated, " ", None),
            (
                &["browser", "press", "Enter", "--element-ref", "el-1-2"],
                BrowserTarget::Isolated,
                "Enter",
                Some("el-1-2"),
            ),
            (&["browser", "press", "--element-ref=el-1-2", " "], BrowserTarget::Isolated, " ", Some("el-1-2")),
            (
                &["browser", "press", "Enter", "--target", "authenticated", "--element-ref", "el-1-2"],
                BrowserTarget::Authenticated,
                "Enter",
                Some("el-1-2"),
            ),
            (&["browser", "press", "+"], BrowserTarget::Isolated, "+", None),
            (&["browser", "press", "Shift+Tab"], BrowserTarget::Isolated, "Shift+Tab", None),
            (
                &["browser", "press", "Shift+Enter", "--element-ref", "el-1-2"],
                BrowserTarget::Isolated,
                "Shift+Enter",
                Some("el-1-2"),
            ),
            (&["browser", "press", "Shift+ "], BrowserTarget::Isolated, "Shift+ ", None),
            (&["browser", "press", "Control+Shift+Enter"], BrowserTarget::Isolated, "Control+Shift+Enter", None),
            (&["browser", "press", "Control++"], BrowserTarget::Isolated, "Control++", None),
            (&["browser", "press", "control+enter"], BrowserTarget::Isolated, "Control+enter", None),
        ] {
            assert_eq!(
                call(line),
                BoardCall::BrowserRun {
                    target,
                    action: BrowserAction::Press { key: key.to_owned(), element_ref: element_ref.map(str::to_owned) },
                },
                "{line:?}"
            );
        }
        assert_eq!(
            call(&["browser", "wait", "--text", "Done", "--selector", "#done", "--timeout-ms", "1500"]),
            BoardCall::BrowserRun {
                target: BrowserTarget::Isolated,
                action: BrowserAction::Wait {
                    text: Some("Done".to_owned()),
                    selector: Some("#done".to_owned()),
                    timeout_ms: Some(1500),
                },
            }
        );
        assert_eq!(
            call(&["browser", "select-tab", "tab-1"]),
            BoardCall::BrowserRun {
                target: BrowserTarget::Isolated,
                action: BrowserAction::SelectTab { tab_ref: "tab-1".to_owned() },
            }
        );
        assert_eq!(
            call(&["browser", "close-tab", "tab-2"]),
            BoardCall::BrowserRun {
                target: BrowserTarget::Isolated,
                action: BrowserAction::CloseTab { tab_ref: "tab-2".to_owned() },
            }
        );
        assert_eq!(
            call(&["browser", "close-session", "--target", "authenticated"]),
            BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::CloseSession }
        );
        assert_eq!(
            call(&["browser", "diagnose", "lighthouse", "--url", "https://example.com"]),
            BoardCall::BrowserDiagnose {
                target: BrowserTarget::Isolated,
                kind: cf_proto::BrowserDiagnosticKind::LighthousePerformanceSeo,
                url: Some("https://example.com".to_owned()),
            }
        );
        assert_eq!(
            call(&["browser", "diagnose", "trace-metrics"]),
            BoardCall::BrowserDiagnose {
                target: BrowserTarget::Isolated,
                kind: cf_proto::BrowserDiagnosticKind::InternalTraceMetrics,
                url: None,
            }
        );
        let request_login = BoardCall::BrowserRun {
            target: BrowserTarget::Authenticated,
            action: BrowserAction::RequestLogin {
                url: "https://staging.example.com/login".to_owned(),
                reason: "Check the billing page".to_owned(),
            },
        };
        for line in [
            &[
                "browser",
                "request-login",
                "--url",
                "https://staging.example.com/login",
                "--reason",
                "Check the billing page",
            ][..],
            &["browser", "request-login", "--reason=Check the billing page", "--url=https://staging.example.com/login"],
            &[
                "browser",
                "request-login",
                "--url",
                " https://staging.example.com/login ",
                "--reason",
                " Check the billing page ",
            ],
        ] {
            assert_eq!(call(line), request_login, "{line:?}");
        }

        // Help forms return Command::Help.
        for line in [
            &["browser", "-h"][..],
            &["browser", "--help"],
            &["browser", "open", "-h"],
            &["browser", "fill", "--help"],
            &["browser", "request-login", "-h"],
            &["browser", "request-login", "--help"],
            &["browser", "request-login", "--url", "https://example.com", "--help"],
        ] {
            assert_eq!(parsed(line).unwrap().command, Command::Help, "{line:?}");
        }

        // Refusals never echo raw fill values, secrets, unknown options, or unknown subcommands.
        const CANARY: &str = "SECRET_FILL_CANARY";
        for line in [
            &["browser"][..],
            &["browser", CANARY],
            &["browser", "open"],
            &["browser", "open", "javascript:SECRET_FILL_CANARY"],
            &["browser", "open", "http://127.0.0.1:3000", "--viewport", CANARY],
            &["browser", "open", "http://127.0.0.1:3000", "--color-scheme", CANARY],
            &["browser", "open", "http://127.0.0.1:3000", "--target", CANARY],
            &["browser", "inspect", CANARY],
            &["browser", "click"],
            &["browser", "fill"],
            &["browser", "fill", "el-1"],
            &["browser", "fill", "el-1", CANARY, "extra"],
            &["browser", "fill", "el-1", CANARY, "--value", CANARY],
            &["browser", "fill", "el-1", CANARY, "--target", CANARY],
            &["browser", "fill", "el-1", CANARY, "--SECRET_FILL_CANARY=1"],
            &["browser", "fill", "el-1", CANARY, "--json=SECRET_FILL_CANARY"],
            &["browser", "press"],
            &["browser", "press", ""],
            &["browser", "press", "  "],
            &["browser", "press", "\t"],
            &["browser", "press", "SECRET_FILL_CANARY\n"],
            &["browser", "press", "SECRET_FILL_CANARY\u{7}"],
            &["browser", "press", "Enter+Tab"],
            &["browser", "press", "Space+Escape"],
            &["browser", "press", "Shift+Enter+Tab"],
            &["browser", "press", "Shift+"],
            &["browser", "press", "+Enter"],
            &["browser", "press", "Shift+Shift+Enter"],
            &["browser", "press", "Enter Tab"],
            &["browser", "press", "SECRET_FILL_CANARY+Enter"],
            &["browser", "press", "Shift+SECRET_FILL_CANARY+Tab"],
            &["browser", "press", "Enter SECRET_FILL_CANARY"],
            &["browser", "press", "Enter", CANARY],
            &["browser", "press", "Enter", "--element-ref", ""],
            &["browser", "press", "Enter", "--element-ref", "bad SECRET_FILL_CANARY"],
            &["browser", "press", "Enter", "--element-ref", "el-1", "--element-ref", "el-2"],
            &["browser", "press", "Enter", "--value", CANARY],
            &["browser", "press", "Enter", "--SECRET_FILL_CANARY=1"],
            &["browser", "click", "el-1", "--element-ref", CANARY],
            &["browser", "wait", "--timeout-ms", "0"],
            &["browser", "wait", "--timeout-ms", CANARY],
            &["browser", "diagnose"],
            &["browser", "screenshot"],
            &["browser", "screenshot", CANARY, "--png"],
            &["browser", "screenshot", "--png", "--target", CANARY],
            &["--json", "browser", "screenshot", "--png"],
            &["browser", "hover"],
            &["browser", "download", "el-1", CANARY],
            &["browser", "scroll"],
            &["browser", "scroll", CANARY],
            &["browser", "scroll", "down", "--amount", CANARY],
            &["browser", "scroll", "down", "--amount", "0"],
            &["browser", "upload", "el-1"],
            &["browser", "upload", "el-1", ""],
            &["browser", "upload", "el-1", "SECRET_FILL_CANARY\n"],
            &["browser", "diagnose", CANARY],
            &["browser", "diagnose", "lighthouse", "--url", "file:///SECRET_FILL_CANARY"],
            &["browser", "request-login"],
            &["browser", "request-login", "--reason", CANARY],
            &["browser", "request-login", "--url", "https://example.com"],
            &["browser", "request-login", "--url", "javascript:SECRET_FILL_CANARY", "--reason", "x"],
            &["browser", "request-login", "--url", "file:///SECRET_FILL_CANARY", "--reason", "x"],
            &["browser", "request-login", "--url", "https://user:SECRET_FILL_CANARY@example.com", "--reason", "x"],
            &["browser", "request-login", "--url", "https://example.com/SECRET_FILL_CANARY\u{7}", "--reason", "x"],
            &["browser", "request-login", "--url", "https://example.com", "--reason", "SECRET_FILL_CANARY\nmore"],
            &["browser", "request-login", "--url", "https://example.com", "--reason", "SECRET_FILL_CANARY", CANARY],
            &["browser", "request-login", "--url", "https://example.com", "--reason", "x", "--target", "authenticated"],
            &["browser", "request-login", "--url", "https://example.com", "--reason", "x", "--target", CANARY],
            &["browser", "request-login", "--url", "https://example.com", "--reason", "x", "--SECRET_FILL_CANARY=1"],
            &[
                "browser",
                "request-login",
                "--url",
                "https://example.com",
                "--url",
                "https://example.com",
                "--reason",
                "x",
            ],
        ] {
            let why = parsed(line).unwrap_err();
            assert!(!why.contains(CANARY), "{line:?} echoed canary: {why}");
        }

        // A URL or reason over its limit is refused, in words that never repeat it.
        let long_url = format!("https://example.com/{}{CANARY}", "a".repeat(2048));
        let long_reason = format!("{CANARY}{}", "r".repeat(200));
        for line in [
            ["browser", "request-login", "--url", long_url.as_str(), "--reason", "x"],
            ["browser", "request-login", "--url", "https://example.com", "--reason", long_reason.as_str()],
        ] {
            let why = parsed(&line).unwrap_err();
            assert!(!why.contains(CANARY) && why.len() < 200, "{why}");
        }
        // `request-login` names no target: it always signs in on the authenticated browser.
        let why = parsed(&[
            "browser",
            "request-login",
            "--url",
            "https://example.com",
            "--reason",
            "x",
            "--target",
            "isolated",
        ])
        .unwrap_err();
        assert_eq!(why, "cf4 browser request-login has no option by that name");

        // Every `cf4 browser` subcommand is documented in USAGE.
        let usage = USAGE.split_whitespace().collect::<Vec<_>>().join(" ");
        for cmd in crate::browser_cmd::BROWSER_COMMANDS {
            assert!(usage.contains(&format!("cf4 {cmd}")), "USAGE lacks `cf4 {cmd}`");
        }

        // `--element-ref` belongs to `press` alone among the commands that take `--target` only.
        for command in ["inspect", "click", "select-tab", "close-tab", "close-session"] {
            let why = parsed(&["browser", command, "x-1", "--element-ref", "el-1"]).unwrap_err();
            assert_eq!(why, format!("cf4 browser {command} has no option by that name"));
        }

        // `press`'s help says when an activating key needs a focus target.
        let press_help = usage.split("cf4 browser press").nth(1).unwrap().split("cf4 browser wait").next().unwrap();
        for says in [
            "<key> [--element-ref <element-ref>] [--target isolated|authenticated]",
            "navigation and page-level keys (Escape, Tab, Arrow*, Home, End, PageUp, PageDown) need no target",
            "An activating key (Enter, NumpadEnter, or \" \" for Space) needs --element-ref from inspect",
            "or focus unchanged on the control you last inspected",
            "press refuses without sending it and asks you to run inspect",
            "A chord may hold only Shift, Control, Alt, Meta, or ControlOrMeta before its last key, joined by + (e.g. Shift+Tab)",
        ] {
            assert!(press_help.contains(says), "press help lacks {says:?}: {press_help}");
        }
    }

    #[test]
    fn memory_withdraw_cli_parse_errors_never_echo_canaries() {
        const CANARY: &str = "VALUE_CANARY";
        for line in [
            &["memory", "withdraw", "M-7", CANARY][..],
            &["memory", "withdraw", "--VALUE_CANARY"],
            &["memory", "withdraw", "M-7", "--json=VALUE_CANARY"],
            &["memory", "withdraw", "M-7", "--help=VALUE_CANARY"],
        ] {
            let why = parse(&line.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(), Path::new("/tmp")).unwrap_err();
            assert!(!why.contains(CANARY), "{line:?} echoed canary: {why}");
        }
    }

    /// `[BCU-09]`, `T-1929` §4.2: every `cf4 desktop` subcommand parses, and `inspect` and
    /// `invoke` as the very calls of `inspect-window` and `invoke-control`, their options too.
    /// Refusals never echo what was given: not a handle, a role, a name, a key, an unknown
    /// subcommand, an option's value, or an unknown option; and never list actions.
    #[test]
    fn desktop_commands_and_their_aliases_parse_alike_and_never_echo_inputs() {
        use cf_proto::{
            DesktopGesture, DesktopKey, DesktopModifier, DesktopOp, DesktopScrollDirection, DesktopSurface,
            DesktopTextMode,
        };
        let run = |op| BoardCall::DesktopRun { op };
        let inspect = run(DesktopOp::InspectWindow {
            window_handle: "win-1".to_owned(),
            max_depth: Some(4),
            max_nodes: Some(50),
            root_handle: None,
            surface: None,
        });
        let invoke = run(DesktopOp::InvokeControl { element_handle: "el-2".to_owned() });
        for (line, expected) in [
            (&["desktop", "list-apps"][..], run(DesktopOp::ListApps)),
            (
                &["desktop", "list-windows", "--app", "Notes"],
                run(DesktopOp::ListWindows { app: Some("Notes".to_owned()) }),
            ),
            (&["desktop", "inspect-window", "win-1", "--max-depth", "4", "--max-nodes", "50"], inspect.clone()),
            (&["desktop", "inspect", "win-1", "--max-depth", "4", "--max-nodes", "50"], inspect),
            (
                &["desktop", "inspect", "win-1", "--surface", "menubar", "--root", "el-9", "--max-depth", "32"],
                run(DesktopOp::InspectWindow {
                    window_handle: "win-1".to_owned(),
                    max_depth: Some(32),
                    max_nodes: None,
                    root_handle: Some("el-9".to_owned()),
                    surface: Some(DesktopSurface::Menubar),
                }),
            ),
            (
                &["desktop", "find", "win-1", "--role", "button", "--name", "Model Quota", "--exact", "--limit", "5"],
                run(DesktopOp::Find {
                    window_handle: "win-1".to_owned(),
                    root_handle: None,
                    surface: None,
                    role: Some("button".to_owned()),
                    name: Some("Model Quota".to_owned()),
                    exact: Some(true),
                    limit: Some(5),
                }),
            ),
            // A name to match exactly goes exactly as written, its spaces kept.
            (
                &["desktop", "find", "win-1", "--name", " Model  Quota ", "--exact"],
                run(DesktopOp::Find {
                    window_handle: "win-1".to_owned(),
                    root_handle: None,
                    surface: None,
                    role: None,
                    name: Some(" Model  Quota ".to_owned()),
                    exact: Some(true),
                    limit: None,
                }),
            ),
            (
                &["desktop", "find", "win-1", "--name", "Usage", "--surface", "menu", "--root", "el-1"],
                run(DesktopOp::Find {
                    window_handle: "win-1".to_owned(),
                    root_handle: Some("el-1".to_owned()),
                    surface: Some(DesktopSurface::Menu),
                    role: None,
                    name: Some("Usage".to_owned()),
                    exact: None,
                    limit: None,
                }),
            ),
            (&["desktop", "invoke-control", "el-2"], invoke.clone()),
            (&["desktop", "invoke", "el-2"], invoke),
            (&["desktop", "focus-control", "el-2"], run(DesktopOp::FocusControl { element_handle: "el-2".to_owned() })),
            (
                &["desktop", "set-text", "el-3", "hello", "--mode", "insert"],
                run(DesktopOp::SetText {
                    element_handle: "el-3".to_owned(),
                    text: "hello".to_owned(),
                    mode: DesktopTextMode::Insert,
                }),
            ),
            (
                &["desktop", "scroll", "el-4", "down", "--amount", "3"],
                run(DesktopOp::Scroll {
                    element_handle: "el-4".to_owned(),
                    direction: DesktopScrollDirection::Down,
                    amount: Some(3),
                }),
            ),
            (&["desktop", "focus-window", "win-1"], run(DesktopOp::FocusWindow { window_handle: "win-1".to_owned() })),
            (
                &["desktop", "press-key", "win-1", "escape"],
                run(DesktopOp::PressKey { window_handle: "win-1".to_owned(), key: DesktopKey::Escape }),
            ),
            (
                &["desktop", "press-key", "win-1", "backspace"],
                run(DesktopOp::PressKey { window_handle: "win-1".to_owned(), key: DesktopKey::Backspace }),
            ),
            (
                &["desktop", "press-key", "win-1", "delete"],
                run(DesktopOp::PressKey { window_handle: "win-1".to_owned(), key: DesktopKey::Delete }),
            ),
            (
                &["desktop", "hotkey", "win-1", "shift+cmd+z"],
                run(DesktopOp::Hotkey {
                    window_handle: "win-1".to_owned(),
                    modifiers: vec![DesktopModifier::Cmd, DesktopModifier::Shift],
                    key: DesktopKey::Z,
                }),
            ),
            (
                &["desktop", "hotkey", "win-1", "cmd+comma"],
                run(DesktopOp::Hotkey {
                    window_handle: "win-1".to_owned(),
                    modifiers: vec![DesktopModifier::Cmd],
                    key: DesktopKey::Comma,
                }),
            ),
            (
                &["desktop", "hotkey", "win-1", "shift+cmd+digit1"],
                run(DesktopOp::Hotkey {
                    window_handle: "win-1".to_owned(),
                    modifiers: vec![DesktopModifier::Cmd, DesktopModifier::Shift],
                    key: DesktopKey::Digit1,
                }),
            ),
            (
                &["--json", "desktop", "screenshot", "win-1"],
                run(DesktopOp::Screenshot { window_handle: "win-1".to_owned() }),
            ),
            (
                &["desktop", "pointer", "win-1", "f-1", "doubleClick", "0", "16383"],
                run(DesktopOp::Pointer {
                    window_handle: "win-1".to_owned(),
                    frame_handle: "f-1".to_owned(),
                    gesture: DesktopGesture::DoubleClick,
                    x: 0,
                    y: 16_383,
                    to_x: None,
                    to_y: None,
                }),
            ),
            (
                &["desktop", "pointer", "win-1", "f-1", "drag", "10", "20", "--to-x", "30", "--to-y", "40"],
                run(DesktopOp::Pointer {
                    window_handle: "win-1".to_owned(),
                    frame_handle: "f-1".to_owned(),
                    gesture: DesktopGesture::Drag,
                    x: 10,
                    y: 20,
                    to_x: Some(30),
                    to_y: Some(40),
                }),
            ),
            (&["desktop", "status"], BoardCall::DesktopStatus),
            (&["desktop", "done"], BoardCall::DesktopDone),
        ] {
            assert_eq!(call(line), expected, "{line:?}");
        }
        // `--png`: the frame's bytes, for a file or a pipe; the call is the very screenshot.
        let png = parsed(&["desktop", "screenshot", "win-1", "--png"]).unwrap();
        assert_eq!(
            png.command,
            Command::Png(BoardCall::DesktopRun { op: DesktopOp::Screenshot { window_handle: "win-1".to_owned() } })
        );
        assert!(png.command.is_desktop() && !png.json);
        for line in [
            &["desktop", "-h"][..],
            &["desktop", "inspect", "--help"],
            &["desktop", "invoke", "-h"],
            &["desktop", "invoke-control", "-h"],
            &["desktop", "status", "-h"],
            &["desktop", "screenshot", "-h"],
        ] {
            assert_eq!(parsed(line).unwrap().command, Command::Help, "{line:?}");
        }

        // A screenshot with no output named is refused before anything is sent; so is one with two.
        let bare = parsed(&["desktop", "screenshot", "win-1"]).unwrap_err();
        assert!(bare.contains("--png") && bare.contains("--json"), "{bare}");
        assert!(parsed(&["--json", "desktop", "screenshot", "win-1", "--png"]).is_err());

        const CANARY: &str = "SECRET_DESKTOP_CANARY";
        // Past the 256 bytes a name may take.
        let long_name = CANARY.repeat(13);
        for line in [
            &["desktop"][..],
            &["desktop", CANARY],
            &["desktop", "inspect"],
            &["desktop", "inspect", "win-1", CANARY],
            &["desktop", "inspect", "bad SECRET_DESKTOP_CANARY"],
            &["desktop", "inspect", "win-1", "--max-depth", CANARY],
            &["desktop", "inspect", "win-1", "--max-depth", "33"],
            &["desktop", "inspect", "win-1", "--max-nodes", "513"],
            &["desktop", "inspect", "win-1", "--surface", CANARY],
            &["desktop", "inspect", "win-1", "--root", "bad SECRET_DESKTOP_CANARY"],
            &["desktop", "inspect", "win-1", "--SECRET_DESKTOP_CANARY=1"],
            &["desktop", "invoke"],
            &["desktop", "invoke", "el-1", CANARY],
            &["desktop", "invoke", "bad SECRET_DESKTOP_CANARY"],
            &["desktop", "invoke", "el-1", "--max-depth", CANARY],
            &["desktop", "focus-control", "el-1", CANARY],
            &["desktop", "list-windows", "--app", "bad\u{7}SECRET_DESKTOP_CANARY"],
            &["desktop", "set-text", "el-1", CANARY, "extra"],
            &["desktop", "set-text", "el-1", CANARY, "--mode", CANARY],
            &["desktop", "scroll", "el-1", CANARY],
            &["desktop", "scroll", "el-1", "up", "--amount", "101"],
            &["desktop", "status", CANARY],
            &["desktop", "find", "win-1"],
            &["desktop", "find", "win-1", "--exact", "--limit", "3"],
            &["desktop", "find", "win-1", "--role", "bad\u{1b}SECRET_DESKTOP_CANARY"],
            &["desktop", "find", "win-1", "--name", long_name.as_str()],
            &["desktop", "find", "win-1", "--name", "   "],
            &["desktop", "find", "win-1", "--name", "SECRET_DESKTOP_CANARY\n"],
            &["desktop", "find", "win-1", "--role", "\tSECRET_DESKTOP_CANARY"],
            &["desktop", "find", "win-1", "--name", "x", "--limit", "51"],
            &["desktop", "find", "win-1", "--name", "x", "--limit", "0"],
            &["desktop", "find", "win-1", CANARY, "--name", "x"],
            &["desktop", "focus-window", "bad SECRET_DESKTOP_CANARY"],
            &["desktop", "press-key", "win-1", CANARY],
            &["desktop", "press-key", "win-1", "comma"],
            &["desktop", "press-key", "win-1", "a"],
            &["desktop", "press-key", "win-1", "f"],
            &["desktop", "press-key", "win-1", "s"],
            &["desktop", "press-key", "win-1", "z"],
            &["desktop", "press-key", "win-1"],
            &["desktop", "hotkey", "win-1", "cmd"],
            &["desktop", "hotkey", "win-1", "tab"],
            &["desktop", "hotkey", "win-1", "cmd+cmd+tab"],
            &["desktop", "hotkey", "win-1", "cmd+ctrl+alt+shift+tab"],
            &["desktop", "hotkey", "win-1", "SECRET_DESKTOP_CANARY+tab"],
            &["desktop", "hotkey", "win-1", "cmd+SECRET_DESKTOP_CANARY"],
            &["desktop", "screenshot", "win-1", CANARY, "--png"],
            &["desktop", "screenshot", "bad SECRET_DESKTOP_CANARY", "--png"],
            &["desktop", "pointer", "win-1", "f-1", "drag", "1", "2"],
            &["desktop", "pointer", "win-1", "f-1", "drag", "1", "2", "--to-x", "3"],
            &["desktop", "pointer", "win-1", "f-1", "click", "1", "2", "--to-x", "3", "--to-y", "4"],
            &["desktop", "pointer", "win-1", "f-1", "click", "16384", "2"],
            &["desktop", "pointer", "win-1", "f-1", "click", "-1", "2"],
            &["desktop", "pointer", "win-1", "f-1", CANARY, "1", "2"],
            &["desktop", "pointer", "win-1", "f-1", "click", CANARY, "2"],
            &["desktop", "pointer", "win-1", "f-1", "click", "1"],
            &["desktop", "pointer", "win-1", "f-1", "click", "1", "2", CANARY],
        ] {
            let why = parsed(line).unwrap_err();
            assert!(!why.contains(CANARY), "{line:?} echoed canary: {why}");
            // No list of actions: only the command given, when it is one, is named back.
            for action in ["list-apps", "list-windows ", "screenshot W", "menubar", "rightClick", "pageUp"] {
                assert!(!why.contains(action), "{line:?} lists {action}: {why}");
            }
        }
        for line in [&["desktop"][..], &["desktop", CANARY]] {
            let why = parsed(line).unwrap_err();
            assert!(why.contains("cf4 desktop status says the actions this host runs now"), "{line:?}: {why}");
            assert!(!why.contains("cf4 help"), "{line:?}: {why}");
        }

        // `T-1929` §4.2: static help names no action, which a host may not run; it points to
        // `status`, which says them, and `done`, with where the desktop may be driven from.
        let usage = USAGE.split_whitespace().collect::<Vec<_>>().join(" ");
        for cmd in ["desktop status", "desktop done"] {
            assert!(usage.contains(&format!("cf4 {cmd} ")), "USAGE lacks `cf4 {cmd}`");
        }
        assert!(usage.contains("never accepts --machine, CF4_MACHINE, or --socket"), "{usage}");
        let actions =
            desktop_cmd::DESKTOP_COMMANDS.iter().filter(|cmd| !cmd.ends_with(" status") && !cmd.ends_with(" done"));
        for cmd in actions.copied().chain(["desktop inspect", "desktop invoke"]) {
            assert!(!usage.contains(&format!("cf4 {cmd}")), "USAGE names `cf4 {cmd}`");
        }
        for word in ["pointer", "hotkey", "press-key", "set-text", "--to-x", "--surface"] {
            assert!(!usage.contains(word), "USAGE says {word}");
        }
    }
}
