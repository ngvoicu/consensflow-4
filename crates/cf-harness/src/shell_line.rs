//! Whether a shell's command line runs `cf4`: by its name or path, in any command of the line or a
//! substitution, or by a shell it starts or feeds. A line that only names it (`rg cf4`, a commit's
//! message, a file written from a here-document) does not. This tells a sub-agent's slip, not one set
//! on hiding it: a variable or a script file that holds the command is not looked into.

use std::iter::Peekable;
use std::str::Chars;

type Line<'a> = Peekable<Chars<'a>>;

pub(crate) fn runs_cf4(line: &str) -> bool {
    commands_run_cf4(&mut line.chars().peekable(), None, true)
}

/// Words that a command may come right after.
const BEFORE_A_COMMAND: [&str; 9] = ["if", "then", "elif", "else", "while", "until", "do", "{", "!"];

/// What the word being read is to its command.
#[derive(Default)]
enum WordIs {
    #[default]
    Argument,
    /// The file or descriptor of a redirection.
    Target,
    /// What a `<<<` feeds it.
    Fed,
}

/// A command, as far as it is read.
#[derive(Default)]
struct Command {
    words: Vec<String>,
    word: String,
    word_is: WordIs,
    fed: Vec<String>,
}

impl Command {
    fn end_word(&mut self) {
        if self.word.is_empty() {
            return;
        }
        let word = std::mem::take(&mut self.word);
        match std::mem::take(&mut self.word_is) {
            WordIs::Argument => self.words.push(word),
            WordIs::Target => {}
            WordIs::Fed => self.fed.push(word),
        }
    }

    /// A redirection begins, whose next word is `next`. The number before it is its descriptor.
    fn redirect(&mut self, next: WordIs) {
        if self.word.chars().all(|ch| ch.is_ascii_digit()) {
            self.word.clear();
        }
        self.end_word();
        self.word_is = next;
    }

    /// Whether a `(` here begins commands of their own, and no pattern or list.
    fn not_begun(&self) -> bool {
        self.word.is_empty() && self.words.iter().all(|word| BEFORE_A_COMMAND.contains(&word.as_str()))
    }
}

/// A pipe of commands, as far as it is read.
#[derive(Default)]
struct Pipe {
    /// What its commands so far may print into the next one.
    printed: Vec<String>,
    runs_cf4: bool,
    feeds_a_shell: bool,
}

