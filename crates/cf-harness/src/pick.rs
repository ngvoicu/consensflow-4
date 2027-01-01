//! A member's own arguments that name its model or its effort, or that would undo what the
//! adapter sets itself (the harness's "don't ask" mode and the project folder's trust).
//!
//! Before models were picked from each harness's list, a member's model and effort could only
//! be given in its own arguments (`--thinking low` for Pi, `-c model_reasoning_effort="low"`
//! for Codex). Those arguments come last in a launch, so what they name is what the harness
//! runs on. [`own_pick`] reads them out, with each harness's spellings ([`PickFlags`], from
//! each harness's own `--help`), and leaves the rest of the arguments as they are, in their
//! order: the host then shows what the harness runs on, and passes the model and the effort
//! once, as the adapter passes a picked one. A harness given one option twice may refuse to
//! start (Muse Code refuses a clashing `-c` key), and none is.
//!
//! What the adapter sets itself stays in the arguments the member keeps, shown and saved as
//! the person gave them (`m-3434`): it is dropped from a launch only ([`take_out`] of
//! [`PickFlags::fixed`]). What the adapter merges with its own ([`PickFlags::merged`]) reaches
//! the adapter, which takes it up in its launch (`m-3430`).
//!
//! What says which conversation the harness is to be in ([`ConversationFlags`]) stays in a member's
//! arguments too: it goes only from those of its copy in another thread ([`without_conversation`]).

/// Options of a harness's, by how each takes its value.
#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    /// Options that take a value: `--x v` or `--x=v`.
    pub valued: &'static [&'static str],
    /// Options whose value may be left out (Devin's `--export [PATH]`): the next word is the
    /// option's only where it is no option itself.
    pub optional: &'static [&'static str],
    /// Options that take none.
    pub flags: &'static [&'static str],
    /// Settings of the harness's [`PickFlags::setting`] (`-c key=value`): the key itself, or one
    /// inside it (`projects` is also `projects."/p".trust_level`).
    pub settings: &'static [&'static str],
}

/// How a harness is told its model and its effort on its command line.
#[derive(Debug, Clone, Copy, Default)]
pub struct PickFlags {
    /// Options that take the model: `--model m` or `--model=m`.
    pub model: &'static [&'static str],
    /// A short model option whose value can directly follow it (`-mNAME`).
    pub attached_model: Option<&'static str>,
    /// Options that take the effort.
    pub effort: &'static [&'static str],
    /// An option naming where the harness looks the model up, read with the model only (Pi's
    /// `--provider p --model m` is its `p/m`); alone, it is left as it is.
    pub provider: Option<&'static str>,
    /// Options that set one of the harness's settings for the run, as `key=value` (Codex's
    /// and Muse Code's `-c`).
    pub setting: &'static [&'static str],
    /// The settings that name the model and the effort.
    pub model_setting: Option<&'static str>,
    pub effort_setting: Option<&'static str>,
    /// Efforts a model may carry after a colon (Pi's `--model sonnet:high`). A model whose
    /// name has another colon in it keeps it (`llama3:8b`).
    pub effort_after_model: &'static [&'static str],
    /// What the adapter always sets itself, so that no team member asks before it acts and
    /// each trusts the project's folder: a member's own of these is dropped from each launch,
    /// with its value. ConsensFlow 4 has no "ask before acting" (the owner, 2026-12-02).
    pub fixed: Options,
    /// What the adapter merges with its own at a launch (the person's own settings, hooks or
    /// instructions): the adapter takes it up. Where a member's arguments go along to another
    /// harness (a Switch), it is dropped with [`PickFlags::fixed`], as the other harness
    /// reads it otherwise, or not at all.
    pub merged: Options,
}

/// How a harness is told on its command line which conversation it is to be in, or that it keeps
/// none.
#[derive(Debug, Clone, Copy, Default)]
pub struct ConversationFlags {
    /// Options that take the conversation. The next word is the option's only where it is no option
    /// itself: many offer a pick when they stand alone, and no conversation's name begins with a dash.
    pub named: &'static [&'static str],
    /// Those of `named` whose conversation may be joined to them, as in `-rTITLE`.
    pub attached: &'static [&'static str],
    /// Options that take none.
    pub flags: &'static [&'static str],
    /// Commands (Codex's `resume`), before or after its options. The session is the first word after
    /// one that is no option nor an option's value; with `--last` there is none.
    pub commands: &'static [&'static str],
    /// Options that only those commands take.
    pub command_flags: &'static [&'static str],
    /// The harness's other options that take a value, which is neither a command nor a session. Read
    /// only for a harness with such commands.
    pub valued: &'static [&'static str],
}

