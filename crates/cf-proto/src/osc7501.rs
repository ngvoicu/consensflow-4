use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum ProgramState {
    Idle,
    Working,
    Done,
    Blocked,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum BlockedKind {
    Permission,
    Question,
    Auth,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Osc7501Record {
    pub state: ProgramState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<BlockedKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub msg: Option<String>,
    /// Of a terminal that waits for the person (a root `Blocked`), which wait it is: one more
    /// than the terminal's last each time it starts to wait or its prompt changes, and the same
    /// while it shows the same prompt again. So a second prompt of the same words is told from
    /// the first. None while it does not wait, and of a sub-status; left out of the wire then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub blocked_seq: Option<u64>,
}

impl Osc7501Record {
    /// Whether `other` reports what this does, whichever wait each is said to be of
    /// (`blocked_seq`).
    pub fn same_report(&self, other: &Self) -> bool {
        (self.state, self.kind, &self.app, &self.id, self.progress, &self.msg)
            == (other.state, other.kind, &other.app, &other.id, other.progress, &other.msg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocked(msg: &str) -> Osc7501Record {
        Osc7501Record {
            state: ProgramState::Blocked,
            kind: Some(BlockedKind::Question),
            app: Some("agy".to_owned()),
            id: None,
            progress: None,
            msg: Some(msg.to_owned()),
            blocked_seq: None,
        }
    }

    /// Additive under protocol 22: a record that does not wait reads on the wire as before, and
    /// one from an older host, which says no wait, reads with none.
    #[test]
    fn which_wait_is_left_off_the_wire_when_there_is_none() {
        let working = Osc7501Record { state: ProgramState::Working, kind: None, msg: None, ..blocked("") };
        assert_eq!(serde_json::to_value(&working).unwrap(), serde_json::json!({"state": "working", "app": "agy"}));

        let waits = Osc7501Record { blocked_seq: Some(2), ..blocked("Approve plan") };
        let value = serde_json::to_value(&waits).unwrap();
        assert_eq!(value["blockedSeq"], serde_json::json!(2));
        assert_eq!(serde_json::from_value::<Osc7501Record>(value).unwrap(), waits);

        let older = serde_json::json!({"state": "blocked", "kind": "question", "app": "agy", "msg": "Approve plan"});
        assert_eq!(serde_json::from_value::<Osc7501Record>(older).unwrap(), blocked("Approve plan"));
    }

    #[test]
    fn the_same_report_is_told_by_what_it_says_not_by_which_wait() {
        let first = Osc7501Record { blocked_seq: Some(1), ..blocked("Approve plan") };
        assert!(first.same_report(&Osc7501Record { blocked_seq: Some(2), ..first.clone() }));
        assert!(first.same_report(&blocked("Approve plan")));
        assert!(!first.same_report(&blocked("Allow bash?")));
        assert!(!first.same_report(&Osc7501Record { progress: Some(10), ..first.clone() }));
        assert!(!first.same_report(&Osc7501Record { kind: Some(BlockedKind::Permission), ..first.clone() }));
    }
}
