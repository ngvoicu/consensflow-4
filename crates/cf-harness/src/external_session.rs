//! Syntax only. The host must also verify the session's existence and project folder.

use crate::session_role::SESSION_ID_MAX_LEN;

pub(crate) fn hyphenated_uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// Normalize UUIDs so case variants cannot claim the same session twice. Pi and Devin
/// names are case-sensitive. Never accept a file name or a CLI option in place of an ID.
pub fn validate_external_session_id(harness_id: &str, raw: &str) -> Result<String, &'static str> {
    if raw.chars().any(char::is_control) {
        return Err("session ID contains a control character");
    }
    let id = raw.trim();
    if id.is_empty() || id.len() > SESSION_ID_MAX_LEN || !id.is_ascii() {
        return Err("session ID must contain 1 to 200 ASCII characters");
    }
    match harness_id {
        "claude" | "codex" | "agy" | "muse" => {
            if !hyphenated_uuid(id) {
                return Err("session ID must be a hyphenated UUID");
            }
            Ok(id.to_ascii_lowercase())
        }
        "pi" | "devin" => {
            let pi = harness_id == "pi";
            let valid = id.as_bytes()[0].is_ascii_alphanumeric()
                && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-') || (pi && b == b'.'))
                && (!pi
                    || (id.as_bytes()[id.len() - 1].is_ascii_alphanumeric()
                        && !id.contains("..")
                        && !id.to_ascii_lowercase().ends_with(".jsonl")));
            if !valid {
                return Err("invalid session ID for this harness");
            }
            Ok(id.to_owned())
        }
        _ => Err("this harness cannot continue an external session"),
    }
}

#[cfg(test)]
mod tests {
    use super::validate_external_session_id as validate;

    #[test]
    fn only_complete_hyphenated_uuids_for_uuid_harnesses() {
        for harness in ["claude", "codex", "agy", "muse"] {
            for id in ["0d6f4f3e-1111-4222-8333-444455556666", "019bca11-1234-7abc-8000-0123456789ab"] {
                assert_eq!(validate(harness, &format!(" {} ", id.to_uppercase())).unwrap(), id);
                for bad in [id.replace('-', ""), id.replacen('-', "a", 1), id.replace('1', "g"), format!("{id}\n")] {
                    assert!(validate(harness, &bad).is_err(), "{bad:?}");
                }
            }
        }
        assert!(validate("unknown", "0d6f4f3e-1111-4222-8333-444455556666").is_err());
    }

    #[test]
    fn pi_and_devin_preserve_names_and_use_distinct_alphabets() {
        for harness in ["pi", "devin"] {
            for id in ["X", "5", "Some_name-1", &"a".repeat(200)] {
                assert_eq!(validate(harness, &format!("  {id}  ")).unwrap(), id);
            }
            assert!(validate(harness, &"a".repeat(201)).is_err());
        }
        assert_eq!(validate("pi", "a.3_b-9").unwrap(), "a.3_b-9");
        assert!(validate("devin", "a.3_b-9").is_err());
        for id in ["a-", "a_"] {
            assert_eq!(validate("devin", id).unwrap(), id);
            assert!(validate("pi", id).is_err());
        }
    }

    #[test]
    fn reject_paths_options_controls_and_shell_syntax() {
        for harness in crate::all() {
            for id in [
                "", " ", "name\0", "a\tb", "\tabc", "a\r", "b\n", "a b", "é", "a/b", r"a\b", "-x", "_x", ".x", "a..b",
                "x.", "a.jsonl", "a.JsOnL", "a;$b", "a|b", "a'b", "a*b", "a&b", "a\u{7f}",
            ] {
                assert!(validate(harness.id(), id).is_err(), "{} {id:?}", harness.id());
            }
        }
    }
}
