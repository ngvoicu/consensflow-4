//! A member access check never runs the adapter's normal team launch.

pub struct AccessRequest<'a> {
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub args: &'a [String],
    pub prompt: &'a str,
}

pub struct AccessProbe {
    pub program: String,
    pub args: Vec<String>,
}

/// The host has already resolved model/effort overrides. Do not silently drop
/// extra arguments or let a resume, hook, file, or extension into the probe.
/// Adapters without a tool-free print mode decline the request.
pub(super) fn mode(id: &str, request: &AccessRequest<'_>) -> Option<(&'static [&'static str], &'static str)> {
    if !request.args.is_empty() || [request.model, request.effort].into_iter().flatten().any(|arg| arg.starts_with('-'))
    {
        return None;
    }
    Some(match id {
        "claude" => (
            &[
                "-p",
                "--tools",
                "",
                "--strict-mcp-config",
                "--no-chrome",
                "--no-session-persistence",
                "--disable-slash-commands",
                "--settings",
                r#"{"disableAllHooks":true,"autoMemoryEnabled":false}"#,
                "--output-format",
                "text",
            ],
            "--effort",
        ),
        "pi" => (
            &[
                "-p",
                "--no-session",
                "--no-extensions",
                "--no-tools",
                "--no-skills",
                "--no-context-files",
                "--no-prompt-templates",
                "--no-themes",
            ],
            "--thinking",
        ),
        _ => return None,
    })
}

pub(super) fn probe(id: &str, program: &str, request: &AccessRequest<'_>) -> Option<AccessProbe> {
    let (flags, effort) = mode(id, request)?;
    let mut args: Vec<_> = flags.iter().map(|s| (*s).to_owned()).collect();
    if let Some(model) = request.model {
        args.extend(["--model".into(), model.to_owned()]);
    }
    if let Some(value) = request.effort {
        args.extend([effort.into(), value.to_owned()]);
    }
    args.push(request.prompt.to_owned());
    Some(AccessProbe { program: program.to_owned(), args })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_use_the_current_pick_once_and_disable_tools_and_persistence() {
        let request = AccessRequest { model: Some("selected"), effort: Some("high"), args: &[], prompt: "challenge" };
        for (id, effort, isolated) in [
            ("claude", "--effort", ["--tools", "", "--strict-mcp-config", "--no-session-persistence"]),
            ("pi", "--thinking", ["--no-tools", "--no-session", "--no-extensions", "--no-context-files"]),
        ] {
            let harness = crate::by_id(id).unwrap();
            assert!(harness.supports_access_probe(&request));
            let probe = harness.access_probe(&request).unwrap();
            assert_eq!(probe.program, harness.program());
            assert!(probe.args.ends_with(&["--model", "selected", effort, "high", "challenge"].map(str::to_owned)));
            assert!(isolated.iter().all(|flag| probe.args.iter().any(|arg| arg == flag)));
            assert_eq!(probe.args.iter().filter(|arg| *arg == "challenge").count(), 1);
        }
    }

    #[test]
    fn unknown_arguments_and_previous_sessions_fail_closed() {
        for harness in crate::all() {
            for arg in ["--resume", "--hooks", "--extension", "--settings", "--add-dir"] {
                let request = AccessRequest {
                    model: None,
                    effort: None,
                    args: &[arg.to_owned(), "old".into()],
                    prompt: "challenge",
                };
                assert!(!harness.supports_access_probe(&request));
                assert!(harness.access_probe(&request).is_none());
            }
        }
    }
}
