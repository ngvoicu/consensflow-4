//! Hiding what looks like a key or a token in a text, as ConsensFlow 3's masker does. What this
//! reads is a value's shape, not its meaning, so it hides some that are no secret (a long hash,
//! an id with digits in it) and leaves what it does not know the shape of.
//!
//! What is hidden, each by `[masked]` in its place:
//! - the user and password of a URL (`https://user:password@host`), and the user of one with no
//!   password (`https://TOKEN@host`) unless its scheme names an account to log in as;
//! - an email address, whose account it names;
//! - the user and password of a command's `-u user:password` (curl's `-u`, `--user`,
//!   `--proxy-user`);
//! - what follows `Bearer`, eight characters or more of a token; and what follows `Basic` when
//!   it is base64's, for `basic setup` is no credential;
//! - the value of a name that says it is secret, `=` or `:` between them (`DB_PASSWORD=…`,
//!   `"secret": "…"`): six characters or more after a name with `password`, `passwd`, `pwd`,
//!   `secret` or `credential` in it; after one with `key` or `token` in it, which are words too
//!   (`token: expired`), eight characters or more with a digit in them, or sixteen or more;
//! - a token of a kind with a known prefix (`sk-`, `ghp_` and its kin, `AKIA…`, a JWT's `eyJ…`);
//! - long runs: 24 letters, digits, `_` and `-` with a letter and a digit among them; 40 of
//!   base64's own characters with the same; 40 letters and digits with a letter among them; and
//!   39 with a `+` in them or `=` at their end.
//!
//! **A token's prefix is enough to withhold a whole text** ([`begins_a_token`]): `sk-abcd efgh`
//! is a key whose body the rules above never see whole, because a line end or a blank cut it.
//!
//! **The spans of every rule are found in the text as it was**, joined where they overlap or
//! touch, and replaced once: no part of a value is left to a rule that comes after the one that
//! took the first part of it.
//!
//! ConsensFlow 3 wrote these rules as regular expressions. ConsensFlow 4 takes no crate for
//! them, so each is written out by hand below and finds what the expression found: the leftmost
//! match, each part as long as it can be, then the next match from where that one ended; a name
//! read in any case also takes the Kelvin sign for `k` and the long `ſ` for `s`, as the
//! expression's case folding did. One thing is not written out: which characters of other
//! scripts the expression took for a word's (its Unicode `\w`, a table of some 800 ranges). In a
//! text of ASCII alone that does not matter, and the rules find exactly what the expressions
//! found. In a text with a character of another script that is no blank, where a rule begins at
//! a word's edge, the hand-written one finds more, never less: a word's character is an ASCII
//! letter or digit, `_`, the Kelvin sign or the long s ([`is_word`]), which puts an edge beside
//! every other character, wherever the expression put one and more; and such a rule is tried at
//! every place it may begin, not only after the
//! last match ended, so that a match the expression never made cannot take the place of one it
//! made ([`Chars::matches`]). Where finding more would hide less (an email address gives way to a
//! URL's user that holds it), the fewest edges are read instead ([`Chars::fewest_edges`]).

/// What a hidden secret is replaced with.
pub(super) const MASK: &str = "[masked]";

/// The Kelvin sign and the long s: in any case, they are `k` and `s`.
const KELVIN: char = '\u{212A}';
const LONG_S: char = '\u{17F}';

/// A text as its characters, with the byte each begins at: the rules walk characters, and
/// their spans are told in bytes.
pub(super) struct Chars<'a> {
    text: &'a str,
    chars: Vec<char>,
    at: Vec<usize>,
    /// Every character of another script that is no blank is a word's: the fewest edges.
    wide: bool,
    /// The text has a character the expressions' `\w` may have read otherwise than
    /// [`is_word`]: one of another script that is no blank.
    in_doubt: bool,
    /// Where the run of a URL scheme's characters that holds each character ends: a scheme is
    /// looked for at many starts of one run, and each reads to the same end.
    scheme_ends: Vec<usize>,
}

