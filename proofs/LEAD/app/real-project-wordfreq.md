# A small real project on the Mac with Pi, in the built window (2026-12-02)

The owner: "Yes to a small real project on Mac with Pi."

**Verdict: done, and the work is right.**
- A Pi Lead built a small command-line tool with tests, using a worker, a reviewer and a tester of the team.
- It gave each of them its task by role and tier.
- Its one result came to you. The tool and its tests do what the brief asked: I ran them myself.

## What ran

- **The window.** The built window with the test door (`apps/desktop/target/test-door`), on a scratch home, at `bf2fc62`, driven as in [the complete Pi run](complete-pi-run.md).
- **The project.** A plain folder with no git, and nothing in it at first.
- **The team.** All on Pi (`openai/gpt-5.6-luna`), made in the New project form, with no Chief:

| Member | Role and tier, chosen in the form |
|---|---|
| lead1 | Lead |
| w1 | standard worker |
| r1 | complex reviewer |
| t1 | standard tester |

- **Human approval** was off: this run shows the team working alone.
- **The brief**, typed into lead1's terminal: build `wordfreq.py`, Python 3 standard library only.
  - `python3 wordfreq.py FILE [-n N]` prints the N most frequent words (10 when none is given), as "count word", most frequent first, ties in alphabetical order.
  - A word is a run of letters and apostrophes, case-insensitive and printed in lower case.
  - Add `test_wordfreq.py` (unittest), covering ties, case, punctuation, `-n`, a missing file (a message, exit code 1) and an empty file (no output).
  - Give the writing to a standard worker by its tier. Then give a review to a complex reviewer, and a run of the tests and of the tool to a standard tester, both by tier.
  - Have the worker fix what they find, and run the tests yourself before finishing.

## What the board recorded

| Task | Given by | To | Result |
|---|---|---|---|
| T-1 Build wordfreq command-line tool | (lead1's feature) | lead1 | finished by lead1; its one result to you |
| T-2 Implement wordfreq tool and tests | worker, standard | w1 | 7 unittest cases, all passing |
| T-3 Review wordfreq implementation | reviewer, complex | r1 | "Reviewed … without edits. No defect found …"; it named gaps in what the tests cover |
| T-4 Test wordfreq tool independently | tester, standard | t1 | "all 7 passed. Independent normal, ties, punctuation/case/apostrophes, -n=2/0/10/-1, empty, and missing-file checks all matched … no files changed" |

- **Routes.** Every task went by role and tier, chosen by lead1 itself (`runs/wordfreq/routes.txt`, read from the store).
- **Messages.** There were seven, in order: each task, and each result back to lead1, then lead1's one result to you (`runs/wordfreq/messages.txt`).
- **No fix was needed.** Nobody found a defect.

## What I checked myself

- `python3 -m unittest -v test_wordfreq`: 7 tests, OK (`runs/wordfreq/tests-run-by-me.txt`).
- On a sample of my own:
  - Ties come out in alphabetical order (`2 don't`, `2 hat`, then the 1s by word).
  - `The`/`the` count as one word.
  - `CAT's` is the word `cat's`.
  - `-n 2` prints two lines.
  - A missing file prints `wordfreq: cannot read '…'` and exits 1.
  - An empty file prints nothing and exits 0.
- The files are kept beside this proof: `runs/wordfreq/wordfreq.py` and `test_wordfreq.py`.

## Harness settings

- **Pi's settings.** Pi wrote `~/.pi/agent/settings.json` during the run (00:05). Its earlier runs never had.
- **What it changed.** The keys it holds there are its own bookkeeping: `lastChangelogVersion` (1.7.0), the changelog versions of its extensions, and its notices. Its model caches and `auth.json` changed in the same minute. That fits Pi recording changelogs of extensions it had just updated (`install` changed at 00:07).
- **Not ours.** No argument of this run asks Pi to save anything, and the run gave it only `--model`, as every earlier Pi run did.
- **Not proven.** I had no copy of the file from before, so which key changed is not known.
