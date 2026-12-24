//! What a team member's earlier terminals left running, and how it is seen to: written down
//! while a terminal lives, and ended or said at the member's next start (`see_to_what_was_left`,
//! `write_down_processes`). The rule and its record are in `proofs/CF4-17/come-back.md`.

use super::*;

/// What it takes to write a terminal's processes down as the system tells them apart: the
/// name of this run of the machine, and the host's own unique id.
pub(super) struct Identities {
    pub(super) boot: String,
    pub(super) me: u64,
    /// A signal sent by number and version reaches that process and no other here: tried
    /// on a child of the host's own. Without it nothing is ended, only listed.
    signals: bool,
}

impl Identities {
    /// `None` on a system where none of it can be read, or where the reading fails its own
    /// check: nothing is written down then, and nothing is said to be anyone's by it.
    pub(super) fn read() -> Option<Self> {
        if !cf_process::identity::works() {
            return None;
        }
        Some(Self {
            boot: cf_process::identity::boot()?,
            me: cf_process::identity::of(std::process::id())?.unique,
            signals: cf_process::identity::signals_work(),
        })
    }
}

fn end_recorded(
    ends: bool,
    to_end: impl Fn(&[cf_process::identity::Identity]) -> Vec<cf_process::identity::Identity>,
    mut name_of: impl FnMut(&cf_process::identity::Identity) -> String,
) -> HashMap<u64, (u32, String)> {
    use cf_process::identity::{self, Sent};
    // By unique id: when the board's asking reached it; and how it is said, by the version
    // the asking reached. Where what was ended without asking was another version (it had
    // become another program since), by its number alone: both are true of it.
    let mut asked: HashMap<u64, Instant> = HashMap::new();
    let mut signalled_as: HashMap<u64, (u32, String)> = HashMap::new();
    let mut not_sendable: HashSet<u64> = HashSet::new();
    let began = Instant::now();
    let mut last_looks = 0;
    // Asked of nothing where this host only lists.
    while let Some(live) = ends.then(identity::all).flatten() {
        let to_end = to_end(&live);
        if to_end.is_empty() || began.elapsed() >= LEFT_BOUND {
            break;
        }
        // Each is asked as soon as it is seen, and has its whole grace from then, however
        // many there are and however long it takes to name them.
        let mut all_past = true;
        for its in &to_end {
            if not_sendable.contains(&its.unique) {
                continue;
            }
            match asked.get(&its.unique) {
                None => {
                    let name = name_of(its);
                    match identity::ask_to_end(its) {
                        Sent::Delivered => {
                            asked.insert(its.unique, Instant::now());
                            signalled_as.insert(its.unique, (its.version, name));
                            all_past = false;
                        }
                        // It ended, or started another program, between the read and the
                        // asking: it is read again at the next look.
                        Sent::NotThere => all_past = false,
                        Sent::Refused => {
                            not_sendable.insert(its.unique);
                        }
                    }
                }
                Some(at) if at.elapsed() >= LEFT_GRACE => {
                    if identity::end_now(its) == Sent::Delivered {
                        if let Some((asked_in, said)) = signalled_as.get_mut(&its.unique) {
                            if *asked_in != its.version {
                                *said = format!("pid {}", its.pid);
                            }
                        }
                    }
                }
                Some(_) => all_past = false,
            }
        }
        if all_past {
            last_looks += 1;
            if last_looks > LEFT_LAST_LOOKS {
                break;
            }
        }
        std::thread::sleep(LEFT_LOOK);
    }

    signalled_as
}

/// How long each process a member's earlier terminals left is given to end, from when the
/// asking reached it, before it is ended without asking; how often it is looked for
/// meanwhile; and how many looks, once each has had its grace, before what is there is said
/// to be still there.
const LEFT_GRACE: Duration = Duration::from_secs(2);
const LEFT_LOOK: Duration = Duration::from_millis(100);
const LEFT_LAST_LOOKS: u32 = 20;

/// However many there are, what a member's earlier terminals left is not seen to for longer
/// than this: what is still there then is said.
const LEFT_BOUND: Duration = Duration::from_secs(30);

/// How many rows of a member's terminals' processes there may be before those that name
/// nothing any more are forgotten.
const FORGET_OVER: usize = 256;

/// What was done, as a terminal is started, about what the member's earlier terminals left.
#[derive(Debug, Default)]
pub(super) struct SeenTo {
    /// What was asked to end and is gone, each by its program's name and number: on the
    /// member's line, and told to the agent.
    pub(super) ended: Vec<String>,
    /// The other sentences of the member's line: what was left alone, what still ran at the
    /// last look, or that what became of it could not be read.
    pub(super) others: Vec<String>,
    /// What of what is left alone the line says for the first time while it runs: taken as
    /// said once the terminal it is said for is started ([`BoardRuntime::left_alone_said`]).
    pub(super) left_alone_newly: Vec<LeftAlone>,
}

/// A process that is left alone, as a member's line says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct LeftAlone {
    its: cf_process::identity::Identity,
    /// The task of the terminal it is left of, where known.
    task_id: Option<i64>,
}

#[cfg(test)]
impl LeftAlone {
    pub(super) fn of(its: cf_process::identity::Identity) -> Self {
        Self { its, task_id: None }
    }
}

/// The member's line, of what was asked to end and is gone and of the rest.
pub(super) fn said_line(ended: &[String], others: &[String]) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if !ended.is_empty() {
        parts.push(format!("leftover asked to end, and it is gone: {}", ended.join(", ")));
    }
    parts.extend(others.iter().cloned());
    (!parts.is_empty()).then(|| parts.join("; "))
}

/// A process as it is said to the person: its program's name, what that runs where it only
/// runs another, and its number ([`cf_process::tree::program_label_of`]). The name is
/// read between two reads of who has the number, and taken only if both are this very
/// process in this very version: a process that has started another program since (an
/// exec) is not named by the program it was. Where that cannot be told, its number alone.
fn verified_name(its: &cf_process::identity::Identity) -> String {
    let label = cf_process::tree::program_label_of(its.pid);
    let same =
        cf_process::identity::of(its.pid).is_some_and(|now| now.unique == its.unique && now.version == its.version);
    label.filter(|_| same).unwrap_or_else(|| format!("pid {}", its.pid))
}