impl<'a> Chars<'a> {
    /// `text`, read with the most word edges ([`is_word`]).
    pub(super) fn new(text: &'a str) -> Self {
        let (at, chars): (Vec<usize>, Vec<char>) = text.char_indices().unzip();
        let mut at = at;
        at.push(text.len());
        let in_doubt = chars.iter().any(|&c| !c.is_ascii() && !c.is_whitespace() && c != KELVIN && c != LONG_S);
        let mut scheme_ends = vec![chars.len(); chars.len() + 1];
        for (i, &c) in chars.iter().enumerate().rev() {
            scheme_ends[i] = if in_a_scheme(c) { scheme_ends[i + 1] } else { i };
        }
        Self { text, chars, at, wide: false, in_doubt, scheme_ends }
    }

    /// Every match of a rule that begins at a word's edge, whose match at a start `at` finds: in a
    /// text of ASCII alone, from the left, each one after the last ended, as the expression's
    /// search found them ([`every`]). In a text where an edge is in doubt, the match at every
    /// place the rule may begin, those that overlap among them ([`at_every_start`]): read with the
    /// most edges, that holds every match the expression made, and a match it never made cannot
    /// take the place of one it made; read with the fewest, it holds none it did not make.
    fn matches(&self, at: impl Fn(&Chars<'_>, usize) -> Option<Hit>) -> Vec<Hit> {
        if self.in_doubt {
            at_every_start(self, at)
        } else {
            every(self, at)
        }
    }

    /// `text`, read with the fewest word edges: every character of another script that is no
    /// blank is taken for a word's, as the expressions' `\w` took no more. An edge here is one
    /// the expressions saw too.
    pub(super) fn fewest_edges(text: &'a str) -> Self {
        Self { wide: true, ..Self::new(text) }
    }

    fn len(&self) -> usize {
        self.chars.len()
    }

    fn get(&self, i: usize) -> Option<char> {
        self.chars.get(i).copied()
    }

    fn is(&self, i: usize, wanted: impl Fn(char) -> bool) -> bool {
        self.get(i).is_some_and(wanted)
    }

    /// The bytes of the characters `from..to`.
    fn bytes(&self, (from, to): (usize, usize)) -> (usize, usize) {
        (self.at[from], self.at[to])
    }

    /// Where a run of `class` that begins at `i` ends.
    fn run(&self, i: usize, class: impl Fn(char) -> bool) -> usize {
        let mut end = i;
        while self.is(end, &class) {
            end += 1;
        }
        end
    }

    /// Whether a word begins or ends before the character at `i` (`\b`).
    fn edge(&self, i: usize) -> bool {
        let word = |c: char| is_word(c) || (self.wide && !c.is_ascii() && !c.is_whitespace());
        let before = i.checked_sub(1).is_some_and(|before| self.is(before, word));
        before != self.is(i, word)
    }

    /// Where `word` ends if it stands at `i`, as written.
    fn word(&self, i: usize, word: &str) -> Option<usize> {
        self.shape(i, word.chars().map(|c| move |found: char| found == c))
    }

    /// Where `word` (small letters and signs) ends if it stands at `i`, in any case.
    fn word_in_any_case(&self, i: usize, word: &str) -> Option<usize> {
        self.shape(i, word.chars().map(|c| move |found: char| same(found, c)))
    }

    /// Where a run of characters ends that stands at `i`, each as its test says.
    fn shape<F: Fn(char) -> bool>(&self, i: usize, tests: impl Iterator<Item = F>) -> Option<usize> {
        let mut at = i;
        for test in tests {
            if !self.is(at, test) {
                return None;
            }
            at += 1;
        }
        Some(at)
    }

    /// Where a run of one of `sets` per character ends, if it stands at `i`: `["gh", "pousr"]`
    /// is `g`, then one of `pousr`... each set is the characters one place may hold.
    fn one_of(&self, i: usize, sets: &[&str]) -> Option<usize> {
        self.shape(i, sets.iter().map(|set| move |found: char| set.contains(found)))
    }
}

/// A word's character, for where a word begins or ends: an ASCII letter or digit, `_`, and the
/// two letters of other scripts a name in any case may hold (the Kelvin sign, the long s). The
/// expressions' `\w` took these and the letters, digits and marks of other scripts; taking none
/// of those puts an edge beside each of them, where a match may then begin as well. Each rule's
/// own side of an edge is one of these characters, so only the other side is read otherwise.
fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == KELVIN || c == LONG_S
}

