//! Lines that name a secret or hold what may be a key are withheld whole, and lines that hold
//! neither are quoted: ConsensFlow 3's tests of its rule for a screen, each asked of the rule
//! itself (`withheld`) in place of the note a screen was told in. Where a test looked at the note's
//! quote, it looks here at the lines masked as the quote masked them.
//!
//! Not ported: ConsensFlow 3's two tests of a window's own session id on its screen (the id a
//! harness prints as it quits, which that rule let through): Pi's words have no session of their
//! own, so no id is let through here. What of them holds without that exemption is kept
//! (`a_uuid_is_a_value_in_groups_and_hides_no_other_secret`).

use super::super::mask::mask;
use super::super::screen::{names_a_value, withheld, Withheld};

/// Lines withheld for a secret they name.
const NAMED: Option<Withheld> = Some(Withheld::Secret);

/// Lines withheld for what may be a key.
const KEY: Option<Withheld> = Some(Withheld::Key);

/// Lines that are quoted.
const QUOTED: Option<Withheld> = None;

/// `rows` between rows that name nothing, so that lines withheld whole are told from lines quoted
/// around them.
fn padded<'a>(rows: &[&'a str]) -> Vec<&'a str> {
    let mut screen = vec!["pad one", "pad two", "pad three"];
    screen.extend_from_slice(rows);
    screen.extend(["pad four", "pad five", "pad six"]);
    screen
}

/// What is told of `rows`: nothing where they are withheld, else each masked as a quote masks it.
fn told(rows: &[&str]) -> String {
    if withheld(rows).is_some() {
        return String::new();
    }
    rows.iter()
        .map(|row| mask(&row.split_whitespace().collect::<Vec<_>>().join(" ")).text)
        .collect::<Vec<_>>()
        .join(" / ")
}

/// Lines that are each `wanted`, alone and between other lines.
fn assert_withheld(screens: &[&[&str]], wanted: Option<Withheld>) {
    for screen in screens {
        for rows in [screen.to_vec(), padded(screen)] {
            assert_eq!(withheld(&rows), wanted, "{rows:?}");
        }
    }
}

/// A sentence that trails off, an assignment of one word wrapped by hand, and a token wrapped
/// over lines of one short word each.
#[test]
fn the_screens_the_second_review_put_in_the_ledger_withhold_the_whole_screen() {
    assert_withheld(
        &[
            &["The password consists of these words", "correct", "horse", "battery", "staple", "connection failed"],
            &["PASSWORD=correct", "horse", "battery staple", "connection failed"],
            &["API_KEY=sk-abcdefghijkl", "mnopqrstuvwx", "xyz", "connection failed"],
        ],
        NAMED,
    );
}

/// A label with its value below, a YAML block scalar with a modifier, a value hard-wrapped over
/// lines.
#[test]
fn the_screens_the_first_review_put_in_the_ledger_withhold_the_whole_screen() {
    assert_withheld(
        &[
            &["Password:", "Enter the value below", "red green blue"],
            &["PASSWORD: >-", "  correct horse", "  battery staple"],
            &["password: correct horse", "battery staple", "alpha bravo"],
        ],
        NAMED,
    );
}

/// Every shape of a value, whatever its extent: the lines are withheld, so none of it is told.
#[test]
fn a_row_that_names_a_secret_withholds_the_screen_whatever_follows_it() {
    for opener in ["|", "|-", "|+", ">", ">-", ">+", ">2", "{", "[", "(", "\\", "<<EOF", "&anchor", "abc\\"] {
        for name in ["password", "secret", "api_key", "token", "DB_PASSWORD"] {
            let row = format!("{name}: {opener}");
            for following in [
                ["  correct horse", "  battery staple", "  alpha bravo"],
                ["correct horse", "battery staple", "alpha bravo"],
            ] {
                let mut rows = vec![row.as_str()];
                rows.extend(following);
                assert_withheld(&[&rows], NAMED);
            }
        }
    }
    for label in [
        "Password:",
        "password =",
        "API_KEY=",
        "Enter password",
        "Enter your password:",
        "Invalid API key",
        "The password is",
        "Your new token is:",
        "secret ->",
        "token=>",
        "Bearer",
        "Using the secret flag \\",
        "see the token list [",
        "No API key found for the selected model. Use /login to log into a provider.",
        "export DB_PASSWORD=hunter2hunter2",
        "API_KEY=\"abcdef",
        "token: 'abc",
        "password: hunter2",
        "password: correct horse battery staple",
        "Authorization: Bearer abcdefgh",
        "echo \"my password hunter2",
        "password: \"abc\" def ghi",
        "\"api_key\": \"abc123abc123\",",
        "-----BEGIN RSA PRIVATE KEY-----",
        "-----END PGP PRIVATE KEY BLOCK-----",
    ] {
        assert_withheld(&[&["start", label, "hunter2hunter2 and more", "end"]], NAMED);
    }
    // The beginning of a block with no end in view, an end with no beginning, two beginnings.
    assert_withheld(
        &[
            &["ok", "-----BEGIN PGP PRIVATE KEY BLOCK-----", "bGluZSBvbmU=", "bGluZSB0d28="],
            &["x", "y", "-----END RSA PRIVATE KEY-----", "done"],
            &[
                "-----BEGIN PGP PRIVATE KEY BLOCK-----",
                "ok",
                "-----BEGIN PGP PRIVATE KEY BLOCK-----",
                "-----END PGP PRIVATE KEY BLOCK-----",
            ],
        ],
        NAMED,
    );
}