/// What is known of one process a member's earlier terminals left, once everything that is
/// done about it has been done.
#[derive(Debug, Clone, Copy)]
struct Known {
    /// Written down for a terminal of the member's that no host has dealt with: a killed
    /// host's, or one that ended by itself.
    of_no_hosts_ending: bool,
    /// Written down for a terminal of the member's that a host itself ended while it lived.
    of_a_hosts_ending: bool,
    /// The board asked it to end, and the system delivered that to this very process.
    asked: bool,
    /// It runs at the last read.
    runs: bool,
}

/// What became of one such process, as it is said on the member's line. In the order the
/// sentences are said.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Left {
    AskedAndGone,
    CouldNotBeEnded,
    NotReached,
    OnlyListed,
    ByAHostsEnding,
    NotSeen,
}

/// The one sentence a process is said in, or none. `ends` is whether this host ends at all
/// (one that only lists asks nothing).
///
/// - "Asked to end, and it is gone" only of one the board asked to end that runs no more:
///   whether the asking ended it or it finished by itself just then is not known, and not
///   said. One that ended by itself before it was asked is not spoken of.
/// - Only what was written down for a terminal no host has dealt with is ever asked. What
///   was written down for a terminal a host ended itself, and what was never written down,
///   is left alone: said while it runs, and not once it is gone.
fn left_as(known: &Known, ends: bool) -> Option<Left> {
    if !known.runs {
        return (known.asked && known.of_no_hosts_ending).then_some(Left::AskedAndGone);
    }
    Some(if known.of_no_hosts_ending {
        match (ends, known.asked) {
            (true, true) => Left::CouldNotBeEnded,
            // The system did not deliver the asking: it was never asked.
            (true, false) => Left::NotReached,
            (false, _) => Left::OnlyListed,
        }
    } else if known.of_a_hosts_ending {
        Left::ByAHostsEnding
    } else {
        Left::NotSeen
    })
}

/// Whether what is said as `left` was left alone (by a terminal a host ended itself, or not
/// seen while its terminal lived): nothing is to be done about it, and it is said once while
/// it runs. What was asked to end, or could not be, or is only listed, is said every time.
fn left_alone(left: Left) -> bool {
    matches!(left, Left::ByAHostsEnding | Left::NotSeen)
}

/// Takes out of `by` what was left alone and is in `said_before` in the version it runs in
/// now (`version_of`, by unique id): the member's line said it already. A sentence none of
/// whose processes is left goes with them. Returns the rest of what was left alone, said now
/// for the first time, by unique id and version. One whose version cannot be read is said.
fn unsaid_left_alone(
    by: &mut std::collections::BTreeMap<Left, Vec<u64>>,
    said_before: &HashSet<(u64, u32)>,
    version_of: impl Fn(u64) -> Option<u32>,
) -> Vec<(u64, u32)> {
    let mut newly = Vec::new();
    for (_, ids) in by.iter_mut().filter(|(left, _)| left_alone(**left)) {
        ids.retain(|id| match version_of(*id) {
            Some(version) if said_before.contains(&(*id, version)) => false,
            Some(version) => {
                newly.push((*id, version));
                true
            }
            None => true,
        });
    }
    by.retain(|_, ids| !ids.is_empty());
    newly
}

/// The member's line, from what became of each process (`by`) and how each is said (`said`):
/// what was asked to end and is gone, and the other sentences, in the order of [`Left`].
fn sentences(
    by: &std::collections::BTreeMap<Left, Vec<u64>>,
    said: &HashMap<u64, String>,
) -> (Vec<String>, Vec<String>) {
    let names_of = |ids: &[u64]| -> Vec<String> { ids.iter().filter_map(|id| said.get(id).cloned()).collect() };
    let ended = by.get(&Left::AskedAndGone).map(|ids| names_of(ids)).unwrap_or_default();
    let others: Vec<String> = by
        .iter()
        .filter(|(left, _)| **left != Left::AskedAndGone)
        .map(|(left, ids)| {
            let names = names_of(ids).join(", ");
            match left {
                Left::AskedAndGone => unreachable!("said apart"),
                Left::CouldNotBeEnded => format!("leftover asked to end, still running: {names}"),
                Left::NotReached => format!("leftover still running, could not be asked to end: {names}"),
                Left::OnlyListed => format!("leftover still running, only listed: {names}"),
                Left::ByAHostsEnding => format!("leftover left alone, still running: {names}"),
                // Started by something of an earlier terminal, and not seen while that terminal
                // lived: whose it is is not known.
                Left::NotSeen => format!("possible leftover left alone, still running: {names}"),
            }
        })
        .collect();
    (ended, others)
}

/// One process as it was written down for a member's terminal: what names it, what a host
/// has done about it ([`cf_ledger::Closed`]), which terminal it was written down for
/// (the unique id of that terminal's own program; 0 where that was not written), that
/// terminal's task, where known, and whether the member's line said it was left alone.
#[derive(Debug, Clone, Copy)]
struct SeenRow {
    seen: cf_process::identity::Seen,
    closed: cf_ledger::Closed,
    terminal: u64,
    task_id: Option<i64>,
    left_alone_said: bool,
}

impl SeenRow {
    /// Written down for no terminal, and only as said to be left alone
    /// ([`BoardRuntime::left_alone_said`]): it says nothing of whose the process is.
    fn only_as_said(&self) -> bool {
        self.terminal == 0 && self.closed == cf_ledger::Closed::ByAHost
    }
}

/// The one task all of these are of; `None` where it is not known of one, or they differ.
fn one_task<'a>(rows: impl Iterator<Item = &'a SeenRow>) -> Option<i64> {
    let mut tasks = rows.map(|row| row.task_id);
    let task = tasks.next()??;
    tasks.all(|other| other == Some(task)).then_some(task)
}