/// Whether `found` is `wanted` (a small letter or a sign) in any case.
fn same(found: char, wanted: char) -> bool {
    found.to_ascii_lowercase() == wanted || (wanted == 'k' && found == KELVIN) || (wanted == 's' && found == LONG_S)
}

/// A letter in any case: an ASCII one, the Kelvin sign or the long s.
fn letter_in_any_case(c: char) -> bool {
    c.is_ascii_alphabetic() || c == KELVIN || c == LONG_S
}

fn blank(c: char) -> bool {
    c.is_whitespace()
}

fn quote(c: char) -> bool {
    c == '"' || c == '\''
}

/// One match: the whole of it, and the part that is the secret, as characters.
#[derive(Debug, Clone, Copy)]
struct Hit {
    whole: (usize, usize),
    secret: (usize, usize),
}

/// The match at every place a rule may begin, those that overlap among them.
fn at_every_start(t: &Chars<'_>, at: impl Fn(&Chars<'_>, usize) -> Option<Hit>) -> Vec<Hit> {
    (0..t.len()).filter_map(|s| at(t, s)).collect()
}

/// Every match of a rule whose match at a start `at` finds, from the left, each one after the
/// last ended: what an expression's search for all of its matches finds.
fn every(t: &Chars<'_>, at: impl Fn(&Chars<'_>, usize) -> Option<Hit>) -> Vec<Hit> {
    let mut found = Vec::new();
    let mut s = 0;
    while s < t.len() {
        match at(t, s) {
            Some(hit) => {
                s = hit.whole.1.max(s + 1);
                found.push(hit);
            }
            None => s += 1,
        }
    }
    found
}

/// A URL's scheme, from `s` to before `://`, where a word begins at `s` with a letter: where
/// the `://` begins.
fn scheme(t: &Chars<'_>, s: usize) -> Option<usize> {
    if !t.edge(s) || !t.is(s, letter_in_any_case) {
        return None;
    }
    let colon = t.scheme_ends[s + 1];
    t.word(colon, "://").map(|_| colon)
}

/// A character of a URL's scheme after its first: a letter in any case, a digit, `+`, `.`, `-`.
fn in_a_scheme(c: char) -> bool {
    letter_in_any_case(c) || c.is_ascii_digit() || "+.-".contains(c)
}

/// `scheme://user:password@` at `s`, the user and password its secret.
fn url_user_password_at(t: &Chars<'_>, s: usize) -> Option<Hit> {
    let user = scheme(t, s)? + 3;
    let user_end = t.run(user, |c| !blank(c) && !"/@:".contains(c));
    if user_end == user || t.get(user_end) != Some(':') {
        return None;
    }
    let password_end = t.run(user_end + 1, |c| !blank(c) && !"/@".contains(c));
    if password_end == user_end + 1 || t.get(password_end) != Some('@') {
        return None;
    }
    Some(Hit { whole: (s, password_end + 1), secret: (user, password_end) })
}

/// `scheme://user@` at `s`, the user its secret: the scheme is what stands before the user's
/// `://`.
fn url_user_at(t: &Chars<'_>, s: usize) -> Option<Hit> {
    let user = scheme(t, s)? + 3;
    let user_end = t.run(user, |c| !blank(c) && !"/@:".contains(c));
    if user_end == user || t.get(user_end) != Some('@') {
        return None;
    }
    Some(Hit { whole: (s, user_end + 1), secret: (user, user_end) })
}

/// The schemes whose URL names the account to log in as, and not a token: their user is seen on
/// every screen that fetches from one. The user of a URL of any other scheme is a token as often
/// as a name (`https://TOKEN@host`).
const ACCOUNT_SCHEMES: [&str; 8] = ["ssh", "sftp", "scp", "git", "git+ssh", "ssh+git", "svn+ssh", "rsync"];