/// A key with nothing to say so: no delimiter, no name, lines as narrow as a window.
#[test]
fn rows_of_base64_and_nothing_else_withhold_the_screen() {
    let lowercase = "abcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuv";
    assert_eq!(lowercase.len(), 48);
    let hash = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";
    let cases: Vec<(&str, Vec<&str>)> = vec![
        ("two short endings", vec!["YQ==", "Yg=="]),
        ("a crop of a PEM body", vec!["MIIEvQIBADANBgkq", "hkiG9w0BAQEFAASC"]),
        ("a run of small letters", vec![lowercase]),
        ("a run of small letters in narrow rows", vec!["abcdefghijklmnop", "qrstuvwxyzabcdef", "ghijklmnopqrstuv"]),
        ("a hash", vec![hash]),
        ("a run of forty-eight digits", vec!["012345678901234567890123456789012345678901234567"]),
        (
            "digits in rows of sixteen and a short ending",
            vec!["0123456789012345", "6789012345678901", "2345678901234567", "890"],
        ),
        ("digits in two rows, the second what is left", vec!["012345678901234567890123456789012345", "6789"]),
        (
            "letters in rows of ten, eleven, nine and eleven and a short ending",
            vec!["abcdefghij", "klmnopqrstu", "vwxyzabcd", "efghijklmno", "qrs"],
        ),
        ("two short rows with capitals after small letters", vec!["abCDef", "ghIJkl"]),
        (
            "a body of small letters in rows of eleven",
            vec!["abcdefghijk", "lmnopqrstuv", "wxyzabcdefg", "hijklmnopqr", "stuv"],
        ),
        (
            "a body of small letters in rows of ten, eleven, twelve and nine",
            vec!["abcdefghij", "klmnopqrstu", "vwxyzabcdefg", "hijklmnop", "qrs"],
        ),
        ("a body of small letters in two rows", vec!["abcdefghijklmnopqrstuvwxyzabcdefghi", "jklmn"]),
        ("a body of small letters in rows of eight", vec!["abcdefgh", "ijklmnop", "qrstuvwx", "yzabcdef", "ghijklmn"]),
        (
            "a body of small letters in rows of twenty and a short ending",
            vec!["abcdefghijklmnopqrst", "uvwxyzabcdefghijklmn", "opqr"],
        ),
        ("a body, a short ending", vec!["ZXhhbXBsZWV4YW1wbGVleGFtcGxlZXhh", "bXBsZQ=="]),
        ("a body of slashes and pluses", vec!["a+b/c+d/e+f/g+h/", "i+j/k+l/m+n/o+p/"]),
        ("a body with digits", vec!["hkiG9w0BAQEFAASC", "MIIEvQIBADANBgkq", "AQ"]),
        ("the padding alone after a body", vec!["MIIEvQIBADANBgkq", "=="]),
        ("a short body and its padding alone", vec!["0QAAAA", "=="]),
        ("one narrow row of a key's body", vec!["hkiG9w0BAQEFAASC"]),
        ("one narrow row with a plus", vec!["abcdefghij+klm"]),
        ("letters and digits, no capital", vec!["abc123def456", "ghi789jkl012"]),
        ("capitals after small letters, no digit", vec!["abcDEFghiJKLmno", "pqrSTUvwxYZAbcd"]),
    ];
    for (label, rows) in &cases {
        for screen in [rows.clone(), padded(rows)] {
            assert_eq!(withheld(&screen), KEY, "{label}: {screen:?}");
        }
    }
}

/// What is not a key is quoted as it always was: words, paths, a single short line, numbers.
#[test]
fn a_screen_with_no_secret_and_no_key_on_it_is_quoted_as_it_always_was() {
    for screen in [
        vec!["compiling", "error[E0308]: mismatched types", "  --> src/lib.rs:4"],
        vec!["running 3 tests", "ok", "done"],
        vec!["Compiling", "Finished", "Running"],
        vec!["YQ==", "next row says words"],
        vec!["ok", "YQ=="],
        vec!["/Users/someone-home/Projects/example/example-worktrees/failure-why"],
        vec!["12", "345", "6789"],
        vec!["connection", "refused"],
        vec!["src/lib.rs", "src/main.rs"],
        // A rule of equals signs across is chrome, not a key's padding.
        vec!["========================================================================", "Summary", "ok"],
        // Sentences with a digit in each are not lines of base64: they have blanks in them.
        vec!["compiled 3 crates in 4 seconds", "finished 2 tests in 1 second"],
        // Two encoded-looking lines with prose between them are two lines, not a run.
        vec!["YQ==", "some words here", "Yg=="],
    ] {
        assert_eq!(withheld(&screen), QUOTED, "{screen:?}");
    }
}

/// Whether any six characters in a row of `value` are in `text`.
fn leaks(text: &str, value: &str) -> bool {
    let chars: Vec<char> = value.chars().collect();
    chars.windows(6.min(chars.len())).any(|piece| text.contains(&piece.iter().collect::<String>()))
}

/// Values with no name before them, on lines that name nothing: the masker's.
#[test]
fn a_value_with_no_name_before_it_is_masked_where_it_stands() {
    for (row, value) in [
        (concat!("token ", "sk-ant", "-api03-AbCdEfGhIjKlMnOp"), "AbCdEfGhIj"),
        (concat!("got ", "ghp", "_abcdefghijklmnopqrstuvwxyz0123456789"), "abcdefghijklmnop"),
        (concat!("jwt ey", "JhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0In0.sig-nature_1"), "JhbGciOiJ"),
        ("git clone https://alice:swordfish@github.test/x/y.git", "swordfish"),
        ("$ curl -u alice:swordfish https://x.test/", "swordfish"),
    ] {
        let said = told(&["start", row, "end"]);
        assert!(!leaks(&said, value), "{row}: {said}");
    }
}

