//! The person's rules: standing instructions for the team of one thread, one block shared by all
//! roles, one block for each role, and one for the Consensus Coordinator, added last to each member's
//! role brief. The rule sets of a host (`BoardCall::RuleSetsList`) are of the same form, each under a
//! name: a thread is given a copy of one, and the set is nothing to it after.
//!
//! Each block is plain text the person writes, normalized and capped by [`check_rules_block`].
//! Only the person reads or changes them; no agent has a call for either.

use serde::{Deserialize, Deserializer, Serialize};
use ts_rs::TS;

use crate::board::MemberRole;

/// The most one rules block may hold, in UTF-8 bytes after [`check_rules_block`] normalizes it.
pub const GLOBAL_RULES_BLOCK_MAX_BYTES: usize = 2_500;

/// The word the Consensus Coordinator's block is named by, beside the roles' own words.
pub const CONSENSUS_COORDINATOR: &str = "consensus-coordinator";

/// The rules block for one role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RoleRules {
    pub role: MemberRole,
    pub text: String,
}

/// A thread's rules, or those of a rule set: the block for all roles, a block for each role that has
/// one, and the Consensus Coordinator's, which is no role of its own. Its canonical form
/// ([`GlobalRules::canonical`]) holds only non-empty blocks, roles in [`MemberRole::ALL`] order,
/// each role once.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GlobalRules {
    pub all: String,
    pub roles: Vec<RoleRules>,
    /// The Consensus Coordinator's own block, in place of the Counsel's.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    #[ts(as = "Option<String>", optional)]
    pub consensus_coordinator: String,
}

/// Any block may be left out. A role this build does not know is skipped, not refused: a host
/// of another build on the same protocol may still name one. Stored legacy roles (`advisor`) are
/// kept via [`MemberRole::from_stored_word`] so saved historical `GlobalRules` receipts replay
/// intact. A malformed block is refused.
impl<'de> Deserialize<'de> for GlobalRules {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct SentRules {
            #[serde(default)]
            all: String,
            #[serde(default)]
            roles: Vec<SentRole>,
            #[serde(default)]
            consensus_coordinator: String,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct SentRole {
            role: String,
            text: String,
        }
        let SentRules { all, roles, consensus_coordinator } = SentRules::deserialize(deserializer)?;
        let roles = roles
            .into_iter()
            .filter_map(|SentRole { role, text }| {
                MemberRole::from_stored_word(&role).map(|role| RoleRules { role, text })
            })
            .collect();
        Ok(Self { all, roles, consensus_coordinator })
    }
}

/// Reads rules the person saves: a role this build does not know is refused, not left out as from a
/// host's reply, so that nothing they wrote is lost.
pub(crate) fn as_written<'de, D: Deserializer<'de>>(deserializer: D) -> Result<GlobalRules, D::Error> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Written {
        #[serde(default)]
        all: String,
        #[serde(default)]
        roles: Vec<RoleRules>,
        #[serde(default)]
        consensus_coordinator: String,
    }
    let Written { all, roles, consensus_coordinator } = Written::deserialize(deserializer)?;
    Ok(GlobalRules { all, roles, consensus_coordinator })
}

impl GlobalRules {
    /// The two blocks a member of `role` is given: the one for all roles, and its role's own
    /// (`""` where there is none). Projects legacy `Advisor` onto `Architect`.
    pub fn for_role(&self, role: MemberRole) -> (&str, &str) {
        let role = role.effective();
        let own = self.roles.iter().rev().find(|rules| rules.role == role).map_or("", |rules| rules.text.as_str());
        (self.all.as_str(), own)
    }

    /// The two blocks the Consensus Coordinator is given: the one for all roles, and its own.
    pub fn for_consensus_coordinator(&self) -> (&str, &str) {
        (&self.all, &self.consensus_coordinator)
    }

    /// Whether no block holds any text.
    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
            && self.consensus_coordinator.is_empty()
            && self.roles.iter().all(|rules| rules.text.is_empty())
    }

    /// The same rules in canonical form: empty blocks left out, roles in [`MemberRole::ALL`]
    /// order, and a role named twice kept once, with its later text.
    pub fn canonical(mut self) -> Self {
        let mut by_role: [Option<String>; MemberRole::ALL.len()] = Default::default();
        for rules in std::mem::take(&mut self.roles) {
            if let Some(at) = MemberRole::ALL.iter().position(|role| *role == rules.role) {
                by_role[at] = Some(rules.text);
            }
        }
        let roles = MemberRole::ALL
            .into_iter()
            .zip(by_role)
            .filter_map(|(role, text)| text.filter(|text| !text.is_empty()).map(|text| RoleRules { role, text }))
            .collect();
        Self { roles, ..self }
    }
}