/// [`runs_cf4`] of the commands up to `close`, or to the line's end. Of a list (`names=(...)`, a
/// pattern's `(...)`) only what it substitutes is run.
fn commands_run_cf4(line: &mut Line<'_>, close: Option<char>, runs: bool) -> bool {
    let mut command = Command::default();
    let mut pipe = Pipe::default();
    let mut documents = Vec::new();
    let mut documents_feed_a_shell = false;
    let mut found = false;
    loop {
        let next = line.next().filter(|ch| Some(*ch) != close);
        match next {
            Some('\'') => command.word.extend(line.by_ref().take_while(|ch| *ch != '\'')),
            Some('"') => found |= text_runs_cf4(line, Some('"'), &mut command.word),
            Some('\\') => match line.next() {
                Some('\n') | None => {}
                // Kept, as it also parts the folders of a path on Windows.
                Some(ch) => command.word.extend(['\\', ch]),
            },
            Some('`') => found |= substitution_runs_cf4(line, '`', &mut command.word),
            Some('$') if line.next_if_eq(&'(').is_some() => {
                found |= substitution_runs_cf4(line, ')', &mut command.word);
            }
            // `name()`: its body follows, as a command of its own.
            Some('(') if line.next_if_eq(&')').is_some() => command = Command::default(),
            Some('(') => found |= commands_run_cf4(line, Some(')'), runs && command.not_begun()),
            Some('#') if command.word.is_empty() => while line.next_if(|ch| *ch != '\n').is_some() {},
            Some('<') if line.next_if_eq(&'<').is_some() => {
                if line.next_if_eq(&'<').is_some() {
                    command.redirect(WordIs::Fed);
                } else {
                    command.redirect(WordIs::Argument);
                    documents.push(Document::begun(line));
                }
            }
            // `<(...)` stands for a file that holds what the commands print.
            Some(ch @ ('<' | '>')) if line.next_if_eq(&'(').is_some() => {
                command.word.push(ch);
                found |= commands_run_cf4(line, Some(')'), true);
            }
            Some('<' | '>') => {
                while line.next_if(|ch| matches!(ch, '>' | '&' | '|')).is_some() {}
                command.redirect(WordIs::Target);
            }
            None | Some(';' | '&' | '|' | ')' | '\n') => {
                command.end_word();
                let Command { words, fed, .. } = std::mem::take(&mut command);
                match program_of(&words) {
                    _ if !runs => {}
                    Program::Cf4 => pipe.runs_cf4 = true,
                    Program::ShellThatIsFed => {
                        pipe.runs_cf4 |= pipe.printed.iter().chain(&fed).any(|text| runs_cf4(text));
                        pipe.feeds_a_shell = true;
                    }
                    Program::Other => {}
                }
                if next == Some('|') && line.next_if_eq(&'|').is_none() {
                    line.next_if_eq(&'&');
                    pipe.printed.extend(words.get(1..).map(|arguments| arguments.join(" ")));
                    pipe.printed.extend(words.into_iter().skip(1).chain(fed));
                } else if next != Some('\n') || !words.is_empty() {
                    let ended = std::mem::take(&mut pipe);
                    // What a `)` ends that closes nothing is the pattern of a `case`: `one|other)`.
                    if next != Some(')') {
                        found |= ended.runs_cf4;
                        documents_feed_a_shell |= ended.feeds_a_shell;
                    }
                }
                if next.is_none() {
                    return found;
                }
                if next == Some('\n') {
                    for document in documents.drain(..) {
                        let text = document.read(line);
                        found |= (documents_feed_a_shell || pipe.feeds_a_shell) && runs_cf4(&text);
                        found |=
                            !document.literal && text_runs_cf4(&mut text.chars().peekable(), None, &mut String::new());
                    }
                    documents_feed_a_shell = false;
                }
            }
            Some(ch) if ch.is_whitespace() => command.end_word(),
            Some(ch) => command.word.push(ch),
        }
    }
}

/// [`runs_cf4`] of what is substituted up to `close`, which in `word` stands for what it prints: known
/// only where it looks for `cf4`.
fn substitution_runs_cf4(line: &mut Line<'_>, close: char, word: &mut String) -> bool {
    let text = line.clone().take_while(|ch| *ch != close).collect::<String>();
    let words = text.split_whitespace().collect::<Vec<_>>();
    word.push_str(if matches!(words[..], ["command", "-v", "cf4"] | ["which", "cf4"]) { "cf4" } else { "$" });
    commands_run_cf4(line, Some(close), true)
}

/// Reads text up to `close` (`"`), or all of it, into `word`. Only what it substitutes is run.
fn text_runs_cf4(line: &mut Line<'_>, close: Option<char>, word: &mut String) -> bool {
    let mut found = false;
    while let Some(ch) = line.next().filter(|ch| Some(*ch) != close) {
        match ch {
            '\\' if line.peek().is_some_and(|ch| matches!(ch, '"' | '\\' | '$' | '`')) => word.extend(line.next()),
            '`' => found |= substitution_runs_cf4(line, '`', word),
            '$' if line.next_if_eq(&'(').is_some() => found |= substitution_runs_cf4(line, ')', word),
            ch => word.push(ch),
        }
    }
    found
}

/// A here-document, whose text begins on the next line.
struct Document {
    /// The line that ends it.
    end: String,
    /// With its end quoted, nothing in it is substituted.
    literal: bool,
}

impl Document {
    /// The one begun by the `<<` just read.
    fn begun(line: &mut Line<'_>) -> Self {
        while line.next_if(|ch| matches!(ch, '-' | ' ')).is_some() {}
        let mut written = String::new();
        while let Some(ch) = line.next_if(|ch| !ch.is_whitespace() && !";&|<>()".contains(*ch)) {
            written.push(ch);
        }
        let end = written.replace(['\'', '"', '\\'], "");
        Self { literal: end != written, end }
    }