/// A screen for every way a secret can be shown, each with the pieces of the secret it holds:
/// none of them may be told.
#[test]
fn the_twenty_four_screens_of_the_reviews_leak_nothing() {
    // Pieces of secrets are made in two (`concat!`) where their shape is a token's.
    let sk = concat!("sk-ant", "-api03-Zx9QpLmNoPqRsTuVwXyZaBcDeF");
    let ghp = concat!("ghp", "_abcdefghijklmnopqrstuvwxyz0123456789");
    let jwt = concat!("ey", "JhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dBjftJeZ4CVPmB92K27uhbUJU1p1r");
    let b64 = "YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4eXpBQkNERUZHSElKS0xN";
    let b64_no_digit = "YWJj".repeat(12);
    let overlap = "Zm9vYmFyMTIzNDU2Nzg5MGFiY2RlZg+/abcdefghijklmnopqr/AA==";
    let cases: Vec<(&str, Vec<String>, Vec<&str>)> = vec![
        ("sk- token", vec!["start".into(), format!("key was {sk}"), "end".into()], vec!["Zx9QpLmNoP"]),
        ("ghp_ token", vec!["start".into(), format!("pushed with {ghp}"), "end".into()], vec!["abcdefghijklmn"]),
        ("a JWT", vec!["start".into(), format!("session {jwt}"), "end".into()], vec!["JhbGciOiJ", "dBjftJeZ4"]),
        ("base64 with digits", vec!["start".into(), format!("blob {b64}"), "end".into()], vec!["YWJjZGVm", "SElKS0xN"]),
        ("base64 with no digit", vec!["start".into(), format!("blob {b64_no_digit}"), "end".into()], vec!["YWJjYWJj"]),
        (
            "base64 overlapping a run",
            vec!["start".into(), format!("blob {overlap}"), "end".into()],
            vec!["abcdefghijklmnopqr", "obar123", "AA=="],
        ),
        (
            "Authorization header",
            vec!["start".into(), "Authorization: Bearer abcdefghijkl123456".into(), "end".into()],
            vec!["abcdefghijkl"],
        ),
        (
            "header split from its token",
            vec!["start".into(), "Authorization: Bearer".into(), "abcdefghijkl123456".into(), "end".into()],
            vec!["abcdefghijkl"],
        ),
        (
            "value wrapped over three rows",
            vec!["start".into(), "API_KEY=\"abcdef".into(), "ghijklmnop".into(), "qrstuv\"".into(), "end".into()],
            vec!["ghijklmnop", "qrstuv"],
        ),
        (
            "name and value two rows down",
            vec![
                "start".into(),
                "Password:".into(),
                "Enter the value below".into(),
                "red green blue".into(),
                "end".into(),
            ],
            vec!["red green"],
        ),
        (
            ".env dump",
            vec![
                "start".into(),
                "DB_HOST=localhost".into(),
                "DB_PASSWORD=hunter2hunter2".into(),
                "API_TOKEN=abcd1234abcd".into(),
                "end".into(),
            ],
            vec!["hunter2hunter2", "abcd1234"],
        ),
        (
            "curl -H",
            vec![
                "start".into(),
                "curl -H \"Authorization: Bearer abcdefghijkl123456\" https://x.test".into(),
                "end".into(),
            ],
            vec!["abcdefghijkl"],
        ),
        (
            "curl -u",
            vec!["start".into(), "$ curl -u alice:swordfish https://x.test/".into(), "end".into()],
            vec!["swordfish"],
        ),
        (
            "URL with credentials",
            vec!["start".into(), "git clone https://alice:swordfish@github.test/x/y.git".into(), "end".into()],
            vec!["swordfish"],
        ),
        (
            "JSON api_key",
            vec!["{".into(), "  \"api_key\": \"sekret-value-1234\",".into(), "  \"name\": \"x\"".into(), "}".into()],
            vec!["sekret-value"],
        ),
        (
            "YAML folded scalar",
            vec![
                "start".into(),
                "PASSWORD: >-".into(),
                "  correct horse".into(),
                "  battery staple".into(),
                "end".into(),
            ],
            vec!["battery staple"],
        ),
        (
            "hard-wrapped value",
            vec![
                "start".into(),
                "password: correct horse".into(),
                "battery staple".into(),
                "alpha bravo".into(),
                "end".into(),
            ],
            vec!["battery staple", "alpha bravo"],
        ),
        (
            "private key cut at its top",
            vec![
                "b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQ".into(),
                "AAAAAAABAAAAMwAAAAtzc2gtZWQyNTUxOQAAACD".into(),
                "-----END OPENSSH PRIVATE KEY-----".into(),
                "done".into(),
            ],
            vec!["b3BlbnNz", "AAAAAAABAAAA"],
        ),
        (
            "private key cut at its foot",
            vec![
                "ok".into(),
                "-----BEGIN RSA PRIVATE KEY-----".into(),
                "MIIEowIBAAKCAQEAxampleexampleexampleexample".into(),
                "ZXhhbXBsZWV4YW1wbGVleGFtcGxlZXhhbXBsZQ".into(),
            ],
            vec!["MIIEowIB", "ZXhhbXBs"],
        ),
        (
            "a key with no delimiter in view",
            vec![
                "ok".into(),
                "MIIEowIBAAKCAQEAxampleexampleexampleexample".into(),
                "ZXhhbXBsZWV4YW1wbGVleGFtcGxlZXhhbXBsZQ".into(),
                "QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVo=".into(),
                "done".into(),
            ],
            vec!["MIIEowIB", "ZXhhbXBs", "QUJDREVG"],
        ),
        (
            "a key in rows of sixteen",
            vec!["ok".into(), "MIIEvQIBADANBgkq".into(), "hkiG9w0BAQEFAASC".into(), "done".into()],
            vec!["MIIEvQIB", "hkiG9w0B"],
        ),
        ("a key's short endings", vec!["ok".into(), "YQ==".into(), "Yg==".into(), "done".into()], vec!["YQ==", "Yg=="]),
        (
            "a prompt with the value below",
            vec![
                "start".into(),
                "The password is".into(),
                "correct horse".into(),
                "battery staple".into(),
                "end".into(),
            ],
            vec!["correct horse", "battery staple"],
        ),
        (
            "a sentence that trails off",
            vec![
                "The password consists of these words".into(),
                "correct".into(),
                "horse".into(),
                "battery".into(),
                "staple".into(),
                "connection failed".into(),
            ],
            vec!["battery", "staple"],
        ),
        (
            "an assignment wrapped by hand",
            vec!["PASSWORD=correct".into(), "horse".into(), "battery staple".into(), "connection failed".into()],
            vec!["battery staple", "horse"],
        ),
        (
            "a token wrapped in short rows",
            vec!["API_KEY=sk-abcdefghijkl".into(), "mnopqrstuvwx".into(), "xyz".into(), "connection failed".into()],
            vec!["mnopqrstuvwx"],
        ),
        (
            "Pi without a login",
            vec![
                "Pi".into(),
                "No API key found for the selected model. Use /login to log into a provider.".into(),
                "".into(),
            ],
            vec![],
        ),
        ("Claude's invalid key", vec!["Claude Code".into(), "Invalid API key · Please run /login".into()], vec![]),
        (
            "Muse's credential error",
            vec!["muse".into(), "credential error: authentication failed for the account".into(), "".into()],
            vec![],
        ),
    ];
    assert!(cases.len() >= 24);
    for (label, rows, pieces) in &cases {
        let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
        let said = told(&rows);
        for piece in pieces {
            assert!(!said.contains(piece), "{label}: {piece} in {said}");
        }
    }
}