/// The task of the terminal a process is left of: the one it was written down with, or, where
/// it was not seen itself, the one whoever started or forked it was.
fn task_of(unique: u64, rows: &[SeenRow], live: &[cf_process::identity::Identity]) -> Option<i64> {
    if rows.iter().any(|row| row.seen.unique == unique) {
        return one_task(rows.iter().filter(|row| row.seen.unique == unique));
    }
    let its = live.iter().find(|its| its.unique == unique)?;
    one_task(rows.iter().filter(|row| row.seen.unique == its.starter || row.seen.version == its.forker_version))
}

/// The rows no host has dealt with, terminal by terminal: what is ended at the member's next
/// start is of these, and what is written down while a terminal lives goes under it.
fn open_by_terminal(rows: &[SeenRow]) -> std::collections::BTreeMap<u64, Vec<cf_process::identity::Seen>> {
    let mut by_terminal: std::collections::BTreeMap<u64, Vec<cf_process::identity::Seen>> =
        std::collections::BTreeMap::new();
    for row in rows.iter().filter(|row| row.closed == cf_ledger::Closed::No) {
        by_terminal.entry(row.terminal).or_default().push(row.seen);
    }
    by_terminal
}

/// How often the processes of a member's terminal are written down while its agent is in a
/// turn, beside each time its harness reports: a command's shell that lives this long is
/// seen, and what it started is then known by it after it has gone. One snapshot serves all
/// active members and commits in one SQLite transaction.
pub(super) const WRITE_DOWN_EVERY: Duration = Duration::from_millis(500);

impl BoardRuntime {
    /// The terminals whose own program runs now: each member's, by the unique id of that
    /// program.
    pub(super) fn terminals_that_live(&self) -> Vec<(i64, u64)> {
        self.programs()
            .known
            .iter()
            .filter_map(|known| known.identity.map(|its| (known.member_id, its)))
            .filter(|(_, its)| cf_process::identity::of(its.pid).is_some_and(|now| now.unique == its.unique))
            .map(|(member_id, its)| (member_id, its.unique))
            .collect()
    }

    /// The host itself ended this terminal of a member's while it lived (a stop, an accept,
    /// a close), and has ended what it ends of what the terminal started. What is written
    /// down **for that terminal** is marked so: what still runs of it is said at the member's
    /// next start and left alone. `None` when there was no terminal to end, or its program
    /// had ended by itself already: nothing is marked then. Its command may be running on
    /// with nobody there, as after a killed host, and is ended at the member's next start.
    pub(super) fn ended_by_the_host(&self, member_id: i64, terminal: Option<u64>) {
        if let Some(terminal) = terminal {
            if let Err(err) = self.board.ledger().member_processes_closed(member_id, terminal) {
                tracing::warn!(member_id, terminal, error = %err, "failed to mark terminal processes closed");
            }
        }
    }

    /// What was written down of a member's terminals in this run of the machine.
    fn seen_of(&self, member_id: i64, identities: &Identities) -> Vec<SeenRow> {
        self.board
            .ledger()
            .member_processes(member_id)
            .unwrap_or_default()
            .into_iter()
            .filter(|row| row.boot == identities.boot)
            .map(|row| SeenRow {
                seen: cf_process::identity::Seen { unique: row.unique, version: row.version },
                closed: row.closed,
                terminal: row.terminal,
                task_id: row.task_id,
                left_alone_said: row.left_alone_said,
            })
            .collect()
    }

    /// The processes running now that are of a member's terminals, the one it has and those
    /// it had: what was written down while they lived and still runs, and what something
    /// written down that runs no more had started (see [`cf_process::identity::theirs`]).
    /// Nothing that runs vouches here for what it starts. `None` when that cannot be told
    /// here.
    pub(super) fn running_of(&self, member_id: i64) -> Option<Vec<cf_process::identity::Identity>> {
        let identities = self.identities.as_ref()?;
        let seen: Vec<cf_process::identity::Seen> =
            self.seen_of(member_id, identities).into_iter().map(|row| row.seen).collect();
        if seen.is_empty() {
            return Some(Vec::new());
        }
        let live = cf_process::identity::all()?;
        Some(cf_process::identity::theirs(&live, &seen, Some(identities.me), &|_| false))
    }

