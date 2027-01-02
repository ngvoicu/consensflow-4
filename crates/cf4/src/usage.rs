//! What `cf4 help` says.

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
                                      quota/diagnostics out). Counsel and the Consensus Coordinator
                                      may save project decisions or findings only, without --task.
                                      They may supersede or withdraw only their own entries. Their
                                      writes pause during any active Consensus or Routine round.
  cf4 memory withdraw <M-n>           withdraw an outdated or mistaken CF4 Memory entry from default
                                      search while keeping it auditable in history (denied on blind
                                      or unclassified tasks)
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
                                      the tabs you opened). request-login asks the host's owner to
                                      sign in in the CF4 browser and returns at once; a board note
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
                                      propose a routine that asks one to twelve Counsels. It is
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
                                      dispatch). --blind isolates CF4 host, board and memory
                                      access. It always keeps native harness memory off where
                                      supported, regardless of the host setting. Shared workspace
                                      files, external tools and memory without a launch switch
                                      remain outside CF4's control. Cannot combine --blind with
                                      --after or standing roles. --after continues a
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
  cf4 spec update <slug> --revision <n> [--title ...] [--priority ...] [--objective ...]
                  [--body ...|- | --file <path>]
                  [--criterion \"[<n>:]<text>\" ...] [--milestone ...] [--recheck <n,n>]
                                      change a spec from revision n, the one you read with
                                      cf4 spec get: refused if it was updated since. Criteria
                                      or milestones given replace the whole list: keep
                                      criterion n with \"<n>:<text>\" (one left out is
                                      removed); a changed text is flagged for recheck, others
                                      keep their acceptance; --recheck flags unchanged
                                      criteria the change affects
  cf4 spec status <slug> <active|paused|completed|archived>
                                      paused holds unstarted linked tasks, in every thread that
                                      shares the spec; active resumes them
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
                  [--chief-name <name>] [--rules <set>|none] [-- <chief-args...>]
                                      look up the project in <folder> (default: the one you
                                      are in), or create a new project there with its Chief
                                      (pass --harness; --chief-name defaults to chief) and
                                      start the Chief's terminal. Its thread begins with a copy
                                      of the rule set --rules names (cf4 rules sets), or with no
                                      rules. With --new, create another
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
  cf4 project thread \"<name>\" [--fork] [--description \"<text>\"] [--rules <set>|none]
                                      another thread of the project: a board, team and
                                      conversations of its own in the same folder, on the same
                                      settings. It shares memory and specs with this one, and has
                                      a copy of its rules, or of those of the rule set --rules
                                      names. With --fork, it always has this one's rules, and its
                                      routines too, and its Chief and Consensus Coordinator keep
                                      what was said here
  cf4 project rename \"<name>\"         rename this thread; its short name and the parent
                                      project's name stay (rename the project in the app)
  cf4 project describe \"<text>\"       one line of your own about it; empty takes it away
  cf4 project remove                  remove the project from ConsensFlow (keeps folder on disk)
  cf4 specs tree                      list files inside this project's specs folder
  cf4 rules --project <slug> [show [<all|role>]]
                                      your rules for one project or thread: one block for all
                                      roles, one for each role and one for the Consensus
                                      Coordinator (consensus-coordinator), each at most 2500
                                      bytes; each team member reads its two with its role brief
  cf4 rules --project <slug> set <all|role> (\"<text>\"|-|--file <path>)
                                      set one block: the running Chief and Counsel are given it
                                      with their next turn, and a task under way goes on with the
                                      rules it began with. Keep secrets and tokens out of it
  cf4 rules --project <slug> clear <all|role>
                                      take one block away
  cf4 rules --project <slug> apply <set>|none
                                      put a copy of a rule set in place of all the rules it has
  cf4 rules sets                      the rule sets on this host, each a whole set of rules under
                                      a name: those ConsensFlow offers, and your own. A thread is
                                      given a copy, so no change of a set reaches a thread
  cf4 rules --set <set> [show [<all|role>]]
                                      the rules of one set, named by its name or id
  cf4 rules --set <set> set <all|role> (\"<text>\"|-|--file <path>)
  cf4 rules --set <set> clear <all|role>
                                      change one block of a set of your own
  cf4 rules create \"<name>\" [--from <set>]
                                      a set of your own, empty or a copy of another
  cf4 rules rename <set> \"<name>\"     rename a set of your own
  cf4 rules delete <set>              delete one; the threads given a copy of it keep their rules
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
                                      role: chief, counsel (your read-only advisor; up to 12), worker (the default),
                                      frontend, architect (Architect / Advisor), reviewer,
                                      tester, designer (image designer), video (video designer).
                                      Worker does the work: code with its tests, writing, analysis.
                                      Frontend builds and tests UI.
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
                                      In a fork, the Chief's and the Consensus Coordinator's also
                                      hold what was said in the thread it came from, until the fork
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
