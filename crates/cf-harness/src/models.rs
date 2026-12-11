//! How each harness's model list is read: what is started, what is written to it, and what its
//! answers mean, as ConsensFlow 3 reads them (its readers' parsers and their recorded answers).
//! The adapters stay pure: a read is a conversation described here, and run by the host through
//! `cf-process` (`cf_process::Program::converse`), with one bound for the whole of it.
//!
//! A read is an [`Exchange`]: lines to write as the program starts, then each line the program
//! writes, and the passing of time with none (a read that asks again until its answer stands
//! still), until it is done or the program ends. What it was told then makes the listing, or
//! says why there is none. A list read before is never put in a failed read's place.
//!
//! The host calls [`Exchange::listing`] however the read ends: once the exchange is done, once
//! the program ends by itself, and once the bound runs out (the program then ended by the host,
//! [`Ended::by_itself`] false). An exchange knows which by whether it said it was done.

use std::path::PathBuf;

use cf_proto::models::{ModelListing, IT_SAID, LISTING_TIMEOUT_MS};

/// What an exchange wants next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Write these lines to the program's input, each followed by a line end.
    Write(Vec<String>),
    /// Nothing to write: go on reading.
    Read,
    /// It has what it needs: the read is over, and the program is ended.
    Done,
}

/// How the program's run ended, for the listing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Ended {
    /// When the read was made, in milliseconds since the epoch.
    pub at: i64,
    /// Its exit code, where it ended by itself before the exchange was done.
    pub code: Option<i32>,
    /// The last of what it wrote to its error stream (at most 4 KiB).
    pub stderr: String,
    /// The program ended by itself, before the exchange said it was done.
    pub by_itself: bool,
    /// The contents of [`ModelRead::post_read_files`], in the same order (`None` if unreadable).
    pub post_read: Vec<Option<String>>,
}

/// Why a conversation that was not done gave no list, in ConsensFlow 3's words: `what` (the
/// program, as a failure names it) ended before it answered, or the host gave up on it at the
/// bound.
pub(crate) fn unanswered(what: &str, ended: &Ended) -> String {
    if ended.by_itself {
        format!("{what} ended before it answered")
    } else {
        format!("{what} did not answer within {} s", LISTING_TIMEOUT_MS / 1000)
    }
}

/// The most lines of a program's own words that are told: the last ones.
const TAIL_LINES: usize = 4;
/// The most characters they take: their end, `…` first where the front was cut.
const TAIL_CHARS: usize = 600;

/// `reason` as it is told: where it carries a program's own words after [`IT_SAID`], only their
/// tail, the last [`TAIL_LINES`] lines that are neither blank nor a stack frame (`at …`), joined
/// with `\n` and held to [`TAIL_CHARS`] characters; with nothing left of them, the words before
/// the mark alone. A reason with no mark is told as it is. Told twice, it is the same.
pub(crate) fn told(reason: &str) -> String {
    let Some((own, program)) = reason.split_once(IT_SAID) else {
        return reason.to_owned();
    };
    let lines: Vec<&str> =
        program.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with("at ")).collect();
    let tail = lines[lines.len().saturating_sub(TAIL_LINES)..].join("\n");
    if tail.is_empty() {
        return own.to_owned();
    }
    let chars = tail.chars().count();
    let tail = if chars > TAIL_CHARS {
        let (cut, _) = tail.char_indices().nth(chars - (TAIL_CHARS - 1)).unwrap_or_default();
        format!("…{}", &tail[cut..])
    } else {
        tail
    };
    format!("{own}{IT_SAID}{tail}")
}

/// One conversation with a harness about its models.
pub trait Exchange: Send {
    /// The lines written as the program starts.
    fn start(&mut self) -> Vec<String> {
        Vec::new()
    }
    /// A line the program wrote to its output. `at_ms` is the time since it started.
    ///
    /// # Errors
    /// Why the read failed, when this line says so (a refusal).
    fn line(&mut self, line: &str, at_ms: u64) -> Result<Step, String>;
    /// No line came for a while. `at_ms` is the time since it started.
    ///
    /// # Errors
    /// Why the read failed, when the passing of time says so.
    fn tick(&mut self, _at_ms: u64) -> Result<Step, String> {
        Ok(Step::Read)
    }
    /// The listing, from what the exchange was told, once it is done or the program ended.
    ///
    /// # Errors
    /// Why there is none, in words a picker shows.
    fn listing(self: Box<Self>, ended: &Ended) -> Result<ModelListing, String>;
}