/// One option of a member's own, taken out of its arguments ([`take_out`]): the option, or a
/// setting's key, and its value, as it was given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Taken {
    pub name: String,
    pub value: Option<String>,
}

/// What a member's own arguments say of its model and effort, and the rest of them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OwnPick {
    /// The model as `--model` takes it, where the arguments name one.
    pub model: Option<String>,
    pub effort: Option<String>,
    /// The arguments that name neither, as they were, in their order.
    pub rest: Vec<String>,
}

/// One option of `options` at `args[at]`: its value and how many words it took. A value that
/// is not there leaves the option as it is.
fn value_at<'a>(args: &'a [String], at: usize, options: &[&str]) -> Option<(&'a str, usize)> {
    let arg = args[at].as_str();
    options.iter().find_map(|option| {
        if arg == *option {
            args.get(at + 1).map(|value| (value.as_str(), 2))
        } else {
            arg.strip_prefix(option).and_then(|rest| rest.strip_prefix('=')).map(|value| (value, 1))
        }
    })
}

/// Codex and Muse also accept `-ckey=value`. Only a declared short setting flag can
/// take an attached key, and the key must have a value separator.
fn setting_at<'a>(flags: &PickFlags, args: &'a [String], at: usize) -> Option<(&'a str, &'a str, usize)> {
    let (setting, took) = value_at(args, at, flags.setting).or_else(|| {
        let attached = args[at].strip_prefix("-c")?;
        (flags.setting.contains(&"-c") && attached.contains('=')).then_some((attached, 1))
    })?;
    let (key, value) = setting.split_once('=').unwrap_or((setting, ""));
    Some((key.trim(), value, took))
}

/// The option of `options` at `args[at]`, and how many words it took.
fn option_at(flags: &PickFlags, options: &Options, args: &[String], at: usize) -> Option<(Taken, usize)> {
    let arg = args[at].as_str();
    let taken = |name: &str, value: Option<&str>| Taken { name: name.to_owned(), value: value.map(str::to_owned) };
    for option in options.valued {
        if let Some((value, took)) = value_at(args, at, &[option]) {
            return Some((taken(option, Some(value)), took));
        }
    }
    for option in options.optional {
        if arg == *option {
            let value = args.get(at + 1).map(String::as_str).filter(|next| !next.starts_with('-'));
            return Some((taken(option, value), 1 + usize::from(value.is_some())));
        }
        if let Some(value) = arg.strip_prefix(option).and_then(|rest| rest.strip_prefix('=')) {
            return Some((taken(option, Some(value)), 1));
        }
    }
    if let Some(flag) = options.flags.iter().find(|flag| crate::is_option(arg, flag)) {
        return Some((taken(flag, None), 1));
    }
    let (key, value, took) = setting_at(flags, args, at)?;
    let named = |name: &&str| key == *name || key.strip_prefix(name).is_some_and(|inner| inner.starts_with('.'));
    options.settings.iter().any(named).then(|| (taken(key, Some(value)), took))
}

/// Takes the options of `options` out of a member's own arguments, each with its value, in
/// their order, and leaves the rest as they are. What follows a bare `--` is no option, and
/// stays.
pub fn take_out(flags: &PickFlags, options: &Options, args: &[String]) -> (Vec<Taken>, Vec<String>) {
    let end = args.iter().position(|arg| arg == "--").unwrap_or(args.len());
    let mut taken = Vec::new();
    let mut rest = Vec::new();
    let mut at = 0;
    while at < end {
        if let Some((option, took)) = option_at(flags, options, &args[..end], at) {
            taken.push(option);
            at += took;
        } else {
            rest.push(args[at].clone());
            at += 1;
        }
    }
    rest.extend(args[end..].iter().cloned());
    (taken, rest)
}

