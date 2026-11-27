use std::collections::BTreeMap;

use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine;
use cf_proto::{BlockedKind, Osc7501Record, ProgramState};

pub const OSC_7501_QUERY_REPLY_BODY: &str =
    "?:states=idle,working,done,blocked,error:kinds=permission,question,auth";

const MAX_OSC_PAYLOAD: usize = 8192;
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
}

impl ProgramStatusTable {
    pub fn apply(&mut self, update: Osc7501State) -> bool {
        match update {
            Osc7501State::Clear { id: None } => {
                let changed = self.root.is_some() || !self.subs.is_empty();
                self.root = None;
                self.subs.clear();
                changed
            }
            Osc7501State::Clear { id: Some(id) } => self.subs.remove(&id).is_some(),
            Osc7501State::Record(rec) => match rec.id.clone() {
                None => {
                    let changed = self.root.as_ref() != Some(&rec);
                    self.root = Some(rec);
                    changed
                }
                Some(id) => {
                    let changed = self.subs.get(&id) != Some(&rec);
                    self.subs.insert(id, rec);
                    changed
                }
            },
        }
    }

    pub fn root(&self) -> Option<Osc7501Record> {
        self.root.clone()
    }

    pub fn subs(&self) -> Vec<Osc7501Record> {
        self.subs.values().cloned().collect()
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ScanOutcome {
    pub replies_always: Vec<Vec<u8>>,
    pub replies_when_detached: Vec<Vec<u8>>,
    pub ordered_replies_detached: Vec<Vec<u8>>,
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
    Csi(Vec<u8>),
}

#[derive(Debug)]
pub struct QueryScanner {
    state: ParserState,
}

impl Default for QueryScanner {
    fn default() -> Self {
        Self::new()
    }
}

impl QueryScanner {
    pub fn new() -> Self {
        Self {
            state: ParserState::Ground,
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) -> ScanOutcome {
        let mut outcome = ScanOutcome::default();
        for &b in bytes {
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
                    0x1b => ParserState::Esc,
                    _ => ParserState::Ground,
                },
                ParserState::Osc(mut buf) => match b {
                    0x07 => {
                        handle_osc(&buf, Terminator::Bel, &mut outcome);
                        ParserState::Ground
                    }
                    0x1b => ParserState::OscEsc(buf),
                    _ => {
                        if buf.len() < MAX_OSC_PAYLOAD {
                            buf.push(b);
                            ParserState::Osc(buf)
                        } else {
                            ParserState::Ground
                        }
                    }
                },
                ParserState::OscEsc(buf) => match b {
                    b'\\' => {
                        handle_osc(&buf, Terminator::St, &mut outcome);
                        ParserState::Ground
                    }
                    b']' => ParserState::Osc(Vec::new()),
                    b'[' => ParserState::Csi(Vec::new()),
                    0x1b => ParserState::Esc,
                    _ => ParserState::Ground,
                },
                ParserState::Csi(mut buf) => {
                    if (0x40..=0x7e).contains(&b) {
                        handle_csi(&buf, b, &mut outcome);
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

fn handle_osc(payload: &[u8], term: Terminator, out: &mut ScanOutcome) {
    let Ok(text) = std::str::from_utf8(payload) else {
        return;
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
                out.replies_always.push(reply.clone());
                out.ordered_replies_detached.push(reply);
            } else if let Some(update) = parse_osc7501_body(body) {
                out.status_updates.push(update);
            }
        }
        "10" if body == "?" => {
            let mut reply = b"\x1b]10;rgb:fafa/fafa/fafa".to_vec();
            reply.extend_from_slice(term.as_bytes());
            out.replies_when_detached.push(reply.clone());
            out.ordered_replies_detached.push(reply);
        }
        "11" if body == "?" => {
            let mut reply = b"\x1b]11;rgb:0909/0909/0b0b".to_vec();
            reply.extend_from_slice(term.as_bytes());
            out.replies_when_detached.push(reply.clone());
            out.ordered_replies_detached.push(reply);
        }
        _ => {}
    }
}

fn handle_csi(params: &[u8], final_byte: u8, out: &mut ScanOutcome) {
    match (params, final_byte) {
        (b"6", b'n') => {
            out.dsr_queries_seen += 1;
            let reply = b"\x1b[1;1R".to_vec();
            out.replies_when_detached.push(reply.clone());
            out.ordered_replies_detached.push(reply);
        }
        (b"" | b"0", b'c') => {
            out.da1_queries_seen += 1;
            let reply = b"\x1b[?62;c".to_vec();
            out.replies_when_detached.push(reply.clone());
            out.ordered_replies_detached.push(reply);
        }
        (b">" | b">0", b'c') => {
            let reply = b"\x1b[>0;0;0c".to_vec();
            out.replies_when_detached.push(reply.clone());
            out.ordered_replies_detached.push(reply);
        }
        _ => {}
    }
}

pub fn parse_osc7501_body(body: &str) -> Option<Osc7501State> {
    let mut state_raw: Option<&str> = None;
    let mut kind: Option<BlockedKind> = None;
    let mut app: Option<String> = None;
    let mut id: Option<String> = None;
    let mut progress: Option<u8> = None;
    let mut msg: Option<String> = None;

    for part in body.split(':') {
        let Some((k, v)) = part.split_once('=') else {
            continue;
        };
        if v.is_empty() || v.bytes().any(|b| b < 0x20 || b == 0x7f) {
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
            "msg" => msg = decode_msg(v),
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
            Some(Osc7501State::Record(Osc7501Record {
                state,
                kind,
                app,
                id,
                progress,
                msg,
            }))
        }
    }
}

fn decode_msg(raw: &str) -> Option<String> {
    let bytes = STANDARD
        .decode(raw)
        .or_else(|_| STANDARD_NO_PAD.decode(raw))
        .or_else(|_| URL_SAFE.decode(raw))
        .or_else(|_| URL_SAFE_NO_PAD.decode(raw))
        .ok()?;
    let text = String::from_utf8(bytes).ok()?;
    let cleaned: String = text
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_MSG_LEN)
        .collect();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_osc7501_probe_strictly_before_da1_in_single_write() {
        let mut scanner = QueryScanner::new();
        let probe_and_da1 = b"\x1b]7501;?\x07\x1b[c";
        let out = scanner.feed(probe_and_da1);

        assert_eq!(out.osc7501_queries_seen, 1);
        assert_eq!(out.da1_queries_seen, 1);
        assert_eq!(out.replies_always.len(), 1);
        assert_eq!(
            out.replies_always[0],
            format!("\x1b]7501;{OSC_7501_QUERY_REPLY_BODY}\x07").into_bytes()
        );
        assert_eq!(out.ordered_replies_detached.len(), 2);
        assert!(out.ordered_replies_detached[0].starts_with(b"\x1b]7501;?:"));
        assert_eq!(out.ordered_replies_detached[1], b"\x1b[?62;c");
    }

    #[test]
    fn preserves_st_terminator_and_handles_split_chunks() {
        let mut scanner = QueryScanner::new();
        let p1 = scanner.feed(b"\x1b]75");
        assert!(p1.replies_always.is_empty());
        let p2 = scanner.feed(b"01;?\x1b");
        assert!(p2.replies_always.is_empty());
        let p3 = scanner.feed(b"\\");
        assert_eq!(p3.osc7501_queries_seen, 1);
        assert_eq!(
            p3.replies_always[0],
            format!("\x1b]7501;{OSC_7501_QUERY_REPLY_BODY}\x1b\\").into_bytes()
        );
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

    #[test]
    fn answers_conpty_dsr_and_color_queries_when_detached() {
        let mut scanner = QueryScanner::new();
        let out = scanner.feed(b"\x1b[6n\x1b]11;?\x07");
        assert_eq!(out.dsr_queries_seen, 1);
        assert!(out.replies_always.is_empty());
        assert_eq!(out.replies_when_detached.len(), 2);
        assert_eq!(out.replies_when_detached[0], b"\x1b[1;1R");
        assert_eq!(out.replies_when_detached[1], b"\x1b]11;rgb:0909/0909/0b0b\x07");
    }
}
