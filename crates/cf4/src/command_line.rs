//! A `cf4` command line as its words, options and text, before any command reads it.

use std::path::PathBuf;

/// External source for a command's text payload (`--file <path>` or `-` stdin, `ARCH-19`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextSource {
    File(PathBuf),
    Stdin,
}

/// The options every command takes: which host, which project, which remote machine, and how to print.
const EVERYWHERE_VALUES: &[&str] = &["--socket", "--project", "--machine"];
const EVERYWHERE_SWITCHES: &[&str] = &["--json"];

/// What a command takes beside its words: its own options, and where its free text begins
/// among its words, if it takes any. A word that is none of its options is a word: free
/// text may hold anything, the name of another command's option included.
#[derive(Clone, Copy, Default)]
pub(crate) struct Shape {
    pub(crate) values: &'static [&'static str],
    /// Those of `values` that may be given more than once, each time adding one more.
    pub(crate) repeatable: &'static [&'static str],
    pub(crate) switches: &'static [&'static str],
    pub(crate) text_from: Option<usize>,
    /// True when the word at `text_from` may be an optional task ID (`T-<n>`), so an option
    /// directly after that task ID precedes the free text rather than standing inside it.
    pub(crate) optional_task_before_text: bool,
    /// Set for a command whose words may be private (`cf4 spec`): nothing written on its line
    /// is said back in an error, and the command is named so.
    pub(crate) said_as: Option<&'static str>,
}

/// A command line, read once from left to right.
///
/// Before a bare `--`, a word that begins with two dashes is an option: one every command
/// takes, one of this command's own, or `--help`. Any other is refused, a mistyped
/// `--projet` among them: left as a word of the text, the command ran on another project
/// with the option's name in what it wrote. An option's value is the word after it,
/// whatever that word looks like (`--brief "--json"` is a brief; so is `--brief --`), or
/// what follows its `=`. After `--`, every word is a word.
pub(crate) struct Line {
    options: Vec<(&'static str, String)>,
    switches: Vec<&'static str>,
    help: bool,
    pub(crate) words: Vec<String>,
    /// What came after `--`, when there was one.
    pub(crate) after: Vec<String>,
    /// The words, with what came after `--`: all of it is what the command is about. Some commands
    /// read what comes after `--` as something of its own (the harness's arguments of a member).
    pub(crate) all: Vec<String>,
    /// The command as it was written, for what is said of it afterwards.
    pub(crate) written: String,
    /// Where the command's text is to be read from, when it is not on the line itself.
    pub(crate) text_source: Option<TextSource>,
}

fn is_option(word: &str) -> bool {
    word.len() > 2 && word.starts_with("--")
}

impl Line {
    /// Reads `args`, the options of the command they name as `shape_of` has them.
    pub(crate) fn read(args: &[String], shape_of: impl Fn(&[&str]) -> Shape) -> Result<Self, String> {
        // The command is named by its first words, wherever the options that every command takes
        // stand, or its own (`cf4 rules --set House show`); what it takes beside them is known from
        // there.
        let mut verb: Vec<&str> = Vec::new();
        let mut words = args.iter();
        while let Some(word) = words.next() {
            if word == "--" || verb.len() == 2 {
                break;
            }
            let name = word.split_once('=').map_or(word.as_str(), |(name, _)| name);
            if EVERYWHERE_VALUES.contains(&name) || (is_option(word) && shape_of(&verb).values.contains(&name)) {
                if name == word {
                    words.next();
                }
            } else if !is_option(word) {
                verb.push(word);
            }
        }
        Self::read_as(args, shape_of(&verb), &verb.join(" "))
    }