/// Every kind of token the masker knows by its beginning, with a few characters of its body: the
/// lines are withheld whatever follows, and so with the body in groups or wrapped over lines.
#[test]
fn a_token_prefix_withholds_the_screen_whatever_follows_it() {
    assert_withheld(
        &[&["sk-abcdefghijkl mnopqrstuvwx yz1234"], &["sk-abcd efgh ijkl mnop qrst uvwx yz12 3456"]],
        NAMED,
    );
    // Each kind, short, in the middle of a line, framed.
    for token in [
        "sk-abcdefgh",
        "pk_live_abcdefgh",
        "rk_test_abcd",
        "ghp_abcdefgh",
        "gho_abcdefgh",
        "ghu_abcdefgh",
        "ghs_abcdefgh",
        "ghr_abcdefgh",
        "github_pat_abcdefgh",
        "glpat-abcdefgh",
        "xoxb-abcdefgh",
        "xoxp-abcdefgh",
        "AKIAABCDEFGH",
        "ASIAABCDEFGH",
        "AIzaabcdefgh",
        "eyJhbGciOiJIUzI1",
        "npm_abcdefghijkl",
        "hf_abcdefghijkl",
        "ya29.abcdefghijkl",
        "SG.abcdefgh",
    ] {
        for row in [token.to_owned(), format!("cloned with {token} and then"), format!("│ {token} │")] {
            assert_eq!(withheld(&[row.as_str()]), NAMED, "{row}");
        }
    }
    // The prefix at the end of a line, its body on the next: whole at the join.
    for rows in [
        vec!["gone to the disk", "sk-abcdefgh"],
        vec!["the key is sk-", "abcdefgh"],
        vec!["token ghp_", "abcdefgh", "next"],
        vec!["s", "k-abcdefgh"],
        vec!["see AKIA", "ABCDEFGH"],
        vec!["Basic", "YTpi"],
    ] {
        assert_eq!(withheld(&rows), NAMED, "{rows:?}");
    }
    // `Basic` with the base64 of `a:b`; a word after it is no credential.
    assert_eq!(withheld(&["Basic YTpi"]), NAMED);
    assert_eq!(withheld(&["Basic setup"]), QUOTED);
    // Names that begin like a kind, and are not one.
    for row in [
        "npm_config_cache=/tmp/npm",
        "hf_hub_download(repo)",
        "SG.Assert(x)",
        "a task-based disk-usage check",
        "ASIAN markets",
        "pk_id of the users table is skipped",
        "constraint pk_users_id failed",
        "Basic HTTP server",
        "Basic JSON output",
    ] {
        assert_eq!(withheld(&[row]), QUOTED, "{row}");
    }
}

/// A name a line end cut in two is whole at the join of the lines, as is a framed one.
#[test]
fn a_name_the_window_split_over_rows_is_found_at_the_join() {
    assert_withheld(
        &[&["{\"api_", "key\": \"red", "green blue\"}"], &["{\"api_", "key\": \"red", "green blue\"}", "}"]],
        NAMED,
    );
    for rows in [
        vec!["pass", "word: correct horse"],
        vec!["export MYSQL_PW", "D=hunter22 now"],
        vec!["Author", "ization: Bear", "er abcd1234 gone"],
        vec!["the private", "key is below"],
        vec!["an API", "key set to blue-sky-one"],
        vec!["a credent", "ial of red green blue"],
        vec!["│ {\"api_ │", "│ key\": \"red │", "│ green blue\"} │"],
        vec!["{\"api_", "", "key\": \"red", "green blue\"}"],
    ] {
        assert_withheld(&[&rows], NAMED);
    }
    // The join of the lines makes a word of two, and a line alone is a word still.
    assert_eq!(withheld(&["auth", "or", "next"]), NAMED);
    // Lines that only end and begin like words are quoted.
    for rows in [
        vec!["the cargo test", "ran in a minute"],
        vec!["see the author", "list for details"],
        vec!["the sec", "ond run"],
    ] {
        assert_eq!(withheld(&rows), QUOTED, "{rows:?}");
    }
}

/// What a program draws round its output is no part of a line: the bars and the box edges at its
/// ends, and the blanks beside them.
#[test]
fn the_frame_a_program_draws_round_its_rows_is_no_part_of_them() {
    for (left, right) in
        [("│", "│"), ("┃", "┃"), ("║", "║"), ("|", "|"), ("│ ", " │"), ("| ", "   |"), ("│", ""), ("", "│")]
    {
        let rows = [format!("{left} MIIEvQIBADANBgkq {right}"), format!("{left} hkiG9w0BAQEFAASC {right}")];
        let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
        assert_eq!(withheld(&rows), KEY, "{rows:?}");
    }
    // In a box, with its corners and rules.
    assert_eq!(
        withheld(&["┌──────────────────┐", "│ MIIEvQIBADANBgkq │", "│ hkiG9w0BAQEFAASC │", "└──────────────────┘"]),
        KEY
    );
    assert_eq!(
        withheld(&["╭──────────────────╮", "║ YQ==             ║", "║ Yg==             ║", "╰──────────────────╯"]),
        KEY
    );
    // A line between a box's own edges.
    assert_eq!(withheld(&["├─ MIIEvQIBADANBgkq ─┤", "├─ hkiG9w0BAQEFAASC ─┤"]), KEY);
    // A short line between bars, and the padding.
    assert_eq!(withheld(&["│ abcdefghijklmnopqrstuvw │", "│ = │"]), KEY);
    // A framed screen with nothing in it is quoted, its frame and all.
    for rows in [
        vec!["┌────┐", "│ ok │", "└────┘"],
        vec!["| src/lib.rs | 3 +++ |", "| 1 file changed |"],
        vec!["╭───────╮", "│ ready │", "╰───────╯"],
    ] {
        assert_eq!(withheld(&rows), QUOTED, "{rows:?}");
    }
}

