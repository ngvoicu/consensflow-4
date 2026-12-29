use std::collections::BTreeMap;

use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine;
use cf_proto::{BlockedKind, Osc7501Record, ProgramState};

pub const OSC_7501_QUERY_REPLY_BODY: &str = "?:states=idle,working,done,blocked,error:kinds=permission,question,auth";

const MAX_OSC_PAYLOAD: usize = 8192;
/// How much more of a sequence that is longer than that is passed over while its end is
/// looked for. A status report with a long line of text is longer: its state must not be
/// lost with its text, or the member would be shown at work for good.
const MAX_OSC_PASSED_OVER: usize = 1 << 20;
const MAX_CSI_PAYLOAD: usize = 64;
const MAX_MSG_LEN: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Osc7501State {
    Record(Osc7501Record),
    Clear { id: Option<String> },
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ProgramStatusTable {
    root: Option<Osc7501Record>,
    subs: BTreeMap<String, Osc7501Record>,
    /// The last wait for the person its root reported (`Osc7501Record::blocked_seq`). Never set
    /// back, by a clear either: a wait after it is always told from it.
    blocked_seq: u64,
    /// Monotonic counter incremented whenever root enters `Idle`/`Done`/`Error` (or clears),
    /// preserving turn-end boundaries even when `Done` and the next `Working` arrive in one PTY
    /// read batch (`T-1825`).
    prompt_epoch: u64,
}

impl ProgramStatusTable {
    /// Takes a report in, and says whether what the terminal reports changed. A root report that
    /// waits for the person is said to be of the wait it shows still (the same prompt, its
    /// progress aside), or of the next.
    pub fn apply(&mut self, update: Osc7501State) -> bool {
        match update {
            Osc7501State::Clear { id: None } => {
                if self.root.is_some() {
                    self.prompt_epoch = self.prompt_epoch.wrapping_add(1);
                }
                let changed = self.root.is_some() || !self.subs.is_empty();
                self.root = None;
                self.subs.clear();
                changed
            }
            Osc7501State::Clear { id: Some(id) } => self.subs.remove(&id).is_some(),
            Osc7501State::Record(mut rec) => match rec.id.clone() {
                None => {
                    let prev_state = self.root.as_ref().map(|root| root.state);
                    if matches!(rec.state, ProgramState::Idle | ProgramState::Done | ProgramState::Error)
                        && prev_state != Some(rec.state)
                    {
                        self.prompt_epoch = self.prompt_epoch.wrapping_add(1);
                    }
                    rec.blocked_seq = self.wait_of(&rec);
                    let changed = self.root.as_ref().is_none_or(|root| !root.same_report(&rec));
                    self.root = Some(rec);
                    changed
                }
                Some(id) => {
                    rec.blocked_seq = None;
                    let changed = self.subs.get(&id) != Some(&rec);
                    self.subs.insert(id, rec);
                    changed
                }
            },
        }
    }

    /// Which wait a root report is of: none when it does not wait; the root's own when that waits
    /// on the same prompt; else the next.
    fn wait_of(&mut self, rec: &Osc7501Record) -> Option<u64> {
        if rec.state != ProgramState::Blocked {
            return None;
        }
        let same_prompt = self
            .root
            .as_ref()
            .filter(|root| root.state == ProgramState::Blocked && (root.kind, &root.msg) == (rec.kind, &rec.msg));
        if let Some(seq) = same_prompt.and_then(|root| root.blocked_seq) {
            return Some(seq);
        }
        self.blocked_seq += 1;
        Some(self.blocked_seq)
    }

    pub fn root(&self) -> Option<Osc7501Record> {
        self.root.clone()
    }

    pub fn subs(&self) -> Vec<Osc7501Record> {
        self.subs.values().cloned().collect()
    }

    pub fn prompt_epoch(&self) -> u64 {
        self.prompt_epoch
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ScanOutcome {
    /// The host's answers to the queries seen, in the order asked: the host answers every
    /// query itself, attached window or not (a window answers none).
    pub replies: Vec<Vec<u8>>,
    pub status_updates: Vec<Osc7501State>,
    pub osc7501_queries_seen: u32,
    pub da1_queries_seen: u32,
    pub dsr_queries_seen: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Terminator {
    Bel,
    St,
}

impl Terminator {
    fn as_bytes(self) -> &'static [u8] {
        match self {
            Self::Bel => b"\x07",
            Self::St => b"\x1b\\",
        }
    }
}

#[derive(Debug, Clone)]
enum ParserState {
    Ground,
    Esc,
    Osc(Vec<u8>),
    OscEsc(Vec<u8>),
    /// A sequence longer than is kept: its beginning, and how much of it was passed over.
    OscCut(Vec<u8>, usize),
    OscCutEsc(Vec<u8>),
    Csi(Vec<u8>),
}

#[derive(Debug)]
pub struct QueryScanner {
    state: ParserState,
    synchronized_output: bool,
}

impl Default for QueryScanner {
    fn default() -> Self {
        Self::new()
    }
}

impl QueryScanner {
    pub fn new() -> Self {
        Self { state: ParserState::Ground, synchronized_output: false }
    }

    pub fn feed(&mut self, bytes: &[u8]) -> ScanOutcome {
        self.feed_with_cursor(bytes, |_| (1, 1))
    }

    /// Scans `bytes` for terminal queries and OSC 7501 status updates, calling `cursor_at(offset)`
    /// to obtain the real 1-based `(row, col)` whenever a DSR (`\x1b[6n`) query is encountered
    /// instead of hardcoding `\x1b[1;1R` (`ARCH-26`).
    pub fn feed_with_cursor(&mut self, bytes: &[u8], mut cursor_at: impl FnMut(usize) -> (u16, u16)) -> ScanOutcome {
        let mut outcome = ScanOutcome::default();
        for (idx, &b) in bytes.iter().enumerate() {
            let next = match std::mem::replace(&mut self.state, ParserState::Ground) {
                ParserState::Ground => {
                    if b == 0x1b {
                        ParserState::Esc
                    } else {
                        ParserState::Ground
                    }
                }
                ParserState::Esc => match b {
                    b']' => ParserState::Osc(Vec::new()),
                    b'[' => ParserState::Csi(Vec::new()),
                    b'c' => {
                        self.synchronized_output = false;
                        ParserState::Ground
                    }
                    0x1b => ParserState::Esc,
                    _ => ParserState::Ground,
                },
                ParserState::Osc(mut buf) => match b {
                    0x07 => {
                        handle_osc(&buf, false, Terminator::Bel, &mut outcome);
                        ParserState::Ground
                    }
                    0x1b => ParserState::OscEsc(buf),
                    _ => {
                        if buf.len() < MAX_OSC_PAYLOAD {
                            buf.push(b);
                            ParserState::Osc(buf)
                        } else {
                            // Longer than is kept: what there is of it is kept, and its
                            // end is looked for. A report's state stands at its beginning.
                            ParserState::OscCut(buf, 1)
                        }
                    }
                },
                ParserState::OscCut(buf, over) => match b {
                    0x07 => {
                        handle_osc(&buf, true, Terminator::Bel, &mut outcome);
                        ParserState::Ground
                    }
                    0x1b => ParserState::OscCutEsc(buf),
                    _ if over < MAX_OSC_PASSED_OVER => ParserState::OscCut(buf, over + 1),
                    // No end in sight: not a report.
                    _ => ParserState::Ground,
                },
                ParserState::OscCutEsc(buf) => match b {
                    b'\\' => {
                        handle_osc(&buf, true, Terminator::St, &mut outcome);
                        ParserState::Ground
                    }
                    b']' => ParserState::Osc(Vec::new()),
                    b'[' => ParserState::Csi(Vec::new()),
                    0x1b => ParserState::Esc,
                    _ => ParserState::Ground,
                },
                ParserState::OscEsc(buf) => match b {
                    b'\\' => {
                        handle_osc(&buf, false, Terminator::St, &mut outcome);
                        ParserState::Ground
                    }
                    b']' => ParserState::Osc(Vec::new()),
                    b'[' => ParserState::Csi(Vec::new()),
                    0x1b => ParserState::Esc,
                    _ => ParserState::Ground,
                },
                ParserState::Csi(mut buf) => {
                    if (0x40..=0x7e).contains(&b) {
                        handle_csi(&buf, b, &mut outcome, &mut self.synchronized_output, || cursor_at(idx));
                        ParserState::Ground
                    } else if b == 0x1b {
                        ParserState::Esc
                    } else if buf.len() < MAX_CSI_PAYLOAD {
                        buf.push(b);
                        ParserState::Csi(buf)
                    } else {
                        ParserState::Ground
                    }
                }
            };
            self.state = next;
        }
        outcome
    }
}

/// `cut` says the sequence was longer than is kept, and `payload` is its beginning.
fn handle_osc(payload: &[u8], cut: bool, term: Terminator, out: &mut ScanOutcome) {
    // A beginning may end in the middle of a character.
    let text = match std::str::from_utf8(payload) {
        Ok(text) => text,
        Err(bad) if cut => std::str::from_utf8(&payload[..bad.valid_up_to()]).unwrap_or(""),
        Err(_) => return,
    };
    let Some((code, body)) = text.split_once(';') else {
        return;
    };
    match code {
        "7501" => {
            if body == "?" {
                out.osc7501_queries_seen += 1;
                let mut reply = Vec::with_capacity(8 + OSC_7501_QUERY_REPLY_BODY.len() + 2);
                reply.extend_from_slice(b"\x1b]7501;");
                reply.extend_from_slice(OSC_7501_QUERY_REPLY_BODY.as_bytes());
                reply.extend_from_slice(term.as_bytes());
                out.replies.push(reply);
            } else if let Some(update) = parse_osc7501(body, cut) {
                out.status_updates.push(update);
            }
        }
        "10" if body == "?" => {
            let mut reply = b"\x1b]10;rgb:fafa/fafa/fafa".to_vec();
            reply.extend_from_slice(term.as_bytes());
            out.replies.push(reply);
        }
        "11" if body == "?" => {
            let mut reply = b"\x1b]11;rgb:0909/0909/0b0b".to_vec();
            reply.extend_from_slice(term.as_bytes());
            out.replies.push(reply);
        }
        _ => {}
    }
}

fn handle_csi(
    params: &[u8],
    final_byte: u8,
    out: &mut ScanOutcome,
    synchronized_output: &mut bool,
    cursor: impl FnOnce() -> (u16, u16),
) {
    match (params, final_byte) {
        (b"6", b'n') => {
            out.dsr_queries_seen += 1;
            let (row, col) = cursor();
            let reply = format!("\x1b[{};{}R", row.max(1), col.max(1)).into_bytes();
            out.replies.push(reply);
        }
        (b"" | b"0", b'c') => {
            out.da1_queries_seen += 1;
            let reply = b"\x1b[?62;c".to_vec();
            out.replies.push(reply);
        }
        (b">" | b">0", b'c') => {
            let reply = b"\x1b[>0;0;0c".to_vec();
            out.replies.push(reply);
        }
        (b"?2026$", b'p') => {
            let reply: &[u8] = if *synchronized_output { b"\x1b[?2026;1$y" } else { b"\x1b[?2026;2$y" };
            out.replies.push(reply.to_vec());
        }
        (_, b'h' | b'l') => {
            if let Some(rest) = params.strip_prefix(b"?") {
                if !rest.is_empty() && rest.iter().all(|c| c.is_ascii_digit() || *c == b';') {
                    for part in rest.split(|c| *c == b';') {
                        if part == b"2026" {
                            *synchronized_output = final_byte == b'h';
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

/// A status report's body. With `cut`, the body is the beginning of one that was longer
/// than is kept: its last part is not whole. A line of text there is taken as far as it
/// goes and said to be cut; anything else that is cut is left out.
fn parse_osc7501(body: &str, cut: bool) -> Option<Osc7501State> {
    let mut state_raw: Option<&str> = None;
    let mut kind: Option<BlockedKind> = None;
    let mut app: Option<String> = None;
    let mut id: Option<String> = None;
    let mut progress: Option<u8> = None;
    let mut msg: Option<String> = None;

    let parts: Vec<&str> = body.split(':').collect();
    let last = parts.len().saturating_sub(1);
    for (at, part) in parts.into_iter().enumerate() {
        let Some((k, v)) = part.split_once('=') else {
            continue;
        };
        if v.is_empty() || v.bytes().any(|b| b < 0x20 || b == 0x7f) {
            continue;
        }
        let part_is_cut = cut && at == last;
        if part_is_cut && k != "msg" {
            continue;
        }
        match k {
            "state" => state_raw = Some(v),
            "kind" => {
                kind = match v {
                    "permission" => Some(BlockedKind::Permission),
                    "question" => Some(BlockedKind::Question),
                    "auth" => Some(BlockedKind::Auth),
                    _ => None,
                };
            }
            "app" => app = Some(v.to_owned()),
            "id" => id = Some(v.to_owned()),
            "progress" => {
                if let Ok(pct) = v.parse::<u8>() {
                    progress = Some(pct.min(100));
                }
            }
            "msg" => msg = decode_msg(v, part_is_cut),
            _ => {}
        }
    }

    match state_raw? {
        "clear" => Some(Osc7501State::Clear { id }),
        other => {
            let state = match other {
                "idle" => ProgramState::Idle,
                "working" => ProgramState::Working,
                "done" => ProgramState::Done,
                "blocked" => ProgramState::Blocked,
                "error" => ProgramState::Error,
                _ => return None,
            };
            Some(Osc7501State::Record(Osc7501Record { state, kind, app, id, progress, msg, blocked_seq: None }))
        }
    }
}

/// A report's line of text: one line, with nothing in it a terminal would act on, and not
/// longer than is kept. One that was longer, or whose report was cut, ends in "…": whoever
/// passes it on can say it is not all of it.
fn decode_msg(raw: &str, cut: bool) -> Option<String> {
    // What is encoded comes four characters at a time: a cut one is taken up to the last
    // whole four.
    let raw = if cut { &raw[..raw.len() - raw.len() % 4] } else { raw };
    let bytes = STANDARD
        .decode(raw)
        .or_else(|_| STANDARD_NO_PAD.decode(raw))
        .or_else(|_| URL_SAFE.decode(raw))
        .or_else(|_| URL_SAFE_NO_PAD.decode(raw))
        .ok()?;
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        // A cut one may end in the middle of a character.
        Err(bad) if cut => {
            let whole = bad.utf8_error().valid_up_to();
            String::from_utf8_lossy(&bad.as_bytes()[..whole]).into_owned()
        }
        Err(_) => return None,
    };
    // One line: where a line ended, a space stands, so that its words stay apart.
    let mut one_line =
        text.chars().map(|c| if matches!(c, '\n' | '\r' | '\t') { ' ' } else { c }).filter(|c| !c.is_control());
    let mut cleaned: String = one_line.by_ref().take(MAX_MSG_LEN).collect();
    if cleaned.trim().is_empty() {
        return None;
    }
    if cut || one_line.next().is_some() {
        cleaned.push('…');
    }
    Some(cleaned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_with_a_long_line_of_text_is_still_a_report() {
        // A harness that puts the agent's whole reply into its report that the turn ended.
        // Dropped for its length, the member was shown at work for good: no reminder, no
        // note, and everything written to it held for "it is working".
        use base64::engine::general_purpose::STANDARD;
        use base64::Engine as _;
        for (chars, cut) in [(500, false), (1024, false), (1025, true), (3000, true), (7000, true), (200_000, true)] {
            let reply: String = "I wrote the file. ".chars().cycle().take(chars).collect();
            let report = format!("\x1b]7501;state=done:app=agy:msg={}\x07", STANDARD.encode(&reply));
            let mut scanner = QueryScanner::new();
            let out = scanner.feed(report.as_bytes());
            let [Osc7501State::Record(record)] = out.status_updates.as_slice() else {
                panic!("{chars} characters: {:?}", out.status_updates);
            };
            assert_eq!(record.state, ProgramState::Done, "{chars}");
            assert_eq!(record.app.as_deref(), Some("agy"), "{chars}");
            let msg = record.msg.as_deref().expect("its line of text");
            assert!(msg.starts_with("I wrote the file. I wrote"), "{chars}: {msg}");
            // Said to be cut when it is, and only then.
            assert_eq!(msg.ends_with('…'), cut, "{chars}: {} characters kept", msg.chars().count());
            assert!(msg.chars().count() <= MAX_MSG_LEN + 1, "{chars}");
            // What follows the report is read as before.
            let next = scanner.feed(b"\x1b]7501;state=working:app=agy\x1b\\");
            assert_eq!(next.status_updates.len(), 1, "{chars}");
        }
        // Cut in the middle of a character, or in a part that is no text: the state stands.
        let reply = "é".repeat(6000);
        let out =
            QueryScanner::new().feed(format!("\x1b]7501;state=done:msg={}\x07", STANDARD.encode(&reply)).as_bytes());
        let [Osc7501State::Record(record)] = out.status_updates.as_slice() else { panic!("{:?}", out.status_updates) };
        assert!(record.msg.as_deref().is_some_and(|msg| msg.starts_with("ééé") && msg.ends_with('…')));
        let long_app = "a".repeat(9000);
        let out = QueryScanner::new().feed(format!("\x1b]7501;state=done:app={long_app}\x07").as_bytes());
        let [Osc7501State::Record(record)] = out.status_updates.as_slice() else { panic!("{:?}", out.status_updates) };
        assert_eq!((record.state, record.app.as_deref()), (ProgramState::Done, None));
        // A line that ends lines keeps its words apart.
        let out = QueryScanner::new()
            .feed(format!("\x1b]7501;state=done:msg={}\x07", STANDARD.encode("one\ntwo\r\nthree")).as_bytes());
        let [Osc7501State::Record(record)] = out.status_updates.as_slice() else { panic!("{:?}", out.status_updates) };
        assert_eq!(record.msg.as_deref(), Some("one two  three"));
        // A sequence with no end is no report, and what follows it is read again.
        let mut scanner = QueryScanner::new();
        let mut endless = b"\x1b]7501;state=done:msg=".to_vec();
        endless.extend(std::iter::repeat_n(b'A', MAX_OSC_PAYLOAD + MAX_OSC_PASSED_OVER + 10));
        assert!(scanner.feed(&endless).status_updates.is_empty());
        assert_eq!(scanner.feed(b"\x1b]7501;state=idle\x07").status_updates.len(), 1);
    }

    #[test]
    fn answers_osc7501_probe_strictly_before_da1_in_single_write() {
        let mut scanner = QueryScanner::new();
        let probe_and_da1 = b"\x1b]7501;?\x07\x1b[c";
        let out = scanner.feed(probe_and_da1);

        assert_eq!(out.osc7501_queries_seen, 1);
        assert_eq!(out.da1_queries_seen, 1);
        assert_eq!(out.replies.len(), 2);
        assert_eq!(out.replies[0], format!("\x1b]7501;{OSC_7501_QUERY_REPLY_BODY}\x07").into_bytes());
        assert!(out.replies[0].starts_with(b"\x1b]7501;?:"));
        assert_eq!(out.replies[1], b"\x1b[?62;c");
    }

    #[test]
    fn preserves_st_terminator_and_handles_split_chunks() {
        let mut scanner = QueryScanner::new();
        let p1 = scanner.feed(b"\x1b]75");
        assert!(p1.replies.is_empty());
        let p2 = scanner.feed(b"01;?\x1b");
        assert!(p2.replies.is_empty());
        let p3 = scanner.feed(b"\\");
        assert_eq!(p3.osc7501_queries_seen, 1);
        assert_eq!(p3.replies[0], format!("\x1b]7501;{OSC_7501_QUERY_REPLY_BODY}\x1b\\").into_bytes());
    }

    #[test]
    fn parses_all_rev04_fields_and_hierarchical_clear() {
        let mut scanner = QueryScanner::new();
        let mut table = ProgramStatusTable::default();
        let msg_b64 = STANDARD.encode("Approve git push?");
        let seq = format!(
            "\x1b]7501;state=working:app=claude-code:progress=40\x07\
             \x1b]7501;state=blocked:kind=permission:app=claude-code:id=sub-1:msg={msg_b64}\x1b\\"
        );
        let out = scanner.feed(seq.as_bytes());
        assert_eq!(out.status_updates.len(), 2);
        for upd in out.status_updates {
            assert!(table.apply(upd));
        }

        let root = table.root().unwrap();
        assert_eq!(root.state, ProgramState::Working);
        assert_eq!(root.app.as_deref(), Some("claude-code"));
        assert_eq!(root.progress, Some(40));

        let subs = table.subs();
        assert_eq!(subs.len(), 1);
        assert_eq!(subs[0].state, ProgramState::Blocked);
        assert_eq!(subs[0].kind, Some(BlockedKind::Permission));
        assert_eq!(subs[0].id.as_deref(), Some("sub-1"));
        assert_eq!(subs[0].msg.as_deref(), Some("Approve git push?"));

        let clr = scanner.feed(b"\x1b]7501;state=clear:id=sub-1\x07");
        for upd in clr.status_updates {
            assert!(table.apply(upd));
        }
        assert!(table.subs().is_empty());
        assert!(table.root().is_some());
    }

    /// Grok Build reports each session (`s0`, and `s1` after `/new`) and sub-agent (`s0/<id>`) beside
    /// its terminal's own status. However its recorded output is cut into reads, the plain records
    /// alone say what the terminal is at.
    #[test]
    fn groks_sessions_and_sub_agents_never_change_the_terminals_own_status() {
        use ProgramState::{Done, Idle, Working};
        let recorded = include_bytes!("../../../apps/ui/src/terminal/replays/grok.bin");
        for size in [1, 7, 64, 4096, recorded.len()] {
            let (mut scanner, mut table) = (QueryScanner::new(), ProgramStatusTable::default());
            let (mut own, mut beside) = (Vec::new(), std::collections::BTreeSet::new());
            for update in recorded.chunks(size).flat_map(|read| scanner.feed(read).status_updates) {
                let id = match &update {
                    Osc7501State::Record(record) => record.id.clone(),
                    Osc7501State::Clear { id } => id.clone(),
                };
                let before = (table.root(), table.prompt_epoch());
                table.apply(update);
                if let Some(id) = id {
                    assert_eq!((table.root(), table.prompt_epoch()), before, "{id}, in reads of {size}");
                    beside.insert(id);
                } else {
                    own.push(table.root().unwrap().state);
                }
            }
            let turns = [
                &[Idle][..],
                &[Working, Working, Done],          // a tool call
                &[Working, Working, Working, Done], // a sub-agent
                &[Working, Done],                   // a command left running
                &[Working, Done],                   // that command's end
                &[Working, Idle],                   // `/compact`
                &[Working, Done],
                &[Working, Done], // after `/new`
            ];
            assert_eq!(own, turns.concat(), "in reads of {size}");
            assert_eq!(beside.iter().collect::<Vec<_>>(), ["s0", "s0/336fc7f131524f9a868303f9b217a2b2", "s1"]);
        }
    }

    /// Feeds `table` one root report, `state[,kind][:msg]` (or `clear`), and says whether what it
    /// reports changed.
    fn fed(table: &mut ProgramStatusTable, report: &str) -> bool {
        let (head, msg) = report.split_once(':').map_or((report, None), |(head, msg)| (head, Some(msg)));
        if head == "clear" {
            return table.apply(Osc7501State::Clear { id: None });
        }
        let (state, kind) = head.split_once(',').map_or((head, None), |(state, kind)| (state, Some(kind)));
        let state = match state {
            "blocked" => ProgramState::Blocked,
            "working" => ProgramState::Working,
            _ => ProgramState::Idle,
        };
        let kind = kind.map(|kind| if kind == "permission" { BlockedKind::Permission } else { BlockedKind::Question });
        table.apply(Osc7501State::Record(Osc7501Record {
            state,
            kind,
            app: Some("agy".to_owned()),
            id: None,
            progress: None,
            msg: msg.map(str::to_owned),
            blocked_seq: None,
        }))
    }

    fn wait_of(table: &ProgramStatusTable) -> Option<u64> {
        table.root().and_then(|root| root.blocked_seq)
    }

    /// `m-4326`: each wait for the person is told from the one before, though its prompt says
    /// the same; the same prompt shown again is the same wait, and changes nothing.
    #[test]
    fn each_wait_for_the_person_is_told_from_the_one_before() {
        let mut table = ProgramStatusTable::default();
        assert!(fed(&mut table, "idle"));
        assert_eq!(wait_of(&table), None);
        assert!(fed(&mut table, "blocked,question:Approve plan"));
        assert_eq!(wait_of(&table), Some(1));
        // Shown again: the same wait, and nothing changed.
        assert!(!fed(&mut table, "blocked,question:Approve plan"));
        assert_eq!(wait_of(&table), Some(1));
        // At work, and then the same prompt once more: the next wait.
        assert!(fed(&mut table, "working"));
        assert_eq!(wait_of(&table), None);
        assert!(fed(&mut table, "blocked,question:Approve plan"));
        assert_eq!(wait_of(&table), Some(2));
        // Cleared, and the same prompt again: the next still, as a clear sets nothing back.
        assert!(fed(&mut table, "clear"));
        assert!(table.root().is_none());
        assert!(fed(&mut table, "blocked,question:Approve plan"));
        assert_eq!(wait_of(&table), Some(3));
        // Another prompt while it waits: another wait; another kind, too.
        assert!(fed(&mut table, "blocked,question:Allow bash?"));
        assert_eq!(wait_of(&table), Some(4));
        assert!(fed(&mut table, "blocked,permission:Allow bash?"));
        assert_eq!(wait_of(&table), Some(5));
    }

    /// The same prompt with its progress moved on is the same wait, though the report changed.
    #[test]
    fn a_wait_whose_progress_moves_is_the_same_wait() {
        let mut table = ProgramStatusTable::default();
        assert!(fed(&mut table, "blocked,question:Approve plan"));
        let moved = Osc7501Record { progress: Some(30), ..table.root().unwrap() };
        assert!(table.apply(Osc7501State::Record(Osc7501Record { blocked_seq: Some(99), ..moved })));
        assert_eq!((table.root().unwrap().progress, wait_of(&table)), (Some(30), Some(1)));
    }

    /// Only the root says which wait: a sub-status never does, whatever it was handed.
    #[test]
    fn a_sub_status_says_no_wait() {
        let mut table = ProgramStatusTable::default();
        let sub = Osc7501Record {
            state: ProgramState::Blocked,
            kind: Some(BlockedKind::Permission),
            app: None,
            id: Some("sub-1".to_owned()),
            progress: None,
            msg: Some("Allow?".to_owned()),
            blocked_seq: Some(7),
        };
        assert!(table.apply(Osc7501State::Record(sub.clone())));
        assert!(!table.apply(Osc7501State::Record(sub)));
        assert_eq!(table.subs()[0].blocked_seq, None);
        assert!(fed(&mut table, "blocked,question:Approve plan"));
        assert_eq!(wait_of(&table), Some(1), "a sub-status took no wait of the root's");
    }

    #[test]
    fn answers_decrqm_for_synchronized_output() {
        let mut scanner = QueryScanner::new();
        let out = scanner.feed(b"\x1b[?2026$p");
        assert_eq!(out.replies, vec![b"\x1b[?2026;2$y".to_vec()]);

        let out = scanner.feed(b"\x1b[?2026h");
        assert!(out.replies.is_empty());
        let out = scanner.feed(b"\x1b[?2026$p");
        assert_eq!(out.replies, vec![b"\x1b[?2026;1$y".to_vec()]);

        let out = scanner.feed(b"\x1b[?2026l");
        assert!(out.replies.is_empty());
        let out = scanner.feed(b"\x1b[?2026$p");
        assert_eq!(out.replies, vec![b"\x1b[?2026;2$y".to_vec()]);
    }

    #[test]
    fn decrqm_tracks_multi_param_private_modes_and_ignores_unrelated() {
        let mut scanner = QueryScanner::new();
        let out = scanner.feed(b"\x1b[?25;2026h");
        assert!(out.replies.is_empty());
        let out = scanner.feed(b"\x1b[?2026$p");
        assert_eq!(out.replies, vec![b"\x1b[?2026;1$y".to_vec()]);

        let out = scanner.feed(b"\x1b[?2026;25l");
        assert!(out.replies.is_empty());
        let out = scanner.feed(b"\x1b[?2026$p");
        assert_eq!(out.replies, vec![b"\x1b[?2026;2$y".to_vec()]);

        let out = scanner.feed(b"\x1b[?2004$p");
        assert!(out.replies.is_empty());
        let out = scanner.feed(b"\x1b[?2004;2026h\x1b[?2026$p");
        assert_eq!(out.replies, vec![b"\x1b[?2026;1$y".to_vec()]);
    }

    #[test]
    fn decrqm_split_across_chunks_and_reset_by_ris() {
        let mut scanner = QueryScanner::new();
        assert!(scanner.feed(b"\x1b[?20").replies.is_empty());
        assert!(scanner.feed(b"26h").replies.is_empty());
        assert!(scanner.feed(b"\x1b[?2026").replies.is_empty());
        let out = scanner.feed(b"$p");
        assert_eq!(out.replies, vec![b"\x1b[?2026;1$y".to_vec()]);

        assert!(scanner.feed(b"\x1bc").replies.is_empty());
        let out = scanner.feed(b"\x1b[?2026$p");
        assert_eq!(out.replies, vec![b"\x1b[?2026;2$y".to_vec()]);
    }

    #[test]
    fn answers_conpty_dsr_and_color_queries() {
        let mut scanner = QueryScanner::new();
        let out = scanner.feed(b"\x1b[6n\x1b]11;?\x07");
        assert_eq!(out.dsr_queries_seen, 1);
        assert_eq!(out.replies.len(), 2);
        assert_eq!(out.replies[0], b"\x1b[1;1R");
        assert_eq!(out.replies[1], b"\x1b]11;rgb:0909/0909/0b0b\x07");
    }

    #[test]
    fn prompt_epoch_advances_across_back_to_back_done_then_working_batch() {
        let mut scanner = QueryScanner::new();
        let mut table = ProgramStatusTable::default();
        assert_eq!(table.prompt_epoch(), 0);
        for upd in scanner.feed(b"\x1b]7501;state=working:app=devin\x07").status_updates {
            table.apply(upd);
        }
        assert_eq!(table.prompt_epoch(), 0);
        // Back-to-back Done then Working in one read chunk leaves root=Working but advances prompt_epoch.
        for upd in
            scanner.feed(b"\x1b]7501;state=done:app=devin\x07\x1b]7501;state=working:app=devin\x07").status_updates
        {
            table.apply(upd);
        }
        assert_eq!(table.root().map(|r| r.state), Some(ProgramState::Working));
        assert_eq!(table.prompt_epoch(), 1);
        // Repeated identical Idle does not bump prompt_epoch a second time.
        for upd in scanner.feed(b"\x1b]7501;state=idle:app=devin\x07\x1b]7501;state=idle:app=devin\x07").status_updates
        {
            table.apply(upd);
        }
        assert_eq!(table.prompt_epoch(), 2);
    }
}
