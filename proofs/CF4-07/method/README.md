# How the numbers in ../answer.md were made

All scripts read the ConsensFlow 3 repository (`~/Projects/ngvoicu/consensflow`, commit
`ddbf936b272a8bd8307ba7e3acebffac5ce283d6`, version `3.0.7-alpha.5`) and write nothing into it.
Run Python with `-I`.

- `census.py <repo>` → `census.json`: lines per Rust file, code and tests apart. Every line counts (blank and
  comment lines too). A line is a test line when its file is under a `tests/` or `testing/` folder, is named
  `tests.rs`, `*_tests.rs` or `*_test.rs`, is the target of a `#[cfg(test)] mod x;`, or sits inside an inline
  `#[cfg(test)] mod x { … }` block (matched by indent).
- `count.py`: the same census by the chief's file rule, to compare with the chief's figures.
- `mods.py`, `carry.py`: per-module tagging rules (reader's / board's) for cf-harness and cf-panes.
- `fnr.py`: brace-matched function spans, to size a function in a mixed module.
- `enginetests.py`: the probe that sorts cf-engine's test files into reader-only, board-rule-on-the-old-fake,
  and no-window piles (token regexes are generous: the reader pile is an upper bound).
- `plants.py <repo>`: sorts the 9,457 plants in `tests/plants` by what they edit and the files by what they run (`-p` crates), with the same module rules as the carry table.
- `assemble.py` → `rows.json`, the carry table: for each crate it asserts kept + cut + left = census.
  The cut figures for cf-proto, cf-engine (mixed modules), cf-panes (pty.rs, pane_handlers.rs), cf-daemon,
  `cf` and app/src-tauri are estimates, marked [inf] in the answer.