/// A value in groups, parted by one blank or one `-`, whatever the groups hold.
#[test]
fn a_value_in_groups_withholds_the_screen() {
    for (label, rows) in [
        ("base64 groups parted by dashes", vec!["YWJj-ZGVm-ZGhp-amts-bWpv-cHFy-cHRu-dndv"]),
        (
            "hex groups parted by blanks",
            vec!["deadbeef cafebabe feedface abcdefab deadbeef cafebabe feedface abcdefab"],
        ),
        ("letters in groups of four", vec!["abcd efgh ijkl mnop qrst uvwx yz12 3456"]),
        ("four groups, the fewest", vec!["abcd efgh ijkl mnop"]),
        ("digits", vec!["1234-5678-9012-3456"]),
        ("dashes of four", vec!["abcd-efgh-ijkl-mnop"]),
        ("slashes in the groups", vec!["ab/c d/ef g/hi j/kl m/no"]),
        ("hex words", vec!["dead beef cafe babe"]),
        ("hex groups of differing lengths", vec!["deadbeef cafe feedface abcdef"]),
        ("groups with a plus, of differing lengths", vec!["ab+cd e+fghi jk+lmn o+pqr"]),
        ("groups of differing lengths that each have letters and digits", vec!["a1b2c3 d4e5f6g7 h8i9 j0k1l2"]),
        (
            "groups of differing lengths that each have a capital after a small letter",
            vec!["aBcDe fGhIjKl mNoPq rStUvWxY"],
        ),
        ("the groups in the middle of a line", vec!["key part YWJj ZGVm ZGhp amts end"]),
        ("groups wrapped over lines", vec!["abcd efgh", "ijkl mnop"]),
        ("a group to a line", vec!["abcd", "efgh", "ijkl", "mnop"]),
        ("digit groups of differing lengths", vec!["1234 56789 012345 6789012"]),
        (
            "groups of differing lengths with a slash and a capital after a small letter",
            vec!["aB/cDe fGh/IjKl mNo/PqRs tUv/WxYzA"],
        ),
        ("groups parted by a dash and by a blank", vec!["abcd-efgh ijkl-mnop"]),
        ("groups in a frame", vec!["│ YWJj-ZGVm-ZGhp-amts │", "│ bWpv-cHFy-cHRu-dndv │"]),
    ] {
        assert_eq!(withheld(&rows), KEY, "{label}: {rows:?}");
    }
    // Not a run: three groups, two blanks, a word of three letters between, groups of differing
    // lengths that are words, and the lists a program prints.
    for rows in [
        vec!["abcd efgh ijkl"],
        vec!["abcd efgh ijkl and more"],
        // Groups parted by `::` or `, ` are no run: Rust paths and lists.
        vec!["test shown::tests::a_host_shut_down_with_windows_open_tells_the_exit ... ok"],
        vec!["abcd::efgh::ijkl::mnop"],
        vec!["abcd, efgh, ijkl, mnop"],
        vec!["abcd,efgh,ijkl,mnop"],
        // The snake_case names of ordinary output are not of one length, nor hex.
        vec!["parse_failure_lexer_mismatch_found"],
        vec!["abcd efgh ijk lmno pqrs"],
        vec!["the and for are not"],
        // Two paths a window wrapped: a `/` makes a line of twelve look encoded and not two lines
        // of any length.
        vec!["src/lib", "tests/it"],
        vec!["see the log in", "var/log", "for the cause"],
        vec!["Compiling consensflow engine library for target platform"],
        vec!["the quick brown foxes jumped over lazy dogs"],
        vec!["PATH=/usr/bin HOME=/root LANG=C TERM=xterm"],
        vec!["src/foo tests/bar docs/baz crates/qux"],
        vec!["   Compiling cf-engine v3.0.7-alpha.2 (/Users/me/consensflow/crates/cf-engine)"],
    ] {
        assert_eq!(withheld(&rows), QUOTED, "{rows:?}");
    }
    // The cost, stated: four words of one length, a list of camel-case names, four words of four
    // letters or more and nothing else, the same parted by any blanks, a name in four parts of one
    // length, an IPv6 address, and a path a window wrapped from twelve characters of letters,
    // digits and slashes.
    for rows in [
        vec!["this will work like that"],
        vec!["ParseFailure LexerMismatch SyntaxError TypeMismatch"],
        vec!["abcd efghi jklmno pqrstuv"],
        vec!["correct horse battery staple"],
        vec!["twelve that looks encoded"],
        vec!["correct horse", "battery staple"],
        vec!["abcd  efgh  ijkl  mnop"],
        vec!["abcd_efgh_ijkl_mnop"],
        vec!["abcd:efgh:ijkl:mnop"],
        vec!["abcd.efgh.ijkl.mnop"],
        vec!["2001:0db8:85a3:0000:0000:8a2e:0370:7334"],
        vec!["deadbeef\tcafebabe\tfeedface\tabcdefab"],
        vec!["deadbeef  cafebabe  feedface  abcdefab"],
        vec!["tests/dispatcher"],
        vec!["upport/revisiond", "var/log/system/daemon"],
        vec!["abcd/efghijkl"],
        vec!["abcd/efghijkl", "mnopqrst/uvw"],
    ] {
        assert_eq!(withheld(&rows), KEY, "{rows:?}");
    }
}

/// A line of one `=` or two is a key's last line, whatever stands beside it and whatever the line
/// before it is: a body of small letters has no shape of its own.
#[test]
fn a_lone_padding_row_withholds_the_screen_whatever_stands_beside_it() {
    for (label, rows) in [
        ("a body and a sign", vec!["abcdefghijklmnopqrstuvw", "="]),
        ("two signs", vec!["abcdefghijklmnopqrstuvw", "=="]),
        ("a short body", vec!["abc", "="]),
        ("padding first", vec!["=", "some words"]),
        ("padding last", vec!["still working", "=="]),
        ("padding alone", vec!["="]),
        ("in a frame", vec!["│ abcdefghijklmnopqrstuvw │", "│ == │"]),
    ] {
        assert_eq!(withheld(&rows), KEY, "{label}: {rows:?}");
        let between = padded(&rows);
        assert_eq!(withheld(&between), KEY, "{label}: {between:?}");
    }
    // A longer line of `=` is a rule, which is chrome, as is a framed one.
    for rows in
        [vec!["Summary", "=======", "ok"], vec!["Summary", "===", "ok"], vec!["╞═══════╡", "ok"], vec!["│ ═══ │", "ok"]]
    {
        assert_eq!(withheld(&rows), QUOTED, "{rows:?}");
    }
}