    fn read_as(args: &[String], shape: Shape, written: &str) -> Result<Self, String> {
        let written = shape.said_as.unwrap_or(written);
        let mut line = Line {
            options: Vec::new(),
            switches: Vec::new(),
            help: false,
            words: Vec::new(),
            after: Vec::new(),
            all: Vec::new(),
            written: String::new(),
            text_source: None,
        };
        // One of the command's own options that stood after its free text had begun, and
        // how many words there were before it: more words after it, and it stands inside
        // the text.
        let mut in_text: Option<(&'static str, usize)> = None;
        let mut rest = args.iter();
        while let Some(word) = rest.next() {
            if word == "--" {
                line.after = rest.cloned().collect();
                break;
            }
            if !is_option(word) {
                line.words.push(word.clone());
                continue;
            }
            let (name, joined) = match word.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (word.as_str(), None),
            };
            let among = |names: &'static [&'static str]| names.iter().copied().find(|known| *known == name);
            let everywhere = among(EVERYWHERE_VALUES).or(among(EVERYWHERE_SWITCHES)).is_some() || name == "--help";
            let text_began = shape.text_from.is_some_and(|from| {
                let effective_from = if shape.optional_task_before_text
                    && line.words.get(from).is_some_and(|word| looks_like_a_task(word))
                {
                    from + 1
                } else {
                    from
                };
                line.words.len() > effective_from
            });
            // After the text has begun, one of the options every command takes may be a
            // word of the text: an agent that reports on `--json` writes it there. Taken
            // for the option, the text would go out without it and nobody would know.
            if everywhere && text_began {
                return Err(format!(
                    "{name} stands after the text began: is it an option, or a word of the \
                     text? An option goes before the text: cf4 {name} … {written} …. Text \
                     that holds {name} goes after --: cf4 {written} -- <text>"
                ));
            }
            // A switch takes no value. One written with one is most likely the beginning of
            // a quoted text (`'--help=warnings now lists …'`): it is not run as the switch,
            // and how to write it as text is said.
            let no_value = |switch: &str| match shape.said_as {
                Some(_) => format!("{switch} takes no value: cf4 {written} takes it alone"),
                None => format!(
                    "{switch} takes no value. If {word:?} is text, put it after --: cf4 \
                     {written} -- <text>"
                ),
            };
            if name == "--help" {
                if joined.is_some() {
                    return Err(no_value("--help"));
                }
                line.help = true;
                continue;
            }
            let option = if let Some(option) = among(EVERYWHERE_VALUES).or(among(shape.values)) {
                let value = match joined {
                    Some(value) => value.to_owned(),
                    None => rest.next().ok_or_else(|| format!("{option} needs a value"))?.clone(),
                };
                if line.options.iter().any(|(given, _)| *given == option) && !shape.repeatable.contains(&option) {
                    return Err(format!("{option} is given twice"));
                }
                line.options.push((option, value));
                option
            } else if let Some(switch) = among(EVERYWHERE_SWITCHES).or(among(shape.switches)) {
                if joined.is_some() {
                    return Err(no_value(switch));
                }
                if line.switches.contains(&switch) {
                    return Err(format!("{switch} is given twice"));
                }
                line.switches.push(switch);
                switch
            } else if shape.said_as.is_some() {
                return Err(format!("cf4 {written} has no option by that name"));
            } else {
                return Err(format!(
                    "{name} is not an option of cf4 {written}. If it is a word of the text, \
                     put the text after --: cf4 {written} -- <text>"
                ));
            };
            if text_began {
                in_text.get_or_insert((option, line.words.len()));
            }
        }
        // One of the command's own options before the text or after it is the option. With
        // text on both sides it may be a word of the text.
        if let Some((option, _)) = in_text.filter(|(_, words)| line.words.len() > *words) {
            return Err(format!(
                "{option} stands inside the text: is it an option, or a word of the text? \
                 Write the option before the text or after it; text that holds {option} \
                 goes after --: cf4 {written} -- <text>"
            ));
        }
        line.all = [line.words.as_slice(), line.after.as_slice()].concat();
        line.written = line.words.iter().take(2).cloned().collect::<Vec<_>>().join(" ");
        Ok(line)
    }

    /// Takes an option's value, if the option was given.
    pub(crate) fn option(&mut self, name: &str) -> Option<String> {
        let at = self.options.iter().position(|(given, _)| *given == name)?;
        Some(self.options.remove(at).1)
    }

    /// Takes an option's value as `read` has it, if the option was given.
    pub(crate) fn option_as<T>(
        &mut self,
        name: &str,
        read: impl FnOnce(&str) -> Result<T, String>,
    ) -> Result<Option<T>, String> {
        self.option(name).map(|value| read(&value)).transpose()
    }

    /// Takes every value of a repeatable option, in the order given.
    pub(crate) fn every(&mut self, name: &str) -> Vec<String> {
        let mut taken = Vec::new();
        self.options.retain(|(given, value)| {
            let this = *given == name;
            if this {
                taken.push(value.clone());
            }
            !this
        });
        taken
    }

    /// Takes a switch, and says whether it was given.
    pub(crate) fn switch(&mut self, name: &str) -> bool {
        match self.switches.iter().position(|given| *given == name) {
            Some(at) => {
                self.switches.remove(at);
                true
            }
            None => false,
        }
    }