/// Read-only backup of previous `architect` and/or legacy `advisor` global rules blocks saved
/// outside active rules during the one-time legacy transition (or an earlier `alpha.34` resolution).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RoleRulesArchive {
    #[ts(type = "number")]
    pub resolved_at_ms: u64,
    pub architect: String,
    pub advisor: String,
}

/// A thread's rules as the host holds them, with the most one block may hold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GlobalRulesView {
    pub rules: GlobalRules,
    /// What names these very rules: a save of a thread's (`BoardCall::ThreadRulesSet`) says which it was
    /// made from. None where no block holds any text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub revision: Option<String>,
    pub block_max_bytes: u32,
    /// Built-in default instructions ConsensFlow injects for all roles (`all`), for each
    /// individual role (`roles`) and for the Consensus Coordinator, shown read-only in Settings so
    /// users know what is already injected before writing rules. Additive: a host before it
    /// leaves it out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub built_in: Option<GlobalRules>,
    /// Read-only backup of previous Architect / Advisor rules kept outside active rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub architect_archive: Option<RoleRulesArchive>,
}

/// Whole rules under a name, for a thread to be given a copy of: one ConsensFlow offers, or one the
/// person made. A block it leaves out is an empty one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RuleSetView {
    /// What names it for good, whatever it is called.
    pub id: String,
    pub name: String,
    /// One line on what it is for. The person's own have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub about: Option<String>,
    /// One ConsensFlow offers: it is not changed, renamed or deleted.
    pub built_in: bool,
    /// What names this very name and these very rules: a save or a delete says which it was made from.
    /// None for one ConsensFlow offers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub revision: Option<String>,
    pub rules: GlobalRules,
}