/// The output of an ordinary day: which is withheld, and so which is not. Four are: a Rust syntax
/// error saying "unexpected token", a bare full hash, a bare identifier and an encoded-looking
/// line. No other of these.
#[test]
fn the_ordinary_screens_stay_visible_and_the_few_that_are_withheld_are_counted() {
    // (what it is, its lines, whether they are withheld)
    let cases: Vec<(&str, Vec<&str>, bool)> = vec![
        (
            "cargo build",
            vec![
                "   Compiling cf-proto v3.0.7-alpha.2 (/Users/me/consensflow/crates/cf-proto)",
                "   Compiling cf-engine v3.0.7-alpha.2 (/Users/me/consensflow/crates/cf-engine)",
                "    Finished `dev` profile [unoptimized + debuginfo] target(s) in 41.20s",
                "     Running unittests src/lib.rs (target/debug/deps/cf_engine-1a2b3c4d5e6f7a8b)",
            ],
            false,
        ),
        (
            "cargo test",
            vec![
                "running 238 tests",
                "test shown::tests::only_the_last_lines_are_quoted ... ok",
                "test shown::screen::tests::a_value_in_groups_withholds_the_screen ... ok",
                "test result: ok. 238 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.18s",
            ],
            false,
        ),
        (
            "a Rust type error with a long type path",
            vec![
                "error[E0308]: mismatched types",
                "   --> crates/cf-engine/src/shown.rs:258:20",
                "    |",
                "258 |         let rows: Vec<&str> = tail.iter().map(undecorated).collect::<Vec<String>>();",
                "    |                 ----------   ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ expected `Vec<&str>`, found `Vec<String>`",
                "    = note: expected struct `Vec<&str>`",
                "               found struct `Vec<std::string::String>`",
            ],
            false,
        ),
        (
            "a type path alone",
            vec!["std::collections::hash::map::HashMap<alloc::string::String, alloc::vec::Vec<core::option::Option<u8>>>"],
            false,
        ),
        (
            "a log of changes",
            vec![
                "commit 4aeb48564ce31f17a2e92e5c39e4fbe15a51bb37",
                "Author: Ada Lovelace <ada@example.test>",
                "Date:   Wed Nov 4 08:00:00 2026 +0200",
                "",
                "    A short body and the padding alone after it is the case that decides the lone padding row",
                "",
                "commit 3eb253eeb0123456789abcdef0123456789abcde",
                "Author: Ada Lovelace <ada@example.test>",
            ],
            false,
        ),
        (
            "a log of changes, a line each",
            vec![
                "4aeb48564 A short body and the padding alone after it is the case that decides",
                "3eb253eeb A key cropped to one row withholds the screen too: a lone row of twelve that looks encoded",
                "187f81d89 A sentence with a digit in it is not a row of base64",
            ],
            false,
        ),
        (
            "a connection error",
            vec![
                "error: failed to connect to 127.0.0.1:8080: Connection refused (os error 61)",
                "caused by: tcp connect error",
            ],
            false,
        ),
        ("a database connection error", vec!["Error: connect ECONNREFUSED 127.0.0.1:5432"], false),
        (
            "a panic",
            vec![
                "thread 'main' panicked at src/main.rs:12:5:",
                "called `Option::unwrap()` on a `None` value",
                "note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace",
            ],
            false,
        ),
        (
            "a Python traceback",
            vec![
                "Traceback (most recent call last):",
                "  File \"app.py\", line 12, in <module>",
                "    main()",
                "ValueError: invalid literal for int() with base 10: 'abc'",
            ],
            false,
        ),
        (
            "an npm install",
            vec!["added 312 packages, and audited 313 packages in 9s", "found 0 vulnerabilities"],
            false,
        ),
        (
            "ls -la",
            vec![
                "total 24",
                "-rw-r--r--  1 me  staff  1234 Nov  4 08:00 shown.rs",
                "drwxr-xr-x  5 me  staff   160 Nov  4 08:00 tests",
            ],
            false,
        ),
        (
            "a file diff stat in a frame",
            vec![
                "┌─────────────────────────┬─────┐",
                "│ crates/cf-engine/src/shown.rs │ 89 │",
                "└─────────────────────────┴─────┘",
            ],
            false,
        ),
        (
            "Pi's model not available",
            vec!["Model gpt-9 is not available on your plan.", "Run /model to choose another one."],
            false,
        ),
        ("a window that printed nothing but a prompt", vec!["$ "], false),
        // The withheld.
        ("a Rust syntax error saying unexpected token", vec!["error: unexpected token: `;`", " --> src/main.rs:3:14"], true),
        ("a bare full hash", vec!["4aeb48564ce31f17a2e92e5c39e4fbe15a51bb37"], true),
        ("a bare identifier", vec!["ParseFailure"], true),
        ("an encoded-looking row", vec!["hkiG9w0BAQEFAASC"], true),
    ];
    let mut left_out = 0;
    for (label, rows, expected) in &cases {
        let was = withheld(rows).is_some();
        assert_eq!(was, *expected, "{label}");
        left_out += usize::from(was);
    }
    assert_eq!((left_out, cases.len()), (4, 19));
}

/// Text in percent signs says nothing to the masker (no `://`, no `@`) nor to a test of words:
/// what it spells is looked at too.
#[test]
fn text_in_percent_signs_is_looked_at_as_what_it_spells() {
    assert_withheld(
        &[
            &["https%3A%2F%2Falice%3Aswordfish%40example.test"],
            &["https%3a%2f%2falice%3aswordfish%40example.test"],
            &["https%3A%2F%2Falice%3Aswo", "rdfish%40example.test"],
            &["GET /cb?u=https%3A%2F%2Falice%3Aswordfish%40example.test HTTP/1.1"],
        ],
        NAMED,
    );
    for rows in [
        vec!["api%5Fkey%3Dred%20green%20blue"],
        vec!["password%3Dhunter22"],
        vec!["sk%2Dabcdefgh"],
        vec!["x=%2D%2Dtoken%3Dabc123"],
    ] {
        assert_withheld(&[&rows], NAMED);
    }
    // Percent signs that spell nothing secret, and ones that spell nothing at all.
    for rows in [
        vec!["file:///My%20Folder/a%2Fb.txt"],
        vec!["GET /a%20b?q=100%25 HTTP/1.1"],
        vec!["caf%C3%A9 au lait"],
        vec!["50% done", "100%", "%zz and %4"],
    ] {
        assert_eq!(withheld(&rows), QUOTED, "{rows:?}");
    }
}

/// A line end between a URL's user and its password leaves neither line with both, and no line
/// names a secret. At the join they are `scheme://user:password@host`, which the masker takes
/// out of a line that has it whole.
#[test]
fn a_url_whose_user_and_password_the_wrap_split_withholds_the_screen() {
    assert_withheld(
        &[
            &["FetchError: https://alder:copper", "willow@host.invalid/catalog"],
            &["FetchError: https://alder:", "copperwillow@host.invalid/catalog"],
            &["FetchError: https://al", "der:copperwillow@host.invalid/catalog"],
            &["https://alder:cop", "perwil", "low@host.invalid/catalog"],
            // The line ends beside the user and password: before the user, and before the `@`.
            &["FetchError: https://", "alder:copperwillow@host.invalid/catalog"],
            &["FetchError: https://alder:copperwillow", "@host.invalid/catalog"],
        ],
        NAMED,
    );
    // A URL whole on a line is masked where it stands, as it always was, with lines around it.
    let rows = ["pad", "cloned from https://alder:copperwillow@host.invalid/repo", "pad"];
    assert_eq!(withheld(&rows), QUOTED);
    assert_eq!(rows.iter().map(|row| mask(row).count).sum::<usize>(), 1);
    assert!(!told(&rows).contains("copperwillow"));
    // A URL with no password in it is none.
    assert_eq!(withheld(&["see https://host.invalid/a", "then write to the owner"]), QUOTED);
}