/// Where the user of each `scheme://user@` in `t` begins and ends, as characters, for a URL with
/// no password in it and a scheme that is not an [`ACCOUNT_SCHEMES`] one. Each place a scheme
/// may begin is tried: a user is taken where any of them reads a scheme that names no account
/// (`x+ssh://` as well as `ssh://`).
fn url_users(t: &Chars<'_>) -> Vec<(usize, usize)> {
    t.matches(url_user_at)
        .into_iter()
        .filter(|hit| {
            let (from, to) = t.bytes((hit.whole.0, hit.secret.0 - 3));
            let scheme = &t.text[from..to];
            !ACCOUNT_SCHEMES.iter().any(|account| scheme.eq_ignore_ascii_case(account))
        })
        .map(|hit| hit.secret)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Where the user and password of each `scheme://user:password@` in `t` begin and end, as
/// characters.
fn url_users_and_passwords(t: &Chars<'_>) -> Vec<(usize, usize)> {
    t.matches(url_user_password_at)
        .into_iter()
        .map(|hit| hit.secret)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Whether `text` holds a URL with a user and a password in it, or a user only (see
/// [`url_users`]).
pub(super) fn has_url_credentials(text: &str) -> bool {
    let t = Chars::new(text);
    !url_users_and_passwords(&t).is_empty() || !url_users(&t).is_empty()
}

/// Where the user and password of each `scheme://user:password@` in `text` begin and end, as
/// bytes, and the user of each one that has none (see [`url_users`]).
pub(super) fn url_credential_spans(text: &str) -> Vec<(usize, usize)> {
    let t = Chars::new(text);
    url_users_and_passwords(&t).into_iter().chain(url_users(&t)).map(|span| t.bytes(span)).collect()
}

/// Every email address: a run of letters, digits and `._%+-`, `@`, then labels parted by `.`,
/// the last of them two letters or more that end a word. The address is its secret.
fn emails(t: &Chars<'_>) -> Vec<Hit> {
    let local = |c: char| c.is_ascii_alphanumeric() || "._%+-".contains(c);
    let mut found = Vec::new();
    let mut s = 0;
    while s < t.len() {
        if !t.is(s, local) {
            s += 1;
            continue;
        }
        let at = t.run(s, local);
        if t.get(at) == Some('@') {
            if let Some(end) = domain(t, at + 1) {
                found.push(Hit { whole: (s, end), secret: (s, end) });
                s = end;
                continue;
            }
        }
        // Every start up to the `@` reaches the same `@`, and fails as this one did.
        s = at + 1;
    }
    found
}

/// Where an email address's domain that begins at `d` ends: labels of letters, digits and `-`
/// parted by `.`, as many as can be taken, then `.` and two letters or more that end a word.
fn domain(t: &Chars<'_>, d: usize) -> Option<usize> {
    let label = |c: char| c.is_ascii_alphanumeric() || c == '-';
    let mut end = t.run(d, label);
    if end == d {
        return None;
    }
    let mut labels = Vec::new();
    while t.get(end) == Some('.') {
        let next = t.run(end + 1, label);
        if next == end + 1 {
            break;
        }
        labels.push(end + 1);
        end = next;
    }
    // The most labels before the last part first: the last part begins one of them.
    labels.iter().rev().find_map(|&from| {
        let letters = t.run(from, |c| c.is_ascii_alphabetic());
        (letters - from >= 2 && t.edge(letters)).then_some(letters)
    })
}

/// curl's `-u user:password` at `s` (with `-U`, `--user`, `--proxy-user`), at the start of the
/// text or after a blank; the user and password its secret.
fn curl_user_at(t: &Chars<'_>, s: usize) -> Option<Hit> {
    let mut flags = Vec::new();
    if s == 0 {
        flags.push(s);
    }
    if t.is(s, blank) {
        flags.push(s + 1);
    }
    flags.into_iter().find_map(|flag| {
        let ends = [t.one_of(flag, &["-", "uU"]), t.word(flag, "--user"), t.word(flag, "--proxy-user")];
        ends.into_iter().flatten().find_map(|end| {
            let mut values = Vec::new();
            if t.is(end, blank) {
                values.push(t.run(end, blank));
            }
            if t.get(end) == Some('=') {
                values.push(end + 1);
            }
            values.push(end);
            values.into_iter().find_map(|value| {
                let colon = t.run(value, |c| !blank(c) && c != ':');
                if colon == value || t.get(colon) != Some(':') {
                    return None;
                }
                let value_end = t.run(colon + 1, |c| !blank(c));
                (value_end > colon + 1).then_some(Hit { whole: (s, value_end), secret: (value, value_end) })
            })
        })
    })
}

/// `scheme` (`bearer`, `basic`, in any case) at `s` where a word begins, blanks, and `least`
/// characters or more of a token's: those its secret.
fn scheme_value_at(t: &Chars<'_>, s: usize, scheme: &str, least: usize) -> Option<Hit> {
    if !t.edge(s) {
        return None;
    }
    let after = t.word_in_any_case(s, scheme)?;
    let value = t.run(after, blank);
    if value == after {
        return None;
    }
    let end = t.run(value, |c| letter_in_any_case(c) || c.is_ascii_digit() || "._~+/=-".contains(c));
    (end - value >= least).then_some(Hit { whole: (s, end), secret: (value, end) })
}

/// The value of a name with one of `names` in it (in any case), `:` or `=` between them, and
/// `least` characters or more: the value its secret. A name is a run of letters, digits and
/// `_.-` that begins where a word does; it may hold the word anywhere. The next is looked for
/// after the last value; where an edge is in doubt, in every run, those in a value found before
/// among them ([`Chars::matches`]).
fn named_values(t: &Chars<'_>, names: &[&str], least: usize) -> Vec<Hit> {
    let in_a_name = |c: char| letter_in_any_case(c) || c.is_ascii_digit() || "_.-".contains(c);
    let mut found = Vec::new();
    let mut s = 0;
    while s < t.len() {
        if !t.is(s, in_a_name) {
            s += 1;
            continue;
        }
        let end = t.run(s, in_a_name);
        // The first start the word's edge allows: every start in the run reaches the same end and
        // the same value, and a later one finds fewer names before it.
        let hit = (s..end).find(|&start| t.edge(start)).and_then(|start| {
            let named = (start..end).any(|at| names.iter().any(|name| t.word_in_any_case(at, name).is_some()));
            let (value, value_end) = named.then(|| value_after(t, end, least)).flatten()?;
            Some(Hit { whole: (start, value_end), secret: (value, value_end) })
        });
        s = match hit {
            Some(hit) if !t.in_doubt => hit.whole.1,
            _ => end,
        };
        found.extend(hit);
    }
    found
}

/// After a name that ends at `i`: a quote or none, blanks, `:` or `=`, blanks, a quote or none,
/// then `least` characters or more that are no blank, quote, `,` or `;`: where that value is.
fn value_after(t: &Chars<'_>, i: usize, least: usize) -> Option<(usize, usize)> {
    let mut at = i + usize::from(t.is(i, quote));
    at = t.run(at, blank);
    if !t.is(at, |c| c == ':' || c == '=') {
        return None;
    }
    at = t.run(at + 1, blank);
    at += usize::from(t.is(at, quote));
    let end = t.run(at, |c| !blank(c) && !quote(c) && c != ',' && c != ';');
    (end - at >= least).then_some((at, end))
}

/// A token of a kind with a known prefix at `s`, where a word begins: the whole token is its
/// secret.
fn token_at(t: &Chars<'_>, s: usize) -> Option<Hit> {
    if !t.edge(s) {
        return None;
    }
    let url = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    let alnum = |c: char| c.is_ascii_alphanumeric();
    let body = |head: Option<usize>, class: &dyn Fn(char) -> bool, least: usize| {
        head.and_then(|head| {
            let end = t.run(head, class);
            (end - head >= least).then_some(end)
        })
    };
    let dotted = |head: Option<usize>, least: usize, third: bool| {
        let first = body(head, &url, least)?;
        let second = body(t.word(first, "."), &url, least)?;
        if !third {
            return Some(second);
        }
        t.word(second, ".").map(|third| t.run(third, url))
    };
    let end = body(t.one_of(s, &["spr", "k", "-_"]), &url, 12)
        .or_else(|| body(t.one_of(s, &["g", "h", "pousr", "_"]), &alnum, 20))
        .or_else(|| body(t.word(s, "github_pat_"), &|c: char| alnum(c) || c == '_', 20))
        .or_else(|| body(t.word(s, "glpat-"), &url, 16))
        .or_else(|| body(t.one_of(s, &["x", "o", "x", "abprs", "-"]), &|c: char| alnum(c) || c == '-', 10))
        .or_else(|| {
            let head = t.one_of(s, &["A", "KS", "I", "A"])?;
            t.shape(head, (0..16).map(|_| |c: char| c.is_ascii_uppercase() || c.is_ascii_digit()))
        })
        .or_else(|| body(t.word(s, "AIza"), &url, 30))
        .or_else(|| body(t.word(s, "npm_"), &alnum, 30))
        .or_else(|| body(t.word(s, "hf_"), &alnum, 30))
        .or_else(|| body(t.word(s, "ya29."), &|c: char| alnum(c) || "._-".contains(c), 20))
        .or_else(|| dotted(t.word(s, "SG."), 16, false))
        .or_else(|| dotted(t.word(s, "eyJ"), 8, true))?;
    Some(Hit { whole: (s, end), secret: (s, end) })
}

/// Every run of `class` `least` long or more, each with up to two `=` after it where `padded`.
fn runs(t: &Chars<'_>, class: fn(char) -> bool, least: usize, padded: bool) -> Vec<Hit> {
    let mut found = Vec::new();
    let mut s = 0;
    while s < t.len() {
        if !t.is(s, class) {
            s += 1;
            continue;
        }
        let end = t.run(s, class);
        if end - s < least {
            s = end;
            continue;
        }
        let mut padding = end;
        while padded && padding < end + 2 && t.get(padding) == Some('=') {
            padding += 1;
        }
        found.push(Hit { whole: (s, padding), secret: (s, padding) });
        s = padding;
    }
    found
}

fn base64url_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

fn base64_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '+' || c == '/' || c == '='
}

fn base64_body_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '+' || c == '/'
}

fn always(_: &str) -> bool {
    true
}

fn has_a_letter_and_a_digit(found: &str) -> bool {
    found.chars().any(|c| c.is_ascii_alphabetic()) && found.chars().any(|c| c.is_ascii_digit())
}

/// The value of a name that says it is secret, but not the scheme that comes before the token in
/// a header (`Authorization: Bearer …`), nor what is hidden already.
fn a_value(found: &str) -> bool {
    !found.starts_with(MASK) && !found.eq_ignore_ascii_case("bearer") && !found.eq_ignore_ascii_case("basic")
}

/// What `Basic` carries: base64 of `user:password`, which is not a word: it has a digit in it, a
/// capital that does not begin it, or ends in `=`.
fn base64_credentials(found: &str) -> bool {
    has_a_letter_and_a_digit(found) || found.ends_with('=') || found.chars().skip(1).any(|c| c.is_ascii_uppercase())
}

/// The value of a name that is a word as well (`key`, `token`): one that is long, or has a digit
/// in it, not the word that says why it failed.
fn a_long_or_numbered_value(found: &str) -> bool {
    a_value(found)
        && (found.chars().count() >= 16 || (found.chars().count() >= 8 && found.chars().any(|c| c.is_ascii_digit())))
}

/// A run of forty letters and digits or more that is no number: it has a letter in it.
fn is_base64_letters(found: &str) -> bool {
    found.trim_end_matches('=').chars().any(|c| c.is_ascii_alphabetic())
}

/// A base64 run that says what it is by its characters: a `+` in it, or `=` at its end.
fn is_base64_marked(found: &str) -> bool {
    found.contains('+') || found.ends_with('=')
}

/// One rule of the masker: what it finds, whether what it found is a secret, and whether it
/// gives way to a URL's user and password that hold its match (an address that begins inside
/// them, `user:name@host`, is the URL's, and its host stays).
struct Rule {
    find: fn(&Chars<'_>) -> Vec<Hit>,
    is_secret: fn(&str) -> bool,
    yields_to_url: bool,
    /// A long run, taken for a key by its length and its characters alone (no name, no prefix).
    long_run: bool,
}

const fn rule(find: fn(&Chars<'_>) -> Vec<Hit>, is_secret: fn(&str) -> bool) -> Rule {
    Rule { find, is_secret, yields_to_url: false, long_run: false }
}

const fn long_run(find: fn(&Chars<'_>) -> Vec<Hit>, is_secret: fn(&str) -> bool) -> Rule {
    Rule { find, is_secret, yields_to_url: false, long_run: true }
}

/// A run of pieces (cut at `-`, `_`, `.` and `/`) each of letters alone or digits alone: a
/// date, a version, a model's id, a file's or a function's name. A key drawn at random mixes
/// letters and digits in its pieces.
fn of_word_and_number_pieces(found: &str) -> bool {
    found
        .split(['-', '_', '.', '/'])
        .all(|piece| piece.chars().all(|c| c.is_ascii_alphabetic()) || piece.chars().all(|c| c.is_ascii_digit()))
}

/// The masker's rules, in ConsensFlow 3's order. Those that begin at a word's edge are tried at
/// every start where an edge is in doubt ([`Chars::matches`]).
const RULES: [Rule; 12] = [
    rule(|t| t.matches(url_user_password_at), always),
    Rule { yields_to_url: true, ..rule(emails, always) },
    rule(|t| every(t, curl_user_at), always),
    rule(|t| t.matches(|t, s| scheme_value_at(t, s, "bearer", 8)), always),
    rule(|t| t.matches(|t, s| scheme_value_at(t, s, "basic", 8)), base64_credentials),
    rule(|t| named_values(t, &["password", "passwd", "pwd", "secret", "credential"], 6), a_value),
    rule(|t| named_values(t, &["key", "token"], 8), a_long_or_numbered_value),
    rule(|t| t.matches(token_at), always),
    // A hex or base64url token with nothing to say what it is.
    long_run(|t| runs(t, base64url_char, 24, false), has_a_letter_and_a_digit),
    // A base64 token, whose own characters include the path's.
    long_run(|t| runs(t, base64_char, 40, false), has_a_letter_and_a_digit),
    // A base64 value with no digit in it: forty letters and digits or more is no word.
    long_run(|t| runs(t, |c| c.is_ascii_alphanumeric(), 40, true), is_base64_letters),
    // One with a `+`, or padded: no path and no word has them.
    long_run(|t| runs(t, base64_body_char, 39, true), is_base64_marked),
];

/// Whether a token of a kind with a known prefix begins at `s`, with a few characters of its
/// body: four, `_` and `-` among them, or up to three and then a blank or the end of the text
/// (`sk-abc defg …`). `npm_` and `hf_` need twelve, for `npm_config_cache` is a name. Of
/// Stripe's keys only the live and test shapes count: `pk_users_id` is a constraint's name.
fn prefix_at(t: &Chars<'_>, s: usize) -> bool {
    if !t.edge(s) {
        return false;
    }
    let cut = [
        t.one_of(s, &["s", "k", "-_"]),
        t.one_of(s, &["pr", "k", "_"]).and_then(|at| t.word(at, "live_").or_else(|| t.word(at, "test_"))),
        t.one_of(s, &["g", "h", "pousr", "_"]),
        t.word(s, "github_pat_"),
        t.word(s, "glpat-"),
        t.one_of(s, &["x", "o", "x", "abprs", "-"]),
    ];
    let cut_short = cut
        .into_iter()
        .flatten()
        .any(|body| t.run(body, base64url_char) - body >= 4 || t.run(body, |c| !blank(c)) - body <= 3);
    let at_least = |head: Option<usize>, class: fn(char) -> bool, least: usize| {
        head.is_some_and(|head| t.run(head, class) - head >= least)
    };
    cut_short
        || at_least(t.one_of(s, &["A", "KS", "I", "A"]), |c| c.is_ascii_uppercase() || c.is_ascii_digit(), 4)
        || at_least(t.word(s, "AIza"), base64url_char, 4)
        || at_least(t.word(s, "eyJ"), base64url_char, 4)
        || at_least(t.word(s, "npm_"), |c| c.is_ascii_alphanumeric(), 12)
        || at_least(t.word(s, "hf_"), |c| c.is_ascii_alphanumeric(), 12)
        || at_least(t.word(s, "ya29."), |c| c.is_ascii_alphanumeric() || "._-".contains(c), 12)
        || at_least(t.word(s, "SG."), base64url_char, 8)
}

/// Whether `text` shows the beginning of a token of a kind with a known prefix (`sk-`, `ghp_`,
/// `AKIA…`, a JWT's `eyJ…`) or of a `Basic` credential (four characters of base64's or more,
/// and no word of capitals alone), whatever follows it.
pub(super) fn begins_a_token(text: &str) -> bool {
    let t = Chars::new(text);
    (0..t.len()).any(|s| prefix_at(&t, s))
        || t.matches(|t, s| scheme_value_at(t, s, "basic", 4)).into_iter().any(|hit| {
            let (from, to) = t.bytes(hit.secret);
            let found = &text[from..to];
            base64_credentials(found) && !found.chars().all(|c| c.is_ascii_uppercase())
        })
}

/// Whether `text` has a credential's word (`key`, `token`, `secret`, `password`, `passwd`,
/// `authorization`, `bearer`, in any case, plural or not, anywhere: `monkey: 1` too), then a
/// quote or none, `:` or `=` between blanks, a quote or none, and a value's first character.
pub(super) fn names_a_value_in(text: &str) -> bool {
    const NAMES: [&str; 7] = ["key", "token", "secret", "passwd", "password", "authorization", "bearer"];
    let t = Chars::new(text);
    (0..t.len()).any(|s| {
        NAMES.iter().filter_map(|name| t.word_in_any_case(s, name)).any(|end| {
            let mut at = end + usize::from(t.is(end, |c| same(c, 's')));
            at += usize::from(t.is(at, quote));
            at = t.run(at, blank);
            if !t.is(at, |c| c == ':' || c == '=') {
                return false;
            }
            at = t.run(at + 1, blank);
            at += usize::from(t.is(at, quote));
            t.is(at, |c| !blank(c) && !quote(c))
        })
    })
}

/// A text, and how many secrets were hidden in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Masked {
    pub(super) text: String,
    pub(super) count: usize,
}

/// `text` with what looks like a key or a token hidden. Every rule looks at the text as it was,
/// and the spans they find are joined where they overlap or touch before any is replaced. A
/// secret found by two rules is one.
pub(super) fn mask(text: &str) -> Masked {
    mask_but(text, |_| false)
}

/// [`mask`], but for a long run of word and number pieces, which is left: what a history keeps
/// for good of what was said, where a name lost is lost.
pub(super) fn mask_keeping_names(text: &str) -> Masked {
    mask_but(text, of_word_and_number_pieces)
}

fn mask_but(text: &str, kept_run: fn(&str) -> bool) -> Masked {
    let t = Chars::new(text);
    let mut spans: Vec<(usize, usize)> = url_users(&t).into_iter().map(|span| t.bytes(span)).collect();
    // What an email address gives way to: the URLs' users and passwords read with the fewest
    // edges, which the expressions found too. Read with the most, an address would give way to
    // a user they never found, and be hidden less.
    let fewest = Chars::fewest_edges(text);
    let users: Vec<(usize, usize)> =
        url_users_and_passwords(&fewest).into_iter().chain(url_users(&fewest)).map(|span| fewest.bytes(span)).collect();
    for rule in &RULES {
        for hit in (rule.find)(&t) {
            let span = t.bytes(hit.secret);
            let found = &text[span.0..span.1];
            if !(rule.is_secret)(found) || (rule.long_run && kept_run(found)) {
                continue;
            }
            let whole = t.bytes(hit.whole);
            if rule.yields_to_url && users.iter().any(|user| whole.0 < user.1 && user.0 < whole.1) {
                continue;
            }
            spans.push(span);
        }
    }
    spans.sort_unstable();
    let mut joined: Vec<(usize, usize)> = Vec::new();
    for (start, end) in spans {
        match joined.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => joined.push((start, end)),
        }
    }
    let mut hidden = String::with_capacity(text.len());
    let mut at = 0;
    for &(start, end) in &joined {
        hidden.push_str(&text[at..start]);
        hidden.push_str(MASK);
        at = end;
    }
    hidden.push_str(&text[at..]);
    Masked { text: hidden, count: joined.len() }
}
