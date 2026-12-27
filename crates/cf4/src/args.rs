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
                                      propose a routine that asks one to five Counsels. It is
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
                                      Advisor, reviewer, tester, designer, video) and tier (critical,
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
                                      role: chief, counsel (your read-only advisor; up to 5), worker (the default),
                                      frontend, architect (Architect / Advisor), reviewer,
                                      tester, designer (image designer), video (video designer).
                                      The Architect / Advisor is read-only by default and
                                      writes design files only when asked. Worker and Frontend
                                      handle implementation.
                                      All task-taking roles use the same model, effort and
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
#[path = "args_tests.rs"]
mod tests;