/// A member's own arguments as a launch passes them on: what the adapter sets itself
/// ([`PickFlags::fixed`]) is dropped.
pub fn drop_fixed(flags: &PickFlags, args: &[String]) -> Vec<String> {
    take_out(flags, &flags.fixed, args).1
}

/// A member's own arguments without what says which conversation the harness is to be in, the rest
/// as they were; none where nothing says so. What follows a bare `--` is no option, and stays.
pub fn without_conversation(flags: &ConversationFlags, args: &[String]) -> Option<Vec<String>> {
    let end = args.iter().position(|arg| arg == "--").unwrap_or(args.len());
    let (args, after) = args.split_at(end);
    let options = Options { optional: flags.named, flags: flags.flags, ..Default::default() };
    let attached =
        |arg: &str| flags.attached.iter().any(|flag| arg.strip_prefix(flag).is_some_and(|rest| !rest.is_empty()));
    let mut rest = Vec::new();
    let mut found = false;
    let mut in_command = false;
    let mut session_next = false;
    let mut at = 0;
    while at < args.len() {
        let arg = args[at].as_str();
        if let Some((_, took)) = option_at(&PickFlags::default(), &options, args, at) {
            found = true;
            at += took;
        } else if attached(arg) {
            found = true;
            at += 1;
        } else if !in_command && flags.commands.contains(&arg) {
            found = true;
            in_command = true;
            session_next = !args.iter().any(|arg| arg == "--last");
            at += 1;
        } else if in_command && flags.command_flags.contains(&arg) {
            at += 1;
        } else if session_next && !arg.starts_with('-') {
            session_next = false;
            at += 1;
        } else {
            let took = if flags.valued.contains(&arg) { 2 } else { 1 };
            rest.extend(args[at..].iter().take(took).cloned());
            at += took;
        }
    }
    rest.extend_from_slice(after);
    found.then_some(rest)
}

/// A setting's value as TOML writes a string, or as it is.
fn unquoted(value: &str) -> &str {
    for quote in ['"', '\''] {
        if let Some(inner) = value.strip_prefix(quote).and_then(|rest| rest.strip_suffix(quote)) {
            return inner;
        }
    }
    value
}