/// Where a read is made: what an adapter may need to know of the host's computer (`ARCH-13`).
#[derive(Debug, Clone, Copy)]
pub struct ReadPlace<'a> {
    /// ConsensFlow 4's own folder, for a read that needs a folder of its own.
    pub home: &'a std::path::Path,
    /// Pure host environment view (for harness-owned cache/config folders such as Codex's).
    pub env: Option<crate::HostEnv<'a>>,
    /// The person asked to read anew (Refresh).
    pub refresh: bool,
}

/// A harness's model read: the program, what is added for it, and the exchange.
pub struct ModelRead {
    /// The harness's own program, found where programs are.
    pub program: String,
    pub args: Vec<String>,
    /// Added to the host's environment for this run.
    pub env: Vec<(String, String)>,
    /// Where it runs; the host's own folder when none.
    pub cwd: Option<PathBuf>,
    /// Directories to ensure exist before starting the read (e.g. Claude's isolated config folder).
    pub pre_dirs: Vec<PathBuf>,
    /// Optional commands of the same program run before the main read (e.g. Pi's Refresh `update --models`),
    /// each with its own timeout in milliseconds.
    pub pre_steps: Vec<(Vec<String>, u64)>,
    /// Files read after the run whose contents reach [`Ended::post_read`] (e.g. Codex's `models_cache.json`).
    pub post_read_files: Vec<PathBuf>,
    /// The bound on the whole read, in milliseconds.
    pub bound_ms: u64,
    /// How the list is read, as the person could run it.
    pub how: &'static str,
    pub exchange: Box<dyn Exchange>,
}

impl std::fmt::Debug for ModelRead {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelRead")
            .field("program", &self.program)
            .field("args", &self.args)
            .field("env", &self.env)
            .field("cwd", &self.cwd)
            .field("how", &self.how)
            .finish_non_exhaustive()
    }
}

/// An exchange that writes nothing and keeps every line, for a program that prints its list and
/// ends (`agy models`, `devin models list`): the listing is `parse` of the whole of what it
/// printed, or the program's own words where it ended with a failure.
pub struct Whole {
    printed: String,
    limit: usize,
    parse: fn(&str, i64) -> Result<ModelListing, String>,
    how: &'static str,
}

impl Whole {
    /// Keeps at most `limit` bytes of what is printed.
    pub fn new(limit: usize, how: &'static str, parse: fn(&str, i64) -> Result<ModelListing, String>) -> Self {
        Self { printed: String::new(), limit, parse, how }
    }
}

impl Exchange for Whole {
    fn line(&mut self, line: &str, _at_ms: u64) -> Result<Step, String> {
        if self.printed.len() + line.len() + 1 > self.limit {
            return Err(format!("{} printed more than {} bytes", self.how, self.limit));
        }
        self.printed.push_str(line);
        self.printed.push('\n');
        Ok(Step::Read)
    }

    fn listing(self: Box<Self>, ended: &Ended) -> Result<ModelListing, String> {
        match ended.code {
            // It said why itself: on its error stream, or where it prints its list.
            Some(code) if code != 0 => {
                let said = if ended.stderr.trim().is_empty() { self.printed.trim() } else { ended.stderr.trim() };
                let said = said.strip_prefix("Error: ").unwrap_or(said);
                Err(if said.is_empty() {
                    format!("{} ended with exit {code}", self.how)
                } else {
                    format!("{}: {said}", self.how)
                })
            }
            // Ended by the host at the bound: what it printed may be half a list.
            None if !ended.by_itself => Err(unanswered(self.how, ended)),
            _ => (self.parse)(&self.printed, ended.at),
        }
    }
}

/// For the adapters' tests: an exchange driven as the host drives one.
#[cfg(test)]
pub(crate) mod testing {
    use super::{Exchange, Step};

    /// What a host did with an exchange: each line it wrote, and whether it was told the
    /// exchange is done.
    #[derive(Debug, Default)]
    pub(crate) struct Talk {
        pub written: Vec<String>,
        pub done: bool,
    }

    /// `exchange` driven as the host drives it with no time passing: its start, then each of
    /// `lines` the program writes, until it is done. A refusal comes back as it came.
    pub(crate) fn talk(exchange: &mut dyn Exchange, lines: &[String]) -> Result<Talk, String> {
        let mut talk = Talk { written: exchange.start(), done: false };
        for line in lines {
            match exchange.line(line, 0)? {
                Step::Write(more) => talk.written.extend(more),
                Step::Read => {}
                Step::Done => {
                    talk.done = true;
                    break;
                }
            }
        }
        Ok(talk)
    }