/// Normalizes one rules block and checks its size: `\r\n` and a stray `\r` become `\n`, control
/// characters other than `\n` and `\t` are taken out, and the text is trimmed. Refused when what
/// is left is over [`GLOBAL_RULES_BLOCK_MAX_BYTES`] UTF-8 bytes. Empty (or only whitespace)
/// comes back as `""`, which clears the block.
pub fn check_rules_block(raw: &str) -> Result<String, String> {
    let lines = raw.replace("\r\n", "\n").replace('\r', "\n");
    let kept: String = lines.chars().filter(|c| matches!(c, '\n' | '\t') || !c.is_control()).collect();
    let text = kept.trim();
    if text.len() > GLOBAL_RULES_BLOCK_MAX_BYTES {
        return Err(format!(
            "A rules block may hold at most {GLOBAL_RULES_BLOCK_MAX_BYTES} bytes (UTF-8); this one holds {}.",
            text.len()
        ));
    }
    Ok(text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::{BoardCall, BoardReply};

    #[test]
    fn a_block_is_normalized_line_ends_controls_and_edges() {
        assert_eq!(check_rules_block("a\r\nb"), Ok("a\nb".to_owned()));
        assert_eq!(check_rules_block("a\rb"), Ok("a\nb".to_owned()));
        assert_eq!(check_rules_block("a\r\n\r\nb"), Ok("a\n\nb".to_owned()));
        assert_eq!(check_rules_block("\tkeep\ttabs\n and\nlines"), Ok("keep\ttabs\n and\nlines".to_owned()));
        assert_eq!(check_rules_block("a\u{0}b\u{7}c\u{1b}[31md\u{7f}e\u{85}f"), Ok("abc[31mdef".to_owned()));
        assert_eq!(check_rules_block("  \n\t Use pnpm. \r\n "), Ok("Use pnpm.".to_owned()));
        // Empty and whitespace-only blocks come back empty: they clear the block.
        assert_eq!(check_rules_block(""), Ok(String::new()));
        assert_eq!(check_rules_block(" \r\n\t\u{0} "), Ok(String::new()));
        // Normalizing it again changes nothing.
        for raw in ["a\r\nb", " x\u{1}y \r", "Ünïcödé ✓\r\n\t- rule", "\u{0}"] {
            let once = check_rules_block(raw).unwrap();
            assert_eq!(check_rules_block(&once), Ok(once.clone()), "{raw:?}");
        }
    }

    #[test]
    fn a_block_is_capped_in_utf8_bytes_after_normalizing() {
        let max = GLOBAL_RULES_BLOCK_MAX_BYTES;
        assert_eq!(check_rules_block(&"a".repeat(max)).map(|text| text.len()), Ok(max));
        assert!(check_rules_block(&"a".repeat(max + 1)).is_err());
        // Two-byte characters: 1,250 fit exactly; one byte more does not.
        let two = "é".repeat(max / 2);
        assert_eq!(two.len(), max);
        assert_eq!(check_rules_block(&two), Ok(two.clone()));
        assert!(check_rules_block(&format!("{two}a")).is_err());
        // Three-byte characters: 834 are under the cap in characters but 2,502 bytes.
        let three = "✓".repeat(max / 3 + 1);
        assert!(three.chars().count() < max && three.len() > max);
        assert!(check_rules_block(&three).is_err());
        // 833 of them and one ASCII letter are exactly 2,500 bytes.
        let fits = format!("{}a", "✓".repeat(max / 3));
        assert_eq!(fits.len(), max);
        assert_eq!(check_rules_block(&fits), Ok(fits.clone()));
        // What is over the cap only before it is normalized is accepted.
        let padded = format!("  \r\n{}\r\n\u{0}  ", "a".repeat(max));
        assert!(padded.len() > max);
        assert_eq!(check_rules_block(&padded).map(|text| text.len()), Ok(max));
        let error = check_rules_block(&"a".repeat(max + 1)).unwrap_err();
        assert!(error.contains("2500") && error.contains("2501"), "{error}");
    }

    #[test]
    fn for_role_gives_the_shared_block_and_the_roles_own() {
        let rules = GlobalRules {
            all: "Answer in English.".to_owned(),
            roles: vec![
                RoleRules { role: MemberRole::Chief, text: "Plan first.".to_owned() },
                RoleRules { role: MemberRole::Worker, text: "Run the tests.".to_owned() },
            ],
            consensus_coordinator: String::new(),
        };
        assert_eq!(rules.for_role(MemberRole::Chief), ("Answer in English.", "Plan first."));
        assert_eq!(rules.for_role(MemberRole::Worker), ("Answer in English.", "Run the tests."));
        assert_eq!(rules.for_role(MemberRole::Counsel), ("Answer in English.", ""));
        assert!(!rules.is_empty());

        assert_eq!(GlobalRules::default().for_role(MemberRole::Architect), ("", ""));
        assert!(GlobalRules::default().is_empty());
        let blank = GlobalRules {
            all: String::new(),
            roles: vec![RoleRules { role: MemberRole::Chief, text: String::new() }],
            consensus_coordinator: String::new(),
        };
        assert!(blank.is_empty());
        let only_role = GlobalRules {
            all: String::new(),
            roles: vec![RoleRules { role: MemberRole::Designer, text: "x".to_owned() }],
            consensus_coordinator: String::new(),
        };
        assert!(!only_role.is_empty());
        assert_eq!(only_role.for_role(MemberRole::Designer), ("", "x"));
    }

    #[test]
    fn canonical_rules_keep_non_empty_blocks_in_role_order() {
        let rules = GlobalRules {
            all: "shared".to_owned(),
            roles: vec![
                RoleRules { role: MemberRole::Designer, text: "draw".to_owned() },
                RoleRules { role: MemberRole::Worker, text: String::new() },
                RoleRules { role: MemberRole::Counsel, text: "first".to_owned() },
                RoleRules { role: MemberRole::Chief, text: "coordinate".to_owned() },
                RoleRules { role: MemberRole::Counsel, text: "second".to_owned() },
            ],
            consensus_coordinator: String::new(),
        };
        let canonical = rules.canonical();
        assert_eq!(
            canonical,
            GlobalRules {
                all: "shared".to_owned(),
                roles: vec![
                    RoleRules { role: MemberRole::Chief, text: "coordinate".to_owned() },
                    RoleRules { role: MemberRole::Counsel, text: "second".to_owned() },
                    RoleRules { role: MemberRole::Designer, text: "draw".to_owned() },
                ],
                consensus_coordinator: String::new(),
            }
        );
        assert_eq!(canonical.clone().canonical(), canonical);
        let cleared = GlobalRules {
            all: String::new(),
            roles: vec![RoleRules { role: MemberRole::Tester, text: String::new() }],
            consensus_coordinator: String::new(),
        };
        assert_eq!(cleared.canonical(), GlobalRules::default());
    }

    /// The Consensus Coordinator's block stands beside the Counsel's: each is given its own, the
    /// rules are not empty with it alone, and rules from before it read as without one.
    #[test]
    fn the_consensus_coordinators_block_is_its_own() {
        let rules = GlobalRules {
            all: "Answer in English.".to_owned(),
            roles: vec![RoleRules { role: MemberRole::Counsel, text: "Name the risk.".to_owned() }],
            consensus_coordinator: "Quote each position.".to_owned(),
        };
        assert_eq!(rules.for_consensus_coordinator(), ("Answer in English.", "Quote each position."));
        assert_eq!(rules.for_role(MemberRole::Counsel), ("Answer in English.", "Name the risk."));
        assert_eq!(rules.clone().canonical(), rules);
        let alone = GlobalRules { consensus_coordinator: "Quote each position.".to_owned(), ..Default::default() };
        assert!(!alone.is_empty());
        assert_eq!(alone.clone().canonical(), alone);

        let wire = serde_json::json!({ "all": "", "roles": [], "consensusCoordinator": "Quote each position." });
        assert_eq!(serde_json::to_value(&alone).unwrap(), wire);
        assert_eq!(serde_json::from_value::<GlobalRules>(wire).unwrap(), alone);
        let before = serde_json::json!({ "all": "", "roles": [] });
        assert_eq!(serde_json::to_value(GlobalRules::default()).unwrap(), before);
        assert_eq!(serde_json::from_value::<GlobalRules>(before).unwrap(), GlobalRules::default());
        // Kept beside a role this build does not know, which is skipped.
        let newer = serde_json::json!({ "roles": [{ "role": "retired", "text": "x" }], "consensusCoordinator": "Y." });
        let read = serde_json::from_value::<GlobalRules>(newer).unwrap();
        assert_eq!((read.roles.len(), read.consensus_coordinator.as_str()), (0, "Y."));
        assert!(serde_json::from_value::<GlobalRules>(serde_json::json!({ "consensusCoordinator": 7 })).is_err());
    }

    #[test]
    fn rules_round_trip_on_the_wire_in_camel_case() {
        let view = GlobalRulesView {
            rules: GlobalRules {
                all: "Be brief.".to_owned(),
                roles: vec![RoleRules { role: MemberRole::Reviewer, text: "Cite lines.".to_owned() }],
                consensus_coordinator: String::new(),
            },
            revision: None,
            block_max_bytes: GLOBAL_RULES_BLOCK_MAX_BYTES as u32,
            built_in: None,
            architect_archive: None,
        };
        let value = serde_json::to_value(&view).unwrap();
        // Without the built-in prompts, `builtIn` is left off the wire.
        assert_eq!(
            value,
            serde_json::json!({
                "rules": { "all": "Be brief.", "roles": [{ "role": "reviewer", "text": "Cite lines." }] },
                "blockMaxBytes": 2500
            })
        );
        assert_eq!(serde_json::from_value::<GlobalRulesView>(value).unwrap(), view);
        // Both blocks may be left out of stored or sent rules.
        assert_eq!(serde_json::from_str::<GlobalRules>("{}").unwrap(), GlobalRules::default());

        // With them, `builtIn` holds the block for all roles and each role's, as rules do.
        let with = GlobalRulesView {
            built_in: Some(GlobalRules {
                all: "Shared folder.".to_owned(),
                roles: vec![RoleRules { role: MemberRole::Worker, text: "Complete the task.".to_owned() }],
                consensus_coordinator: String::new(),
            }),
            ..view.clone()
        };
        let value = serde_json::to_value(&with).unwrap();
        assert_eq!(
            value["builtIn"],
            serde_json::json!({ "all": "Shared folder.", "roles": [{ "role": "worker", "text": "Complete the task." }] })
        );
        assert_eq!(value["blockMaxBytes"], 2500);
        assert_eq!(serde_json::from_value::<GlobalRulesView>(value).unwrap(), with);
        // A view from a host before `builtIn` (or with it `null`) reads as none.
        let older =
            r#"{"rules":{"all":"Be brief.","roles":[{"role":"reviewer","text":"Cite lines."}]},"blockMaxBytes":2500}"#;
        assert_eq!(serde_json::from_str::<GlobalRulesView>(older).unwrap(), view);
        let null = r#"{"rules":{},"blockMaxBytes":2500,"builtIn":null}"#;
        assert_eq!(serde_json::from_str::<GlobalRulesView>(null).unwrap().built_in, None);
    }

    /// A host of another build on the same protocol may name roles this one does not have: its
    /// reply is read without them, and with every role this build knows.
    #[test]
    fn a_view_is_read_without_the_roles_this_build_does_not_know() {
        let known: Vec<RoleRules> =
            MemberRole::ALL.into_iter().map(|role| RoleRules { role, text: format!("For {}.", role.word()) }).collect();
        let mut sent = serde_json::to_value(&known).unwrap();
        let blocks = sent.as_array_mut().unwrap();
        blocks.insert(1, serde_json::json!({ "role": "retired", "text": "Old." }));
        blocks.push(serde_json::json!({ "role": "legacy_role", "text": "" }));
        let reply = serde_json::json!({
            "reply": "threadRules",
            "settings": {
                "rules": { "all": "Be brief.", "roles": sent },
                "blockMaxBytes": 2500,
                "builtIn": { "all": "Shared folder.", "roles": sent }
            }
        });
        let settings = GlobalRulesView {
            rules: GlobalRules {
                all: "Be brief.".to_owned(),
                roles: known.clone(),
                consensus_coordinator: String::new(),
            },
            revision: None,
            block_max_bytes: GLOBAL_RULES_BLOCK_MAX_BYTES as u32,
            built_in: Some(GlobalRules {
                all: "Shared folder.".to_owned(),
                roles: known,
                consensus_coordinator: String::new(),
            }),
            architect_archive: None,
        };
        assert_eq!(serde_json::from_value::<GlobalRulesView>(reply["settings"].clone()).unwrap(), settings);
        assert_eq!(
            serde_json::from_str::<BoardReply>(&reply.to_string()).unwrap(),
            BoardReply::ThreadRules { settings, notified: Vec::new() }
        );

        // A malformed block is still refused, whatever role it names.
        for block in [
            serde_json::json!({ "role": 7, "text": "x" }),
            serde_json::json!({ "text": "x" }),
            serde_json::json!({ "role": "worker" }),
            serde_json::json!({ "role": "retired" }),
            serde_json::json!({ "role": "retired", "text": null }),
        ] {
            let rules = serde_json::json!({ "roles": [block] });
            assert!(serde_json::from_value::<GlobalRules>(rules.clone()).is_err(), "{rules}");
        }
        // So is a set that names an unknown role: what the person writes is never dropped.
        let set = |role: &str| {
            let rules = serde_json::json!({ "roles": [{ "role": role, "text": "x" }] });
            serde_json::json!({ "call": "ruleSetSave", "name": "House", "rules": rules })
        };
        assert!(serde_json::from_value::<BoardCall>(set("worker")).is_ok());
        assert!(serde_json::from_value::<BoardCall>(set("retired")).is_err());
    }

    #[test]
    fn architect_archive_round_trips_on_the_wire() {
        let archive = RoleRulesArchive {
            resolved_at_ms: 1_765_500_000_000,
            architect: "Write specs.".to_owned(),
            advisor: "Stay read-only.".to_owned(),
        };
        let view = GlobalRulesView {
            rules: GlobalRules::default(),
            revision: None,
            block_max_bytes: GLOBAL_RULES_BLOCK_MAX_BYTES as u32,
            built_in: None,
            architect_archive: Some(archive),
        };
        let value = serde_json::to_value(&view).unwrap();
        assert_eq!(
            value["architectArchive"],
            serde_json::json!({
                "resolvedAtMs": 1_765_500_000_000_u64,
                "architect": "Write specs.",
                "advisor": "Stay read-only."
            })
        );
        assert_eq!(serde_json::from_value::<GlobalRulesView>(value).unwrap(), view);
    }

    #[test]
    fn a_rules_reply_preserves_historical_advisor_blocks_for_receipt_replay() {
        let historical = serde_json::json!({
            "reply": "threadRules",
            "settings": {
                "rules": {
                    "all": "Be concise.",
                    "roles": [
                        { "role": "architect", "text": "Write specs." },
                        { "role": "advisor", "text": "Review only." }
                    ]
                },
                "blockMaxBytes": 2500,
                "builtIn": {
                    "all": "Shared workspace.",
                    "roles": [
                        { "role": "architect", "text": "Built-in arch." },
                        { "role": "advisor", "text": "Built-in adv." }
                    ]
                }
            }
        });
        let raw = historical.to_string();
        let parsed: BoardReply = serde_json::from_str(&raw).unwrap();
        let BoardReply::ThreadRules { settings, .. } = &parsed else {
            panic!("expected ThreadRules reply, got {parsed:?}");
        };
        assert_eq!(
            settings.rules.roles,
            vec![
                RoleRules { role: MemberRole::Architect, text: "Write specs.".to_owned() },
                RoleRules { role: MemberRole::Advisor, text: "Review only.".to_owned() },
            ]
        );
        assert_eq!(
            settings.built_in.as_ref().unwrap().roles,
            vec![
                RoleRules { role: MemberRole::Architect, text: "Built-in arch.".to_owned() },
                RoleRules { role: MemberRole::Advisor, text: "Built-in adv.".to_owned() },
            ]
        );
        assert_eq!(serde_json::to_value(&parsed).unwrap(), historical);
    }
}