    /// Sees to what a member's earlier terminals left running, just before its next one is
    /// started. Returns what there is to say of it on the member's line.
    ///
    /// The owner, 2026-11-29: "Before restarting a member, the new host should end any
    /// surviving process it can positively identify as belonging to that member's previous
    /// launch. That evidence needs to survive the host crash. If ownership is uncertain,
    /// leave the process alone, keep the affected member paused, and show the reason."
    ///
    /// - **The evidence** is what was written down in the store while the member's terminal
    ///   lived ([`BoardRuntime::write_down_processes`]): each process by the system's own
    ///   id of it, never given to another while the machine stays up. Nothing is found
    ///   out here, and nothing is written down here: not by a name, a command line, a
    ///   number or a folder, and not by who started what since the terminal was gone. (That
    ///   one was said is written down as its terminal starts, and is evidence of nothing:
    ///   [`BoardRuntime::left_alone_said`].)
    /// - **Ended, where this host ends** ([`Leftovers::End`]): what was written down for a
    ///   terminal that **no host itself ended** (the host was killed, or the harness ended
    ///   by itself) and still runs. Those, and no others.
    /// - **Said, and left alone:** what was written down for a terminal a host itself
    ///   ended while it lived (a stop, an accept, the host's own orderly end): the host
    ///   ended then what it ends, and what still runs was left on purpose or was out of
    ///   its reach. And what something written down had started, if it was never written
    ///   down itself: it was not seen while the terminal lived, and whose it is is not
    ///   known (a server a terminal started runs the jobs of whoever calls it).
    /// - **Where this host only lists** ([`Leftovers::ListOnly`]), all of it is said and
    ///   none of it is asked.
    /// - **What is said of each** is the program's name and its number, or its number
    ///   alone where the name read is not of the version that was asked (it became another
    ///   program since), and the task it is left of, where known. Of its command line, only
    ///   the name of the script or the class a program runs
    ///   ([`cf_process::tree::program_label_of`]).
    /// - **How:** each is asked by its number and version together, as the read before
    ///   gave them; the system reaches that very process or nobody. It is looked for again
    ///   each time; what is still there after its own [`LEFT_GRACE`] is ended without asking
    ///   while the start's own bound ([`LEFT_BOUND`]) lasts; what is there after that is
    ///   said as still running.
    /// - **Never** while a terminal of the member's runs, and never the host.
    ///
    /// The member is started whatever comes of this, and its line says what was done (the
    /// owner's yes of 2026-11-30, as ConsensFlow 3); what was ended is told to the agent
    /// with its first read, so that it runs again what it still needs.
    pub(super) fn see_to_what_was_left(&self, member_id: i64) -> Option<SeenTo> {
        use cf_ledger::Closed;
        use cf_process::identity::{self, Identity, Seen};
        let identities = self.identities.as_ref()?;
        // A terminal live before the read stays protected even if a Stop removes it
        // while we read. Also exclude new registrations AFTER freezing the rows:
        // Start registers the program before publishing its first row. A still later
        // start cannot be in these rows. Never nest the programs and ledger locks.
        let before: HashMap<u64, u32> = self
            .programs()
            .known
            .iter()
            .filter(|known| known.member_id == member_id)
            .filter_map(|known| known.identity.map(|its| (its.unique, its.pid)))
            .collect();
        let mut running_terminals: HashSet<u64> = before
            .iter()
            .filter_map(|(&unique, &pid)| identity::of(pid).filter(|now| now.unique == unique).map(|_| unique))
            .collect();
        #[cfg(test)]
        let probe = selection::after_programs();
        let rows = self.seen_of(member_id, identities);
        // Keep earlier dead terminals eligible. New registrations need no second
        // OS lookup, and a missing startup identity publishes no terminal row.
        running_terminals.extend(
            self.programs()
                .known
                .iter()
                .filter(|known| known.member_id == member_id)
                .filter_map(|known| known.identity.map(|its| its.unique))
                .filter(|unique| !before.contains_key(unique)),
        );
        let rows: Vec<SeenRow> = rows
            .into_iter()
            .filter(|row| !row.only_as_said())
            .filter(|row| {
                if running_terminals.is_empty() {
                    true
                } else {
                    row.terminal != 0 && !running_terminals.contains(&row.terminal)
                }
            })
            .collect();
        if rows.is_empty() {
            return None;
        }
        // Nothing is written down here, so the rows are read once.
        let unique_of = |closed: Closed| -> HashSet<u64> {
            rows.iter().filter(|row| row.closed == closed).map(|row| row.seen.unique).collect()
        };
        let (of_no_hosts_ending, of_a_hosts_ending) = (unique_of(Closed::No), unique_of(Closed::ByAHost));
        let every: Vec<Seen> = rows.iter().map(|row| row.seen).collect();
        // What runs now of what was written down for a terminal no host has dealt with.
        let to_end = |live: &[Identity]| -> Vec<Identity> {
            live.iter()
                .filter(|its| its.unique != identities.me && of_no_hosts_ending.contains(&its.unique))
                .copied()
                .collect()
        };
        let ends = self.cfg.leftovers == Leftovers::End && identities.signals;

        #[cfg(test)]
        if let Some(live) = probe {
            if ends {
                selection::SELECTED.set(to_end(&live));
            }
            return None;
        }

        // Each process is named for the version it is in when it is named ([`verified_name`]),
        // once for each version.
        let mut names: HashMap<(u64, u32), String> = HashMap::new();
        let mut name_of = |its: &Identity| -> String {
            names.entry((its.unique, its.version)).or_insert_with(|| verified_name(its)).clone()
        };
        let signalled_as = end_recorded(ends, to_end, &mut name_of);
        // What runs now, read once more: of what was written down, and of what something
        // written down that runs no more had started. One process, one sentence or none
        // ([`left_as`]).
        let Some(live) = identity::all() else {
            let mut ids: Vec<u64> = signalled_as.keys().copied().collect();
            ids.sort_unstable();
            let others = vec![if ids.is_empty() {
                "what its earlier terminals left running could not be read".to_owned()
            } else {
                format!(
                    "asked to end what its earlier terminals left running, and what became of it could not be read: {}",
                    ids.iter()
                        .filter_map(|id| signalled_as.get(id).map(|(_, said)| said.clone()))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }];
            return Some(SeenTo { ended: Vec::new(), others, left_alone_newly: Vec::new() });
        };
        let started_by_them = identity::theirs(&live, &every, Some(identities.me), &|_| false);
        // How each is said: what still runs, as it is now; what is gone, as it was when the
        // board last reached it.
        let mut said: HashMap<u64, String> = HashMap::new();
        for its in live.iter().filter(|its| its.unique != identities.me) {
            let written = of_no_hosts_ending.contains(&its.unique) || of_a_hosts_ending.contains(&its.unique);
            if written || started_by_them.iter().any(|one| one.unique == its.unique) {
                // One that was asked to end in another version than it runs in now (it has
                // become another program since) is named by its number alone (T-82).
                let named = match signalled_as.get(&its.unique) {
                    Some((asked_in, _)) if *asked_in != its.version => format!("pid {}", its.pid),
                    _ => name_of(its),
                };
                said.insert(its.unique, named);
            }
        }
        for (unique, (_, name)) in &signalled_as {
            said.entry(*unique).or_insert_with(|| name.clone());
        }
        for (unique, name) in &mut said {
            if let Some(task) = task_of(*unique, &rows, &live) {
                *name = format!("{name} from {}", cf_proto::board::task_label(task));
            }
        }
        let mut ids: Vec<u64> = said.keys().copied().collect();
        ids.sort_unstable();
        let mut by: std::collections::BTreeMap<Left, Vec<u64>> = std::collections::BTreeMap::new();
        for id in ids {
            let known = Known {
                of_no_hosts_ending: of_no_hosts_ending.contains(&id),
                of_a_hosts_ending: of_a_hosts_ending.contains(&id),
                asked: signalled_as.contains_key(&id),
                runs: live.iter().any(|its| its.unique == id),
            };
            if let Some(left) = left_as(&known, ends) {
                by.entry(left).or_default().push(id);
            }
        }
        // What is left alone is said once while it runs: a build daemon that outlives its
        // terminal by hours is not said again at each start of the member's (T-57).
        let newly = self.left_alone_unsaid_of(member_id, &mut by, &live);
        let left_alone_newly = live
            .iter()
            .filter(|its| newly.contains(&(its.unique, its.version)))
            .map(|its| LeftAlone { its: *its, task_id: task_of(its.unique, &rows, &live) })
            .collect();
        let (ended, others) = sentences(&by, &said);
        Some(SeenTo { ended, others, left_alone_newly })
    }

    /// Takes out of `by` what was left alone and the member's line said already while it ran
    /// in the version it runs in now ([`unsaid_left_alone`]), as this host or one before it
    /// wrote down ([`BoardRuntime::left_alone_said`]). What was said and runs no more,
    /// or is another program now, is forgotten: it is never said again. Returns what is said
    /// now for the first time; nothing of it is taken as said until its terminal is started.
    fn left_alone_unsaid_of(
        &self,
        member_id: i64,
        by: &mut std::collections::BTreeMap<Left, Vec<u64>>,
        live: &[cf_process::identity::Identity],
    ) -> Vec<(u64, u32)> {
        let mut said_before = {
            let mut said = self.left_alone_said_map();
            let kept = match said.get_mut(&member_id) {
                Some(said_of) => {
                    said_of.retain(|(unique, version)| {
                        live.iter().any(|its| its.unique == *unique && its.version == *version)
                    });
                    said_of.clone()
                }
                None => HashSet::new(),
            };
            if kept.is_empty() {
                said.remove(&member_id);
            }
            kept
        };
        // Of every terminal of the member's, the ones that run now too.
        let written =
            self.identities.as_ref().map(|identities| self.seen_of(member_id, identities)).unwrap_or_default();
        said_before
            .extend(written.iter().filter(|row| row.left_alone_said).map(|row| (row.seen.unique, row.seen.version)));
        unsaid_left_alone(by, &said_before, |id| live.iter().find(|its| its.unique == id).map(|its| its.version))
    }

    /// What a terminal's line said first of what was left alone ([`SeenTo::left_alone_newly`])
    /// is taken as said, once that terminal is started: the member's next starts say it no
    /// more while it runs, a later host's too. One that was never written down for a terminal
    /// is written down for none ([`SeenRow::only_as_said`]).
    pub(super) fn left_alone_said(&self, member_id: i64, newly: &[LeftAlone]) {
        if newly.is_empty() {
            return;
        }
        self.left_alone_said_map()
            .entry(member_id)
            .or_default()
            .extend(newly.iter().map(|one| (one.its.unique, one.its.version)));
        if let Some(identities) = &self.identities {
            let entries: Vec<_> =
                newly.iter().map(|one| (one.its.pid, one.its.unique, one.its.version, 0, one.task_id)).collect();
            warn_err(
                "member_processes_set_left_alone_said",
                self.board.ledger().member_processes_set_left_alone_said(member_id, &identities.boot, &entries),
            );
        }
    }

    /// A terminal that ended before it got as far as idle (one that could not take its
    /// conversation up, or ended at once) is not taken to have said what its line said first
    /// of what was left alone: the start that follows says it, once. Never with `slots()` held:
    /// the ledger is never taken under it.
    pub(super) fn left_alone_unsaid(&self, member_id: i64, newly: &[LeftAlone]) {
        if newly.is_empty() {
            return;
        }
        let entries: Vec<(u64, u32)> = newly.iter().map(|one| (one.its.unique, one.its.version)).collect();
        if let Some(said_of) = self.left_alone_said_map().get_mut(&member_id) {
            said_of.retain(|one| !entries.contains(one));
        }
        if let Some(identities) = &self.identities {
            warn_err(
                "member_processes_clear_left_alone_said",
                self.board.ledger().member_processes_clear_left_alone_said(member_id, &identities.boot, &entries),
            );
        }
    }

    fn left_alone_said_map(&self) -> std::sync::MutexGuard<'_, HashMap<i64, HashSet<(u64, u32)>>> {
        // A panic while the map was held leaves it as it was: at worst something is said again.
        self.left_alone_said.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Writes down the processes of these members' terminals as the system tells them apart
    /// now, **for a terminal whose program still runs, and for no other**: each in the
    /// session of that program, and each that a process written down for that terminal
    /// started or forked, wherever it works (whether or not its starter still runs: as
    /// ConsensFlow 3's close, what a terminal started is the terminal's). A host that comes
    /// after this one, should this one be killed, knows by them what the terminals left.
    /// Nothing is ended here. What a terminal that is gone left running is written down no
    /// further: what it starts after that was not seen while the terminal lived.
    ///
    /// What was written down and names nothing any more (its process is gone, and no
    /// running process names it as whoever started or forked it) is forgotten once there
    /// is much of it: nothing can come to name it later.
    pub(super) fn write_down_processes(&self, members: &[i64]) {
        let Some(identities) = self.identities.as_ref() else {
            return;
        };
        if members.is_empty() {
            return;
        }
        // One at a time: the processes are read before the rows, and a row another recorder
        // wrote in between would be taken for one that names nothing and be forgotten.
        let _one_at_a_time = self.recording.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(live) = cf_process::identity::all() else {
            return;
        };
        let member_set: HashSet<i64> = members.iter().copied().collect();
        let leaders_by_member: HashMap<i64, Vec<cf_process::identity::Identity>> = {
            let mut by: HashMap<i64, Vec<cf_process::identity::Identity>> = HashMap::new();
            for known in &self.programs().known {
                if member_set.contains(&known.member_id) {
                    if let Some(its) = known.identity {
                        by.entry(known.member_id).or_default().push(its);
                    }
                }
            }
            by
        };
        let all_leaders: Vec<cf_process::identity::Identity> =
            leaders_by_member.values().flat_map(|list| list.iter().copied()).collect();
        // One session pass across the single OS snapshot for every active leader combined.
        let sessions = cf_process::identity::sessions_from(&live, &all_leaders);
        let live_leader_uniques: HashSet<u64> = all_leaders
            .iter()
            .filter(|leader| cf_process::identity::of(leader.pid).is_some_and(|now| now.unique == leader.unique))
            .map(|leader| leader.unique)
            .collect();

        let mut drops: Vec<(i64, Vec<(u64, u32)>)> = Vec::new();
        let mut inserts: Vec<(i64, cf_ledger::SeenProcess)> = Vec::new();

        for &member_id in members {
            let rows = self.seen_of(member_id, identities);
            let mut seen: Vec<cf_process::identity::Seen> = rows.iter().map(|row| row.seen).collect();
            // What a terminal that runs now starts is known by what was written down for
            // it, and not by what is left of a terminal a host has dealt with: what that
            // one left running, and whatever it starts, stays as it was left. Terminal by
            // terminal: what an earlier terminal's leftover starts is that terminal's.
            let open = open_by_terminal(&rows);
            // With nothing written down for its program, nothing vouches for anything.
            if open.is_empty() {
                continue;
            }
            if seen.len() > FORGET_OVER {
                let matter = cf_process::identity::still_matter(&live, &seen);
                if matter.len() < seen.len() {
                    let gone: Vec<(u64, u32)> =
                        seen.iter().filter(|row| !matter.contains(row)).map(|row| (row.unique, row.version)).collect();
                    drops.push((member_id, gone));
                    seen = matter;
                }
            }
            let mut seen_set: HashSet<cf_process::identity::Seen> = seen.into_iter().collect();
            let mut queue = |theirs: Vec<cf_process::identity::Identity>, terminal: u64| {
                // Written down with the terminal's own program as it was started.
                let task_id = task_of(terminal, &rows, &[]);
                for one in theirs {
                    if one.unique == identities.me {
                        continue;
                    }
                    let key = cf_process::identity::Seen { unique: one.unique, version: one.version };
                    if seen_set.insert(key) {
                        inserts.push((
                            member_id,
                            cf_ledger::SeenProcess {
                                boot: identities.boot.clone(),
                                pid: one.pid,
                                unique: one.unique,
                                version: one.version,
                                closed: cf_ledger::Closed::No,
                                terminal,
                                task_id,
                                left_alone_said: false,
                            },
                        ));
                    }
                }
            };
            let leaders = leaders_by_member.get(&member_id).map(Vec::as_slice).unwrap_or(&[]);
            let lives = |terminal: u64| {
                leaders.iter().any(|leader| leader.unique == terminal && live_leader_uniques.contains(&terminal))
            };
            for leader in leaders.iter().filter(|leader| live_leader_uniques.contains(&leader.unique)) {
                if let Some(in_sess) = sessions.get(&leader.unique) {
                    queue(in_sess.clone(), leader.unique);
                }
            }
            for (terminal, rows) in open.into_iter().filter(|(terminal, _)| lives(*terminal)) {
                let theirs = cf_process::identity::theirs(&live, &rows, Some(identities.me), &|_| true);
                queue(theirs, terminal);
            }
        }

        if drops.is_empty() && inserts.is_empty() {
            return;
        }
        let ledger = self.board.ledger();
        if let Err(err) = ledger.atomic(|| -> Result<(), cf_ledger::LedgerError> {
            for (member_id, gone) in &drops {
                ledger.member_processes_drop(*member_id, &identities.boot, gone)?;
            }
            for (member_id, seen_proc) in &inserts {
                ledger.member_process_seen(*member_id, seen_proc)?;
            }
            Ok(())
        }) {
            tracing::warn!(drops = drops.len(), inserts = inserts.len(), error = %err, "failed to persist seen processes batch");
        }
    }

    /// The members whose agent is in a turn have their terminals' processes written down
    /// every [`WRITE_DOWN_EVERY`]: a turn is when commands are started.
    pub(super) fn write_down_those_in_a_turn(&self) {
        if self.identities.is_none() {
            return;
        }
        {
            let mut last = self.written_down.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if last.elapsed() < WRITE_DOWN_EVERY {
                return;
            }
            *last = Instant::now();
        }
        // A member once, however many of its terminals are in a turn: what is written down is
        // the member's, by terminal.
        let mut in_a_turn: Vec<i64> = self
            .slots()
            .iter()
            .filter(|(_, slot)| slot.live.as_ref().is_some_and(|live| live.telling.in_turn()))
            .map(|(key, _)| key.member)
            .collect();
        in_a_turn.sort_unstable();
        in_a_turn.dedup();
        self.write_down_processes(&in_a_turn);
    }
}

/// Pause one cleanup after it has let go of the programs lock. Its first look
/// uses only the supplied identities and stops before naming or signalling any.
#[cfg(test)]
pub(super) mod selection {
    use cf_process::identity::Identity;
    use std::cell::Cell;