    /// The lines `talk` wrote, each read as JSON.
    pub(crate) fn sent(talk: &Talk) -> Vec<serde_json::Value> {
        talk.written.iter().map(|line| serde_json::from_str(line).unwrap()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(text: &str, at: i64) -> Result<ModelListing, String> {
        if text.trim().is_empty() {
            return Err("it lists no model".to_owned());
        }
        Ok(ModelListing::read(text.lines().map(|line| cf_proto::ModelChoice::new(line, line)).collect(), at, "a test"))
    }

    #[test]
    fn a_whole_answer_is_parsed_once_the_program_ends_and_a_failure_says_its_own_words() {
        let mut whole = Box::new(Whole::new(64, "lister", listed));
        assert_eq!(whole.line("a", 1), Ok(Step::Read));
        assert_eq!(whole.line("b", 2), Ok(Step::Read));
        let listing = whole.listing(&Ended { at: 9, code: Some(0), by_itself: true, ..Ended::default() }).unwrap();
        assert_eq!(listing.models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(listing.read_at, Some(9));
        // Ended with a failure: its own words, from its error stream, or else what it printed.
        let refused = Box::new(Whole::new(64, "lister", listed));
        let ended = Ended { code: Some(1), stderr: "Error: Please sign in\n".to_owned(), ..Ended::default() };
        assert_eq!(refused.listing(&ended).unwrap_err(), "lister: Please sign in");
        let mut printed = Box::new(Whole::new(64, "lister", listed));
        printed.line("Not logged in.", 0).unwrap();
        assert_eq!(
            printed.listing(&Ended { code: Some(2), ..Ended::default() }).unwrap_err(),
            "lister: Not logged in."
        );
        let silent = Box::new(Whole::new(64, "lister", listed));
        assert_eq!(
            silent.listing(&Ended { code: Some(3), ..Ended::default() }).unwrap_err(),
            "lister ended with exit 3"
        );
        // More than it may print is no list.
        let mut long = Box::new(Whole::new(4, "lister", listed));
        assert!(long.line("abcdef", 0).is_err());
    }

    #[test]
    fn a_whole_answer_cut_short_by_the_bound_is_no_list() {
        // The host ended it at the bound: what it printed may be half a list.
        let mut cut = Box::new(Whole::new(64, "lister", listed));
        cut.line("a", 1).unwrap();
        assert_eq!(cut.listing(&Ended::default()).unwrap_err(), "lister did not answer within 30 s");
    }

    /// A program's words after [`IT_SAID`] are told as their plain tail, never screened: a token
    /// among them is told as it is (`BFR-09`).
    #[test]
    fn a_programs_words_are_told_as_their_last_lines_with_no_frame_held_to_their_end() {
        let head = "pi --mode rpc ended before it answered (exit 1)";
        let tell = |words: &str| told(&format!("{head}{IT_SAID}{words}"));
        // No mark: as it is. Nothing said, or only frames and blanks: the head alone.
        assert_eq!(told("Codex could not be started: no such file"), "Codex could not be started: no such file");
        assert_eq!(tell(""), head);
        assert_eq!(tell("\n  \n    at load (native)\n"), head);
        // A stack: its frames left out, the lines that are none kept.
        let stack = "TypeError: boom\n    at load (/x/index.js:1:2)\n    at async Promise.all (index 0)\nnode v22";
        assert_eq!(tell(stack), format!("{head}{IT_SAID}TypeError: boom\nnode v22"));
        // More than four lines: the last four.
        assert_eq!(tell("l1\nl2\n\nl3\nl4\nl5\nl6"), format!("{head}{IT_SAID}l3\nl4\nl5\nl6"));
        // What looked like a credential is told as it is.
        let said =
            "Error: 401 for api_key = sk-live-51HfFzKQ2vX9wT8pL3mN\nrequest_id=019a7c2e-4b1d-7f3a-9c8e-2d5f6a1b3c4e";
        assert_eq!(tell(said), format!("{head}{IT_SAID}{said}"));
        // Past 600 characters: its end, cut between characters, `…` first, 600 in all.
        let long = format!("{}\n{}", "é".repeat(400), "ü".repeat(400));
        let told_long = tell(&long);
        let tail = told_long.strip_prefix(&format!("{head}{IT_SAID}")).unwrap();
        assert_eq!(tail.chars().count(), TAIL_CHARS, "{tail}");
        assert!(tail.starts_with('…') && tail.ends_with(&"ü".repeat(400)), "{tail}");
        // Told twice, it is the same.
        assert_eq!(told(&told_long), told_long);
        assert_eq!(told(&tell(stack)), tell(stack));
    }

    #[test]
    fn a_conversation_with_no_answer_says_whether_it_ended_or_was_given_up_on() {
        let ended = Ended { by_itself: true, code: Some(1), ..Ended::default() };
        assert_eq!(unanswered("claude -p", &ended), "claude -p ended before it answered");
        assert_eq!(unanswered("claude -p", &Ended::default()), "claude -p did not answer within 30 s");
    }
}