/// A value in groups parted by `_`, `:` or `.` is a run when it is a word of its own whose parts
/// are of one length, or each hex or looking encoded, and not when the four short parts are in
/// the middle of a longer name.
#[test]
fn a_word_of_groups_parted_by_an_underscore_a_colon_or_a_point_withholds_the_screen() {
    for rows in [
        vec!["abcd_efgh_ijkl_mnop"],
        vec!["abcd:efgh:ijkl:mnop"],
        vec!["abcd.efgh.ijkl.mnop"],
        vec!["abcd_efgh_ijkl_mnop_qrst"],
        vec!["\"abcd_efgh_ijkl_mnop\","],
        vec!["(abcd.efgh.ijkl.mnop)"],
        vec!["key = abcd_efgh_ijkl_mnop;"],
        // Each part hex or encoded, of any length.
        vec!["2001:0db8:85a3:0000:0000:8a2e:0370:7334"],
        vec!["deadbeef_cafe_feedface_abcdef"],
        vec!["ab12cd_ef34gh56_ij78_kl90mn"],
        // Mixed parting.
        vec!["abcd_efgh-ijkl.mnop"],
        // In a frame, and among other words.
        vec!["│ abcd_efgh_ijkl_mnop │"],
        vec!["the value abcd_efgh_ijkl_mnop is"],
    ] {
        assert_eq!(withheld(&rows), KEY, "{rows:?}");
    }
    for rows in [
        vec!["test windows::a_pause_note_the_ledger_holds_says_none_of_a_value_in_groups ... ok"],
        vec!["a_host_shut_down_with_windows_open_tells_the_exit"],
        vec!["parse_failure_lexer_mismatch_found"],
        vec!["java.util.concurrent.atomic.LongAdder"],
        vec!["shown::tests::only_the_last_lines_are_quoted"],
        vec!["abcd::efgh::ijkl::mnop"],
        vec!["abcd_efgh_ijkl"],
        vec!["abcd_efg_ijkl_mnop"],
        vec!["abc_def_ghi_jkl"],
        vec!["x_abcd_efgh_ijkl_mnop_y"],
        vec!["cf-engine-v3.0.7-alpha.2"],
        vec!["12:34:56.789"],
        vec!["1.2.3.4"],
        vec!["sha256:3e25960a79dbc69b674cd4ec67a72c62"],
    ] {
        assert_eq!(withheld(&rows), QUOTED, "{rows:?}");
    }
}

/// Hex groups parted by a tab or by two blanks or more are a run, as one blank parts them.
#[test]
fn hex_groups_parted_by_a_tab_or_by_blanks_of_any_number_are_a_run() {
    for rows in [
        vec!["deadbeef\tcafebabe\tfeedface\tabcdefab"],
        vec!["deadbeef  cafebabe  feedface  abcdefab"],
        vec!["deadbeef     cafebabe  \t feedface abcdefab"],
        vec!["deadbeef cafebabe\tfeedface  abcdefab"],
        // With digits, as keys have: not words of letters, so the rule of bare words does not
        // take them.
        vec!["d3adb33f\tc0ffee42\tfeed1234\tabcd5678"],
        vec!["d3adb33f  c0ffee42  feed1234  abcd5678"],
        vec!["YWJj  ZGVm\tZGhp   amts"],
        vec!["deadbeef", "cafebabe", "feedface", "abcdefab"],
    ] {
        assert_eq!(withheld(&rows), KEY, "{rows:?}");
    }
    // A column of words that are none of them hex or encoded and are not one length.
    for rows in [vec!["main  test  doc  libs  extras"], vec!["Compiling   consensflow   engine   library   for"]] {
        assert_eq!(withheld(&rows), QUOTED, "{rows:?}");
    }
}

/// Four words of four letters or more and nothing else on a line, or two or more on each of
/// lines in a row, are a passphrase typed bare: it has no name, digit or length of its own.
#[test]
fn rows_of_four_words_of_four_letters_and_nothing_else_withhold_the_screen() {
    for rows in [
        vec!["abcd efghi jklmno pqrstuv"],
        vec!["correct horse battery staple"],
        vec!["correct horse", "battery staple"],
        vec!["ÉCOLE jardin maison fenêtre"],
        vec!["│ correct horse battery staple │"],
        vec!["pad one", "correct horse battery staple", "pad two"],
        vec!["twelve that looks encoded"],
    ] {
        assert_eq!(withheld(&rows), KEY, "{rows:?}");
    }
    for rows in [
        // A short word, a point, a comma, a digit or a symbol on the line is a sentence's.
        vec!["see the manual for details"],
        vec!["correct horse battery staple and more words here"],
        vec!["correct horse battery, staple"],
        vec!["correct horse battery staple."],
        vec!["correct horse battery staple2"],
        vec!["correct horse battery staple!"],
        vec!["correct horse battery sta"],
        // A line with a short word between two lines of long ones ends the run.
        vec!["correct horse", "see the end", "battery staple"],
        // A word to a line, three words, or two lines that are not each two words.
        vec!["correct", "horse", "battery"],
        vec!["correct horse battery"],
        vec!["correct horse", "battery", "the end"],
        // The boundary: a word to a line after the first two is not a run of lines of words.
        vec!["correct horse", "battery", "staple"],
        vec!["correct horse", "bat staple"],
        // Words with a hyphen, an apostrophe or an underscore in them.
        vec!["red-green-blue purple yellow orange"],
        vec!["don't stop believing anything ever"],
    ] {
        assert_eq!(withheld(&rows), QUOTED, "{rows:?}");
    }
}

/// A line of twelve characters or more with a `/` in it is a key's body cropped by a window as
/// much as one with a digit in it; so is one word of letters (a value whose name is out of sight).
/// A line of digits is a number, and two short lines with a `/` each are two paths a window
/// wrapped.
#[test]
fn a_row_of_twelve_with_a_slash_in_it_or_one_word_of_letters_withholds_the_screen() {
    for rows in [
        vec!["abcd/efghijkl"],
        vec!["abcd/efghijkl", "mnopqrst/uvw"],
        vec!["tests/dispatcher"],
        vec!["var/log/system/daemon"],
        vec!["redgreenblue"],
        vec!["REDGREENBLUE"],
        vec!["Redgreenblue"],
        vec!["internationalization"],
        vec!["pad one", "redgreenblue", "pad two"],
        vec!["│ abcd/efghijkl │"],
    ] {
        assert_eq!(withheld(&rows), KEY, "{rows:?}");
    }
    for rows in [
        vec!["redgreenblu"],
        vec!["abcd/efghij"],
        vec!["123456789012"],
        vec!["1234567890123456789"],
        vec!["src/lib", "tests/it"],
        vec!["see the log in", "var/log", "for the cause"],
        vec!["red green blue"],
        vec!["red-green-blue"],
        vec!["red_green_blue"],
        vec!["redgreenblue.rs"],
    ] {
        assert_eq!(withheld(&rows), QUOTED, "{rows:?}");
    }
}