    fn read(&self, line: &mut Line<'_>) -> String {
        let mut text = String::new();
        while line.peek().is_some() {
            let one = line.by_ref().take_while(|ch| *ch != '\n').collect::<String>();
            if one.trim() == self.end {
                break;
            }
            text.push_str(&one);
            text.push('\n');
        }
        text
    }
}

enum Program {
    Cf4,
    /// A shell given no commands or script of its own: it runs what it is fed.
    ShellThatIsFed,
    Other,
}

/// What the command of these `words` runs in the end, by a shell or a program that runs another too.
fn program_of(words: &[String]) -> Program {
    let assigns = |word: &str| word.split_once('=').is_some_and(|(name, _)| !name.contains(['/', '\\', '-']));
    let Some(at) = words.iter().position(|word| !assigns(word) && !BEFORE_A_COMMAND.contains(&word.as_str())) else {
        return Program::Other;
    };
    let rest = &words[at + 1..];
    let program = words[at].rsplit(['/', '\\']).next().unwrap_or_default().to_ascii_lowercase();
    let of_text = |words: &[String]| if runs_cf4(&words.join(" ")) { Program::Cf4 } else { Program::Other };
    let then = |valued: &[&str]| program_of(after_options(rest, valued));
    match program.strip_suffix(".exe").unwrap_or(&program) {
        "cf4" => Program::Cf4,
        // `command -v cf4` only looks for it.
        "command" if rest.first().is_some_and(|word| word.starts_with('-') && word.contains(['v', 'V'])) => {
            Program::Other
        }
        "command" | "nohup" => then(&[]),
        "env" => then(&["-u", "--unset", "-C", "--chdir"]),
        "exec" => then(&["-a"]),
        "nice" => then(&["-n", "--adjustment"]),
        "sudo" => then(&["-u", "--user", "-g", "--group", "-h", "--host", "-p", "--prompt", "-C", "-D", "-T", "-U"]),
        "time" => then(&["-f", "--format", "-o", "--output"]),
        "timeout" => then(&["-s", "--signal", "-k", "--kill-after"]),
        "xargs" => then(&["-a", "-d", "-E", "-I", "-J", "-L", "-n", "-P", "-R", "-s", "-S"]),
        "function" => rest.get(1..).map_or(Program::Other, program_of),
        "eval" => of_text(rest),
        "cmd" | "powershell" | "pwsh" => {
            let hands_over =
                |word: &String| matches!(word.to_ascii_lowercase().as_str(), "/c" | "/k" | "-c" | "-command");
            match rest.iter().position(hands_over) {
                Some(at) => of_text(&rest[at + 1..]),
                None if after_options(rest, &[]).is_empty() => Program::ShellThatIsFed,
                None => Program::Other,
            }
        }
        "bash" | "dash" | "fish" | "sh" | "zsh" => {
            let mut words = rest.iter();
            let (mut is_given, mut is_fed) = (false, false);
            while let Some(option) = words.as_slice().first().filter(|word| word.starts_with(['-', '+'])) {
                words.next();
                match option.as_str() {
                    "-" | "--" => break,
                    "--rcfile" | "--init-file" => _ = words.next(),
                    long if long.starts_with("--") => {}
                    // One letter each: `-euo pipefail` is `-e -u -o pipefail`.
                    letters => {
                        is_given |= letters.contains('c');
                        is_fed |= letters.contains('s');
                        if letters.ends_with(['o', 'O']) {
                            words.next();
                        }
                    }
                }
            }
            match words.next() {
                Some(commands) if is_given => of_text(std::slice::from_ref(commands)),
                Some(_) if !is_fed => Program::Other,
                _ => Program::ShellThatIsFed,
            }
        }
        _ => Program::Other,
    }
}

/// `words` past a program's own options, those of `valued` with their value, and numbers.
fn after_options<'a>(words: &'a [String], valued: &[&str]) -> &'a [String] {
    let mut at = 0;
    let own = |word: &&String| word.starts_with(|ch: char| ch == '-' || ch.is_ascii_digit());
    while let Some(word) = words.get(at).filter(own) {
        at += if valued.contains(&word.as_str()) { 2 } else { 1 };
    }
    words.get(at..).unwrap_or_default()
}