    /// An option or a switch that was given and not taken.
    pub(crate) fn unread(&self) -> Option<&'static str> {
        self.options.first().map(|(name, _)| *name).or_else(|| self.switches.first().copied())
    }

    /// The command's text from its word `at` on, `-` for stdin, or `--file <path>` in its place.
    pub(crate) fn text_from(&mut self, at: usize, what: &str, required: bool) -> Result<String, String> {
        let file = self.option("--file");
        let (before, after) = match self.words.get(at..) {
            Some(before) => (before, self.after.as_slice()),
            None => (&[][..], self.after.get(at - self.words.len()..).unwrap_or(&[])),
        };
        let (text, source) = parse_text_or_source(before, after, file, what, required)?;
        self.text_source = source;
        Ok(text)
    }

    /// The command's text from its word `at` on, and the task that may be named before it. Named
    /// before `--` only: after it every word is the text's, one that looks like a task's name too.
    pub(crate) fn task_and_text(&mut self, at: usize, what: &str) -> Result<(Option<String>, String), String> {
        let file = self.option("--file");
        let before = self.words.get(at..).unwrap_or(&[]);
        let (task_id, before) = match before.split_first() {
            Some((first, more))
                if looks_like_a_task(first) && (file.is_some() || !(more.is_empty() && self.after.is_empty())) =>
            {
                (Some(first.clone()), more)
            }
            _ => (None, before),
        };
        let (text, source) = parse_text_or_source(before, &self.after, file, what, true)?;
        self.text_source = source;
        Ok((task_id, text))
    }

    /// The command's text given with `flag`: inline, from stdin (`flag -`), or from `--file <path>`;
    /// never two of them. Text read from stdin or a file is read before the call is sent.
    pub(crate) fn text_option(&mut self, flag: &str) -> Result<Option<String>, String> {
        let (inline, file) = (self.option(flag), self.option("--file"));
        if inline.is_some() && file.is_some() {
            return Err(format!("pass {flag} or --file, not both"));
        }
        if let Some(path) = file {
            self.text_source = Some(file_source(path)?);
            return Ok(None);
        }
        if inline.as_deref() == Some("-") {
            self.text_source = Some(TextSource::Stdin);
            return Ok(None);
        }
        Ok(inline)
    }

    /// Whether help was asked for: `--help` before any text, or `-h` as the one word after
    /// the command's name. Never run as the command with "--help" for its text.
    pub(crate) fn asks_for_help(&self) -> bool {
        let named = match self.words.first().map(String::as_str) {
            Some(
                "project" | "team" | "task" | "host" | "memory" | "spec" | "consensus" | "routine" | "rules"
                | "browser" | "desktop",
            ) => 2,
            _ => 1,
        };
        self.help
            || (self.after.is_empty()
                && (2..=named + 1).contains(&self.words.len())
                && self.words.last().is_some_and(|word| word == "-h"))
    }
}

/// What is said of a command there is not.
pub(crate) fn unknown_command(verb: &[&str]) -> String {
    format!("cf4 has no command {:?}", verb.join(" "))
}

pub(crate) fn text_of(words: &[String], what: &str) -> Result<String, String> {
    let text = words.join(" ");
    if text.trim().is_empty() {
        Err(format!("{what} is missing"))
    } else {
        Ok(text)
    }
}

pub(crate) fn one<'a>(words: &'a [String], at: usize, what: &str) -> Result<&'a str, String> {
    words.get(at).map(String::as_str).filter(|word| !word.is_empty()).ok_or_else(|| format!("{what} is missing"))
}

pub(crate) fn looks_like_a_task(word: &str) -> bool {
    let rest = word.strip_prefix("T-").or_else(|| word.strip_prefix("t-"));
    rest.is_some_and(|digits| !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()))
}

/// A command that takes just so many words takes no more: one left over was meant for
/// something, and the command is not run without it.
pub(crate) fn no_more(words: &[String], most: usize, written: &str) -> Result<(), String> {
    match words.get(most) {
        Some(extra) => Err(format!("cf4 {written} takes nothing more: {extra:?} would have been left unread")),
        None => Ok(()),
    }
}

/// As [`no_more`], for private commands (`cf4 spec`, `cf4 memory withdraw`), which say back
/// nothing written.
pub(crate) fn no_more_private(words: &[String], most: usize, written: &str) -> Result<(), String> {
    if words.len() > most {
        return Err(format!("cf4 {written} takes nothing more: a word would have been left unread"));
    }
    Ok(())
}

fn file_source(path: String) -> Result<TextSource, String> {
    if path.trim().is_empty() {
        return Err("--file needs a path".to_owned());
    }
    Ok(TextSource::File(PathBuf::from(path)))
}

/// A command's text from its words before and after `--`, `-` for stdin, or `--file <path>`.
pub(crate) fn parse_text_or_source(
    before: &[String],
    after: &[String],
    file: Option<String>,
    what: &str,
    required: bool,
) -> Result<(String, Option<TextSource>), String> {
    if let Some(path) = file {
        if !before.is_empty() || !after.is_empty() {
            return Err(format!("pass {what} inline or with --file, not both"));
        }
        return Ok((String::new(), Some(file_source(path)?)));
    }
    if after.is_empty() && before.len() == 1 && before[0] == "-" {
        return Ok((String::new(), Some(TextSource::Stdin)));
    }
    let combined = [before, after].concat();
    if required {
        Ok((text_of(&combined, what)?, None))
    } else {
        Ok((combined.join(" "), None))
    }
}

/// How many a command is to bring at most (`--limit`).
pub(crate) fn limit_of(line: &mut Line) -> Result<Option<u32>, &'static str> {
    let positive = |raw: String| raw.parse().ok().filter(|n| *n > 0).ok_or("--limit takes a positive integer");
    line.option("--limit").map(positive).transpose()
}

pub(crate) fn some_text(text: String) -> Option<String> {
    (!text.trim().is_empty()).then_some(text)
}