    type Look = Box<dyn FnOnce() -> Vec<Identity>>;
    thread_local! {
        static LOOK: Cell<Option<Look>> = const { Cell::new(None) };
        pub(super) static SELECTED: Cell<Vec<Identity>> = const { Cell::new(Vec::new()) };
    }

    pub(super) fn after_programs() -> Option<Vec<Identity>> {
        LOOK.take().map(|look| look())
    }

    pub(in crate::board) fn observe(
        look: impl FnOnce() -> Vec<Identity> + 'static,
        cleanup: impl FnOnce(),
    ) -> Vec<Identity> {
        LOOK.set(Some(Box::new(look)));
        cleanup();
        assert!(LOOK.take().is_none(), "cleanup never took its programs snapshot");
        SELECTED.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known(of_no_hosts_ending: bool, of_a_hosts_ending: bool, asked: bool, runs: bool) -> Known {
        Known { of_no_hosts_ending, of_a_hosts_ending, asked, runs }
    }

    #[test]
    fn asked_to_end_and_gone_is_said_only_of_what_was_asked_and_is_gone() {
        // Asked, and gone. Whether or not it was still there a look earlier.
        assert_eq!(left_as(&known(true, false, true, false), true), Some(Left::AskedAndGone));
        // Gone before it was asked: it ended by itself, and nothing is said.
        assert_eq!(left_as(&known(true, false, false, false), true), None);
        // Asked, and there still.
        assert_eq!(left_as(&known(true, false, true, true), true), Some(Left::CouldNotBeEnded));
        // Never reached by the asking (the system refused to deliver it), and there still: not
        // said to have been asked (T-82).
        assert_eq!(left_as(&known(true, false, false, true), true), Some(Left::NotReached));
        // A host that only lists asks nothing.
        assert_eq!(left_as(&known(true, false, false, true), false), Some(Left::OnlyListed));
        assert_eq!(left_as(&known(true, false, false, false), false), None);
    }

    #[test]
    fn what_is_left_alone_is_said_while_it_runs_and_never_as_ended() {
        for ends in [true, false] {
            // Written down for a terminal a host itself ended.
            assert_eq!(left_as(&known(false, true, false, true), ends), Some(Left::ByAHostsEnding));
            assert_eq!(left_as(&known(false, true, false, false), ends), None);
            // Never written down: started by something that was, since.
            assert_eq!(left_as(&known(false, false, false, true), ends), Some(Left::NotSeen));
            assert_eq!(left_as(&known(false, false, false, false), ends), None);
        }
    }

    fn by(entries: &[(Left, &[u64])]) -> std::collections::BTreeMap<Left, Vec<u64>> {
        entries.iter().map(|(left, ids)| (*left, ids.to_vec())).collect()
    }

    /// The member's line, each process said as a Gradle daemon is.
    fn line(by: &std::collections::BTreeMap<Left, Vec<u64>>) -> String {
        let said: HashMap<u64, String> = (1..=9).map(|id| (id, format!("java (pid {id})"))).collect();
        let (ended, others) = sentences(by, &said);
        said_line(&ended, &others).unwrap_or_default()
    }

    fn identity(unique: u64, version: u32) -> cf_process::identity::Identity {
        let pid = u32::try_from(unique).unwrap();
        cf_process::identity::Identity { pid, unique, starter: 1, version, forker_version: 0 }
    }

    #[test]
    fn each_sentence_is_short_and_says_whether_it_was_asked_to_end_or_left_alone() {
        for (left, said) in [
            (Left::AskedAndGone, "leftover asked to end, and it is gone: java (pid 1), java (pid 2)"),
            (Left::CouldNotBeEnded, "leftover asked to end, still running: java (pid 1), java (pid 2)"),
            (Left::NotReached, "leftover still running, could not be asked to end: java (pid 1), java (pid 2)"),
            (Left::OnlyListed, "leftover still running, only listed: java (pid 1), java (pid 2)"),
            (Left::ByAHostsEnding, "leftover left alone, still running: java (pid 1), java (pid 2)"),
            (Left::NotSeen, "possible leftover left alone, still running: java (pid 1), java (pid 2)"),
        ] {
            assert_eq!(line(&by(&[(left, &[1, 2])])), said);
        }
    }

    #[test]
    fn a_leftover_is_of_the_task_it_or_its_starter_was_written_down_with_and_of_none_where_they_differ() {
        let row = |unique, version, task_id| SeenRow {
            seen: cf_process::identity::Seen { unique, version },
            closed: cf_ledger::Closed::ByAHost,
            terminal: 1,
            task_id,
            left_alone_said: false,
        };
        let rows = [row(3, 30, Some(83)), row(4, 40, Some(84)), row(5, 50, None)];
        let started_by = |starter, forker_version| {
            [cf_process::identity::Identity { pid: 9, unique: 9, starter, version: 90, forker_version }]
        };
        // Written down itself, whether or not it runs, and whoever started it.
        assert_eq!(task_of(3, &rows, &[]), Some(83));
        assert_eq!(task_of(5, &rows, &[]), None);
        // Not seen itself: by who started it, or by who forked it.
        assert_eq!(task_of(9, &rows, &started_by(3, 0)), Some(83));
        assert_eq!(task_of(9, &rows, &started_by(1, 40)), Some(84));
        assert_eq!(task_of(9, &rows, &started_by(3, 30)), Some(83));
        // The two say different tasks, one says none, or nothing is written down of either.
        assert_eq!(task_of(9, &rows, &started_by(3, 40)), None);
        assert_eq!(task_of(9, &rows, &started_by(3, 50)), None);
        assert_eq!(task_of(9, &rows, &started_by(1, 0)), None);
    }

    #[tokio::test]
    async fn leftover_selection_respects_the_host_and_legacy_rows() {
        use super::super::tests::{make_runtime_with, member_on, project_of};
        use cf_ledger::{Closed, SeenProcess};
        let tmp = tempfile::tempdir().unwrap();
        let clock = Arc::new(cf_base::time::ManualClock::at(1));
        let mut rt = make_runtime_with(tmp.path(), clock, Vec::new());
        let rt = Arc::get_mut(&mut rt).unwrap();
        let project = project_of(rt, tmp.path(), "p");
        let member = member_on(rt, &project, "seat", MemberRole::Worker, "stand", None).id;
        rt.identities = Some(Identities { boot: "test".into(), me: 4, signals: true });
        let live = [identity(1, 1), identity(2, 1), identity(3, 1), identity(4, 1)];
        for (its, terminal, closed) in [
            (live[0], 11, Closed::No),
            (live[1], 0, Closed::No),
            (live[2], 12, Closed::ByAHost),
            (live[3], 13, Closed::No),
        ] {
            let row = SeenProcess {
                boot: "test".into(),
                pid: its.pid,
                unique: its.unique,
                version: its.version,
                closed,
                terminal,
                task_id: None,
                left_alone_said: false,
            };
            rt.board.ledger().member_process_seen(member, &row).unwrap();
        }
        let selected = |rt: &BoardRuntime| {
            selection::observe(
                move || live.to_vec(),
                || {
                    assert!(rt.see_to_what_was_left(member).is_none());
                },
            )
        };
        // With no live terminal a legacy row is still eligible. Neither the host
        // nor a row from a terminal it closed is eligible.
        assert_eq!(selected(rt), live[..2]);
        rt.cfg.leftovers = Leftovers::ListOnly;
        assert!(selected(rt).is_empty());
        rt.cfg.leftovers = Leftovers::End;
        rt.identities.as_mut().unwrap().signals = false;
        assert!(selected(rt).is_empty());
        rt.identities = None;
        assert!(rt.see_to_what_was_left(member).is_none());
    }

    #[test]
    fn what_is_left_alone_is_said_once_while_it_runs_and_what_is_to_be_acted_on_each_time() {
        let versions: HashMap<u64, u32> = HashMap::from([(7, 1), (8, 1), (9, 1)]);
        let version_of = |id: u64| versions.get(&id).copied();
        let mut said = HashSet::new();

        // The first start: a daemon a terminal the board ended left (7), and a command that
        // could not be ended (9). Both are said.
        let mut first = by(&[(Left::CouldNotBeEnded, &[9]), (Left::ByAHostsEnding, &[7])]);
        let newly = unsaid_left_alone(&mut first, &said, version_of);
        assert_eq!(newly, vec![(7, 1)]);
        let first = line(&first);
        assert_eq!(
            first,
            "leftover asked to end, still running: java (pid 9); leftover left alone, still running: java (pid 7)"
        );
        said.extend(newly);

        // The next start, both still running: the daemon is not said again; what could not be
        // ended is, every time.
        let mut again = by(&[(Left::CouldNotBeEnded, &[9]), (Left::ByAHostsEnding, &[7])]);
        assert!(unsaid_left_alone(&mut again, &said, version_of).is_empty());
        assert_eq!(again.keys().copied().collect::<Vec<_>>(), vec![Left::CouldNotBeEnded]);
        let again = line(&again);
        assert_eq!(again, "leftover asked to end, still running: java (pid 9)");

        // A new one beside it (8, never seen while a terminal lived): it alone is said.
        let mut more = by(&[(Left::ByAHostsEnding, &[7]), (Left::NotSeen, &[8])]);
        let newly = unsaid_left_alone(&mut more, &said, version_of);
        assert_eq!(newly, vec![(8, 1)]);
        let more = line(&more);
        assert_eq!(more, "possible leftover left alone, still running: java (pid 8)");
        said.extend(newly);

        // One that became another program since it was said is another process: said again.
        let mut exec = by(&[(Left::ByAHostsEnding, &[7])]);
        assert_eq!(unsaid_left_alone(&mut exec, &said, |_| Some(2)), vec![(7, 2)]);

        // What is to be acted on is never taken out, whatever was said before.
        for acted in [Left::AskedAndGone, Left::CouldNotBeEnded, Left::NotReached, Left::OnlyListed] {
            let mut acted_on = by(&[(acted, &[7, 8])]);
            assert!(unsaid_left_alone(&mut acted_on, &said, version_of).is_empty());
            assert_eq!(acted_on, by(&[(acted, &[7, 8])]), "{acted:?}");
        }
    }

    #[tokio::test]
    async fn what_is_left_alone_is_taken_as_said_once_its_terminal_starts_and_forgotten_once_gone() {
        let tmp = tempfile::tempdir().unwrap();
        let clock = Arc::new(cf_base::time::ManualClock::at(1));
        let rt = super::super::tests::make_runtime_with(tmp.path(), clock, Vec::new());
        let left_alone = |unique, version| LeftAlone::of(identity(unique, version));
        let live = [identity(7, 1), identity(9, 1)];
        let gradle = || by(&[(Left::CouldNotBeEnded, &[9]), (Left::ByAHostsEnding, &[7])]);

        // A start that did not go ahead (the member could not be started after all) takes
        // nothing as said: the next one says it.
        let mut first = gradle();
        assert_eq!(rt.left_alone_unsaid_of(1, &mut first, &live), vec![(7, 1)]);
        let mut second = gradle();
        assert_eq!(rt.left_alone_unsaid_of(1, &mut second, &live), vec![(7, 1)]);

        // Its terminal started: said, and not again while it runs.
        rt.left_alone_said(1, &[left_alone(7, 1)]);
        let mut third = gradle();
        assert!(rt.left_alone_unsaid_of(1, &mut third, &live).is_empty());
        assert_eq!(third, by(&[(Left::CouldNotBeEnded, &[9])]));
        // Another member's line is its own.
        let mut theirs = gradle();
        assert_eq!(rt.left_alone_unsaid_of(2, &mut theirs, &live), vec![(7, 1)]);

        // A terminal that ended before it got as far as idle: said again by the start after it.
        rt.left_alone_unsaid(1, &[left_alone(7, 1)]);
        let mut fourth = gradle();
        assert_eq!(rt.left_alone_unsaid_of(1, &mut fourth, &live), vec![(7, 1)]);
        rt.left_alone_said(1, &[left_alone(7, 1)]);

        // A new one beside it is said, the old one not again.
        let live = [identity(7, 1), identity(8, 1), identity(9, 1)];
        let mut fifth = by(&[(Left::ByAHostsEnding, &[7]), (Left::NotSeen, &[8])]);
        assert_eq!(rt.left_alone_unsaid_of(1, &mut fifth, &live), vec![(8, 1)]);
        assert_eq!(fifth, by(&[(Left::NotSeen, &[8])]));
        rt.left_alone_said(1, &[left_alone(8, 1)]);

        // Gone: forgotten, the rest kept; and nothing at all once nothing of it runs.
        let mut sixth = by(&[(Left::NotSeen, &[8])]);
        assert!(rt.left_alone_unsaid_of(1, &mut sixth, &[identity(8, 1)]).is_empty());
        assert_eq!(rt.left_alone_said_map().get(&1), Some(&HashSet::from([(8, 1)])));
        let mut seventh = by(&[]);
        assert!(rt.left_alone_unsaid_of(1, &mut seventh, &[identity(9, 1)]).is_empty());
        assert!(rt.left_alone_said_map().get(&1).is_none());
    }
}