/// Reads a member's own arguments for its model and its effort. Where one is named twice,
/// the last is what the harness takes. What follows a bare `--` is no option, and stays. An
/// option the adapter sets itself or merges with its own stays too, with its value, which is
/// never read as a model or an effort.
pub fn own_pick(flags: &PickFlags, args: &[String]) -> OwnPick {
    let end = args.iter().position(|arg| arg == "--").unwrap_or(args.len());
    let mut model = None;
    let mut effort = None;
    let mut provider = None;
    let mut provider_at = Vec::new();
    let mut rest = Vec::new();
    let mut at = 0;
    while at < end {
        if let Some((value, took)) = value_at(&args[..end], at, flags.model) {
            model = Some(value.to_owned());
            at += took;
        } else if let Some(value) =
            flags.attached_model.and_then(|flag| args[at].strip_prefix(flag)).filter(|value| !value.is_empty())
        {
            model = Some(value.to_owned());
            at += 1;
        } else if let Some((value, took)) = value_at(&args[..end], at, flags.effort) {
            effort = Some(value.to_owned());
            at += took;
        } else if let Some((value, took)) = flags.provider.and_then(|option| value_at(&args[..end], at, &[option])) {
            provider = Some(value.to_owned());
            // Left where it was, unless a model is named with it.
            provider_at.push(rest.len());
            rest.extend(args[at..at + took].iter().cloned());
            at += took;
        } else if let Some((_, took)) = option_at(flags, &flags.fixed, &args[..end], at)
            .or_else(|| option_at(flags, &flags.merged, &args[..end], at))
        {
            rest.extend(args[at..at + took].iter().cloned());
            at += took;
        } else if let Some((key, value, took)) = setting_at(flags, &args[..end], at) {
            if flags.model_setting == Some(key) {
                model = Some(unquoted(value.trim()).to_owned());
            } else if flags.effort_setting == Some(key) {
                effort = Some(unquoted(value.trim()).to_owned());
            } else {
                rest.extend(args[at..at + took].iter().cloned());
            }
            at += took;
        } else {
            rest.push(args[at].clone());
            at += 1;
        }
    }
    rest.extend(args[end..].iter().cloned());
    if let Some(named) = model.as_mut() {
        if let Some((name, after)) = named.rsplit_once(':') {
            if flags.effort_after_model.contains(&after) {
                if effort.is_none() {
                    effort = Some(after.to_owned());
                }
                *named = name.to_owned();
            }
        }
        if let Some(provider) = provider {
            if !named.contains('/') {
                *named = format!("{provider}/{named}");
            }
            // The provider is the model's now: its words go, from the last back.
            for start in provider_at.into_iter().rev() {
                let took = if rest[start].contains('=') { 1 } else { 2 };
                rest.drain(start..start + took);
            }
        }
    }
    OwnPick { model, effort, rest }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split(' ').filter(|word| !word.is_empty()).map(str::to_owned).collect()
    }

    const FLAGS: PickFlags = PickFlags {
        model: &["--model", "-m"],
        attached_model: None,
        effort: &["--effort"],
        provider: Some("--provider"),
        setting: &["-c", "--config"],
        model_setting: Some("model"),
        effort_setting: Some("model_reasoning_effort"),
        effort_after_model: &["low", "high"],
        fixed: Options {
            valued: &["--mode"],
            optional: &["--trust"],
            flags: &["--yolo"],
            settings: &["approval_policy"],
        },
        merged: Options { valued: &["--settings"], optional: &["--export"], flags: &["-na"], settings: &["hooks"] },
    };

    #[test]
    fn what_the_adapter_sets_itself_is_kept_and_dropped_from_a_launch_only_with_its_value() {
        let own = words("--keep --mode ask --yolo -c approval_policy=never --mode=plan -c x=1 --yolo=1 -c approval_policy.inner=1 -c approval_policy_x=1 -- --mode ask");
        // Kept as the person gave it (`m-3434`).
        assert_eq!(own_pick(&FLAGS, &own).rest, own);
        assert_eq!(drop_fixed(&FLAGS, &own), words("--keep -c x=1 -c approval_policy_x=1 -- --mode ask"));
    }

    #[test]
    fn an_option_whose_value_may_be_left_out_takes_the_next_word_only_where_it_is_no_option() {
        // `m-3430` L6: `--trust` took `--mode`, and `plan` was left as a stray word.
        assert_eq!(drop_fixed(&FLAGS, &words("--trust --mode plan --keep")), words("--keep"));
        assert_eq!(drop_fixed(&FLAGS, &words("--trust false --keep --trust=true --trust")), words("--keep"));
        let read = own_pick(&FLAGS, &words("--export --model m --export out.json"));
        assert_eq!(read.model.as_deref(), Some("m"));
        assert_eq!(read.rest, words("--export --export out.json"));
    }

    #[test]
    fn what_the_adapter_merges_is_taken_out_with_its_value_in_its_order() {
        let own = words(
            "--settings a.json --keep -na --export -c hooks.Stop=[] --settings={} -c x=1 --export out -- --settings b",
        );
        let (taken, rest) = take_out(&FLAGS, &FLAGS.merged, &own);
        let named = |name: &str, value: Option<&str>| Taken { name: name.to_owned(), value: value.map(str::to_owned) };
        assert_eq!(
            taken,
            [
                named("--settings", Some("a.json")),
                named("-na", None),
                named("--export", None),
                named("hooks.Stop", Some("[]")),
                named("--settings", Some("{}")),
                named("--export", Some("out")),
            ]
        );
        assert_eq!(rest, words("--keep -c x=1 -- --settings b"));
        // Kept by the launch, which leaves it to the adapter.
        assert_eq!(drop_fixed(&FLAGS, &own), own);
    }

    #[test]
    fn the_model_and_the_effort_are_read_out_and_the_rest_stays_in_its_order() {
        let read = own_pick(&FLAGS, &words("--keep 1 --model m-2 --verbose --effort=high -c x=1 tail"));
        assert_eq!(read.model.as_deref(), Some("m-2"));
        assert_eq!(read.effort.as_deref(), Some("high"));
        assert_eq!(read.rest, words("--keep 1 --verbose -c x=1 tail"));
    }

    #[test]
    fn the_last_one_named_is_the_one_taken() {
        let read = own_pick(&FLAGS, &words("-m first --model=second"));
        assert_eq!(read.model.as_deref(), Some("second"));
        assert!(read.rest.is_empty());
    }

    #[test]
    fn a_setting_names_them_as_toml_writes_them() {
        let read = own_pick(
            &FLAGS,
            &[
                "-c".to_owned(),
                "model_reasoning_effort=\"low\"".to_owned(),
                "--config=model='o3'".to_owned(),
                "-c".to_owned(),
                "sandbox=x".to_owned(),
            ],
        );
        assert_eq!((read.model.as_deref(), read.effort.as_deref()), (Some("o3"), Some("low")));
        assert_eq!(read.rest, ["-c", "sandbox=x"]);
    }

    #[test]
    fn attached_settings_follow_the_same_pick_and_filter_rules_as_split_settings() {
        let own = words("-cmodel=small -cmodel_reasoning_effort=high -capproval_policy=never -chooks.Start=[] -cx=1");
        let read = own_pick(&FLAGS, &own);
        assert_eq!(read.model.as_deref(), Some("small"));
        assert_eq!(read.effort.as_deref(), Some("high"));
        assert_eq!(read.rest, own[2..]);
        let launch = drop_fixed(&FLAGS, &read.rest);
        assert_eq!(launch, own[3..]);
        let (hooks, rest) = take_out(&FLAGS, &FLAGS.merged, &launch);
        assert_eq!(hooks, [Taken { name: "hooks.Start".into(), value: Some("[]".into()) }]);
        assert_eq!(rest, ["-cx=1"]);

        let other = words("--configmodel=x -cmodel -- -cmodel=prompt -capproval_policy=never");
        assert_eq!(own_pick(&FLAGS, &other).rest, other);
        assert_eq!(drop_fixed(&FLAGS, &other), other);
        let long_only = PickFlags { setting: &["--config"], ..FLAGS };
        assert_eq!(own_pick(&long_only, &own).rest, own);
        assert_eq!(drop_fixed(&long_only, &own), own);
    }

    #[test]
    fn nothing_after_a_bare_double_dash_is_read() {
        let read = own_pick(&FLAGS, &words("--verbose -- --model m"));
        assert_eq!(read.model, None);
        assert_eq!(read.rest, words("--verbose -- --model m"));
    }

    #[test]
    fn an_option_with_no_value_is_left_as_it_is() {
        let read = own_pick(&FLAGS, &words("--verbose --model"));
        assert_eq!(read.model, None);
        assert_eq!(read.rest, words("--verbose --model"));
    }

    #[test]
    fn a_provider_is_the_models_only_with_a_model() {
        let read = own_pick(&FLAGS, &words("--provider openai --keep --model gpt"));
        assert_eq!(read.model.as_deref(), Some("openai/gpt"));
        assert_eq!(read.rest, words("--keep"));
        let read = own_pick(&FLAGS, &words("--provider=openai --model anthropic/fable"));
        assert_eq!(read.model.as_deref(), Some("anthropic/fable"));
        assert!(read.rest.is_empty());
        let alone = own_pick(&FLAGS, &words("--provider openai --keep"));
        assert_eq!(alone.model, None);
        assert_eq!(alone.rest, words("--provider openai --keep"));
    }

    #[test]
    fn an_effort_after_the_models_colon_is_read_and_another_colon_is_the_models() {
        let read = own_pick(&FLAGS, &words("--model sonnet:high"));
        assert_eq!((read.model.as_deref(), read.effort.as_deref()), (Some("sonnet"), Some("high")));
        let read = own_pick(&FLAGS, &words("--model llama3:8b"));
        assert_eq!((read.model.as_deref(), read.effort), (Some("llama3:8b"), None));
        // An effort of its own wins over the one after the colon.
        let read = own_pick(&FLAGS, &words("--effort low --model sonnet:high"));
        assert_eq!((read.model.as_deref(), read.effort.as_deref()), (Some("sonnet"), Some("low")));
    }
}
