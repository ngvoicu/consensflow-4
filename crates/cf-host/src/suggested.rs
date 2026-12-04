//! The team ConsensFlow suggests: ConsensFlow 3's, shipped as data in its shape, its
//! harnesses named as this host names them. It is checked here against the roles and the
//! harnesses; the window fills a team's empty slots from it, at the models and efforts a fresh
//! read lists, and replaces nobody.

use cf_proto::board::{MemberRole, SuggestedTeam, Tier};

const SHIPPED: &str = include_str!("suggested-team.json");

/// The shipped team, checked against `harnesses` (the adapters this host knows).
pub fn suggested_team(harnesses: &[cf_harness::HarnessMeta]) -> Result<SuggestedTeam, String> {
    let team: SuggestedTeam =
        serde_json::from_str(SHIPPED).map_err(|err| format!("the suggested team cannot be read: {err}"))?;
    check(&team, harnesses)?;
    Ok(team)
}

/// Each member takes tasks, on a harness this host knows, and holds its slots alone: a
/// role and tier named once in the whole team, the image designer's one slot once. The image
/// designer runs on a harness that can generate images (`can_generate_images`), with no model,
/// effort or tier; every other names its model and tier.
fn check(team: &SuggestedTeam, harnesses: &[cf_harness::HarnessMeta]) -> Result<(), String> {
    let mut slots: Vec<(MemberRole, Option<Tier>)> = Vec::new();
    let mut named = |slot: (MemberRole, Option<Tier>)| {
        !slots.contains(&slot) && {
            slots.push(slot);
            true
        }
    };
    for member in &team.members {
        if member.roles.is_empty() {
            return Err("the suggested team names a member with no role".to_owned());
        }
        if let Some(role) = member.roles.iter().find(|role| role.coordinates()) {
            return Err(format!(
                "the suggested team names a {}: only members that take tasks are suggested",
                role.word()
            ));
        }
        let Some(meta) = harnesses.iter().find(|h| h.id == member.harness) else {
            return Err(format!("the suggested team names a harness this host does not know: {}", member.harness));
        };
        let designer = member.roles.contains(&MemberRole::Designer);
        if designer || member.designer {
            let alone = member.roles == [MemberRole::Designer] && member.designer;
            if !alone
                || !meta.capabilities.can_generate_images
                || member.model.is_some()
                || member.effort.is_some()
                || member.tier.is_some()
            {
                return Err("the suggested team's image designer is Codex's, with no model, effort or tier, and that role alone".to_owned());
            }
            if !named((MemberRole::Designer, None)) {
                return Err("the suggested team names the image designer slot twice".to_owned());
            }
            continue;
        }
        let (Some(tier), Some(_)) = (member.tier, &member.model) else {
            return Err("the suggested team names a member with no tier or no model".to_owned());
        };
        for role in &member.roles {
            if !named((*role, Some(tier))) {
                return Err(format!("the suggested team names the {} {} slot twice", tier.word(), role.word()));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cf_proto::board::SuggestedMember;

    fn harnesses() -> Vec<cf_harness::HarnessMeta> {
        cf_harness::all_meta()
    }

    #[test]
    fn the_shipped_team_is_read_and_checked_with_this_hosts_harness_names() {
        let team = suggested_team(&harnesses()).expect("the shipped team is checked");
        assert!(team.about.starts_with("The team ConsensFlow itself is built with"));
        let slots: Vec<(String, Vec<MemberRole>, Option<Tier>)> =
            team.members.iter().map(|one| (one.harness.clone(), one.roles.clone(), one.tier)).collect();
        assert_eq!(
            slots,
            [
                ("claude".to_owned(), vec![MemberRole::Worker], Some(Tier::Critical)),
                ("claude".to_owned(), vec![MemberRole::Worker], Some(Tier::Complex)),
                ("claude".to_owned(), vec![MemberRole::Frontend], Some(Tier::Standard)),
                (
                    "claude".to_owned(),
                    vec![MemberRole::Architect, MemberRole::Advisor, MemberRole::Reviewer],
                    Some(Tier::Critical)
                ),
                ("codex".to_owned(), vec![MemberRole::Reviewer], Some(Tier::Complex)),
                (
                    "codex".to_owned(),
                    vec![MemberRole::Researcher, MemberRole::Reviewer, MemberRole::Tester],
                    Some(Tier::Standard)
                ),
                ("codex".to_owned(), vec![MemberRole::Designer], None),
            ]
        );
    }

    /// Each model the shipped team names is one its harness lists, as the harness spells it:
    /// against the lists read live on the owner's Mac (`cf4 models <harness>`, saved with the
    /// proofs). A model no list holds is skipped by Suggest a team, and its slot stays empty.
    #[test]
    fn each_model_the_shipped_team_names_is_one_its_harness_lists() {
        let listed = |harness: &str| -> Vec<String> {
            let read = match harness {
                "claude" => include_str!("../../../proofs/TEAM/runs/model-reads/claude.txt"),
                "codex" => include_str!("../../../proofs/TEAM/runs/model-reads/codex.txt"),
                other => panic!("no saved read of {other}'s models"),
            };
            read.lines().filter_map(|line| line.split_whitespace().next()).map(str::to_owned).collect()
        };
        let team = suggested_team(&harnesses()).expect("the shipped team is checked");
        for member in team.members.iter().filter(|member| !member.designer) {
            let model = member.model.as_deref().expect("a member of the shipped team names its model");
            assert!(
                listed(&member.harness).iter().any(|id| id == model),
                "{}'s list has no {model}: {:?}",
                member.harness,
                listed(&member.harness)
            );
        }
    }

    #[test]
    fn a_team_with_a_coordinator_a_slot_named_twice_or_a_harness_not_known_is_refused() {
        let member = |harness: &str, tier: Option<Tier>, roles: &[MemberRole]| SuggestedMember {
            harness: harness.to_owned(),
            model: Some("m".to_owned()),
            effort: None,
            tier,
            roles: roles.to_vec(),
            designer: false,
        };
        let team = |members: Vec<SuggestedMember>| SuggestedTeam { about: String::new(), members };
        let all = harnesses();
        let refused = |members: Vec<SuggestedMember>| check(&team(members), &all).expect_err("refused");

        assert_eq!(
            refused(vec![member("claude", Some(Tier::Light), &[MemberRole::Lead])]),
            "the suggested team names a lead: only members that take tasks are suggested"
        );
        assert_eq!(
            refused(vec![member("cursor", Some(Tier::Light), &[MemberRole::Worker])]),
            "the suggested team names a harness this host does not know: cursor"
        );
        assert_eq!(
            refused(vec![
                member("claude", Some(Tier::Light), &[MemberRole::Worker]),
                member("codex", Some(Tier::Light), &[MemberRole::Tester, MemberRole::Worker])
            ]),
            "the suggested team names the light worker slot twice"
        );
        assert_eq!(
            refused(vec![member("claude", None, &[MemberRole::Worker])]),
            "the suggested team names a member with no tier or no model"
        );
        assert_eq!(
            refused(vec![member("claude", Some(Tier::Light), &[])]),
            "the suggested team names a member with no role"
        );
        let designer = |harness: &str, model: Option<&str>| SuggestedMember {
            harness: harness.to_owned(),
            model: model.map(str::to_owned),
            effort: None,
            tier: None,
            roles: vec![MemberRole::Designer],
            designer: true,
        };
        assert_eq!(
            refused(vec![designer("claude", None)]),
            "the suggested team's image designer is Codex's, with no model, effort or tier, and that role alone"
        );
        assert_eq!(
            refused(vec![designer("codex", Some("m"))]),
            "the suggested team's image designer is Codex's, with no model, effort or tier, and that role alone"
        );
        assert_eq!(
            refused(vec![designer("codex", None), designer("codex", None)]),
            "the suggested team names the image designer slot twice"
        );
        assert_eq!(
            refused(vec![member("codex", Some(Tier::Light), &[MemberRole::Designer])]),
            "the suggested team's image designer is Codex's, with no model, effort or tier, and that role alone"
        );
        assert!(check(
            &team(vec![member("claude", Some(Tier::Light), &[MemberRole::Worker]), designer("codex", None)]),
            &all
        )
        .is_ok());
    }
}