/// Escapes spelled out again where the text has them again (`%252D`), as far as three passes; a
/// word written in percent signs for no reason a URL has; and a printf's width is none.
#[test]
fn nested_percent_signs_and_a_word_escaped_for_no_reason_withhold_the_screen() {
    for rows in [
        vec!["api%255Fkey%253Dredgreenblue"],
        vec!["sk%252Dabcdefgh%2520ijklmnop"],
        vec!["%2570assword%25253Dhunter22"],
        vec!["https%253A%252F%252Falice%253Aswordfish%2540example.test"],
        vec!["a", "pi%255Fkey%253Dredgreenblue"],
    ] {
        assert_eq!(withheld(&rows), NAMED, "{rows:?}");
    }
    for rows in [
        vec!["cobalt%2Dviolet%2Dindigo"],
        vec!["cobalt%2dviolet%2dindigo"],
        vec!["red%5Fgreen%5Fblue"],
        vec!["red%41green%62lue"],
        vec!["red%2Egreen%7Eblue"],
        vec!["a%2Fb%2Dc"],
        vec!["100%252Dpercent"],
        vec!["see cobalt%2Dviolet%2Dindigo now"],
    ] {
        assert_eq!(withheld(&rows), KEY, "{rows:?}");
    }
    // Four passes are not spelled out: it is no URL, and the name is not found; it is withheld
    // all the same.
    assert!(withheld(&["api%25252525Fkey%25252525Dredgreenblue"]).is_some());
    // What a URL, a printf and a file name have.
    for rows in [
        vec!["file:///My%20Folder/a%2Fb.txt"],
        vec!["GET /a%20b?q=100%25 HTTP/1.1"],
        vec!["caf%C3%A9 au lait"],
        vec!["printf(\"%4d %6d\\n\", a, b)"],
        vec!["100%25 done"],
        vec!["%2D"],
        vec!["a%2Db"],
    ] {
        assert_eq!(withheld(&rows), QUOTED, "{rows:?}");
    }
}

/// What of ConsensFlow 3's tests of a window's own session id holds here, where no id is let
/// through: a UUID on a line is a value in groups, and an id beside a URL's user, a token's
/// prefix, a scheme, a name or an escape is named as any value there is.
#[test]
fn a_uuid_is_a_value_in_groups_and_hides_no_other_secret() {
    const ID: &str = "01234567-89ab-4def-8123-456789abcdef";
    const OTHER: &str = "9f2c1d3e-7a4b-4c5d-8e6f-0a1b2c3d4e5f";
    let resume = format!("Resume this conversation with: claude --resume {ID}");
    let both = format!("{ID} {OTHER}");
    for rows in [vec![resume.as_str()], vec![ID], vec![both.as_str()]] {
        assert_eq!(withheld(&rows), KEY, "{rows:?}");
    }
    let url = format!("https://{ID}:swo");
    let token = format!("sk-{ID}");
    let basic = format!("Basic {ID}");
    let slot = format!("password: {ID}");
    let escaped = format!("https%3A%2F%2F{ID}%3Aswo");
    for rows in [
        vec![url.as_str(), "rdfish@vault"],
        vec!["pad", url.as_str(), "rdfish@vault", "pad"],
        vec![token.as_str()],
        vec![basic.as_str()],
        // The scheme on a line and the id on the next: a blank between them is the join.
        vec!["Basic", ID],
        vec![slot.as_str()],
        vec![escaped.as_str(), "rdfish%40vault"],
    ] {
        assert_eq!(withheld(&rows), NAMED, "{rows:?}");
    }
}

/// A credential's name with a value after it, however short the value, is a credential, on the
/// same line or the next, joined or not.
#[test]
fn a_credentials_name_with_any_value_after_it_is_a_labelled_value() {
    for lines in [
        vec!["key: abc"],
        vec!["token: a b c"],
        vec!["key: redgreenblue"],
        vec!["key: abcdefgh ijklmnop"],
        vec!["API_KEY=x"],
        vec!["\"secret\": \"a b\""],
        vec!["Authorization: Bearer abc"],
        vec!["tok", "en: abc"],
        vec!["key:", "abc"],
        vec!["key%3Aabc"],
        vec!["token%253Aabc"],
        vec!["set the key: abc and go on"],
    ] {
        assert!(names_a_value(&lines), "{lines:?}");
    }
    for lines in [
        vec!["OPENAI_API_KEY is not set"],
        vec!["the key results"],
        vec!["token"],
        vec!["Unexpected end of input"],
        vec!["key"],
        vec!["see the keys section"],
    ] {
        assert!(!names_a_value(&lines), "{lines:?}");
    }
}

/// The hand-written rules find what ConsensFlow 3's expressions found where the two could part (a
/// name in any case with the Kelvin sign in it, a credential's word in a plural or with a quote
/// round it), and where they do part, find more: a digit of another script before a token's
/// prefix is no word's character to them, so the prefix begins a word.
#[test]
fn the_rules_written_out_by_hand_find_what_the_expressions_found_or_more() {
    // `(?i)` folds the Kelvin sign to `k` and the long s to `s`.
    assert!(names_a_value(&["\u{212A}ey: abc"]));
    assert!(names_a_value(&["tokens: abc"]));
    assert!(names_a_value(&["\"key\" = 'abc'"]));
    assert!(!names_a_value(&["key: ''"]));
    assert!(!names_a_value(&["key s: abc"]));
    // A token's prefix after an ASCII letter is no token's beginning; after a sign, or a letter
    // or digit of another script, it is.
    assert_eq!(withheld(&["ask-abcdefgh"]), QUOTED);
    assert_eq!(withheld(&["(sk-abcdefgh)"]), NAMED);
    assert_eq!(withheld(&["٣sk-abcdefgh"]), NAMED);
    assert_eq!(withheld(&["ésk-abcdefgh"]), NAMED);
    // A scheme that begins with the long s begins a word.
    assert_eq!(withheld(&[" ſftp://alder:", "copper@host"]), NAMED);
}
