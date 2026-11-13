| row | verdict | code kept | code cut | code left | tests kept | (of which on a fake or contract to rewire) | tests cut | tests left |
|---|---|--:|--:|--:|--:|--:|--:|--:|
| cf-base | carried as is | 4,672 | 0 | 0 | 4,390 |  | 0 | 0 |
| cf-board | carried as is | 597 | 0 | 0 | 643 |  | 0 | 0 |
| cf-bridge | carried as is | 2,774 | 0 | 0 | 5,431 |  | 0 | 0 |
| cf-process | carried as is | 4,586 | 0 | 0 | 6,684 |  | 0 | 0 |
| cf-launcher | carried as is | 1,234 | 0 | 0 | 3,333 |  | 0 | 0 |
| cf-portable | carried as is | 403 | 0 | 0 | 1,085 |  | 0 | 0 |
| cf-ledger | carried as is | 22,625 | 0 | 0 | 43,176 |  | 0 | 0 |
| cf-proto | carried, cut | 2,503 | 715 | 0 | 1,356 |  | 579 | 0 |
| cf-harness | carried, cut (77% cut) | 7,942 | 25,931 | 0 | 14,998 |  | 67,472 | 0 |
| cf-engine | carried, cut | 19,964 | 7,848 | 0 | 60,170 | 54,220 | 31,769 | 0 |
| cf-panes | carried, cut | 7,110 | 5,720 | 0 | 9,603 |  | 12,996 | 0 |
| cf-daemon | carried, cut | 11,348 | 467 | 0 | 33,392 | 6,385 | 3,845 | 0 |
| cf | carried, cut | 3,147 | 104 | 0 | 10,456 | 363 | 118 | 0 |
| cf-codex-session | left (start of CF4-01) | 0 | 0 | 3,971 | 0 |  | 0 | 8,155 |
| cf-e2e | left | 0 | 0 | 44,350 | 0 |  | 0 | 129,835 |
| cf-evals | left | 0 | 0 | 21,711 | 0 |  | 0 | 25,504 |
| cf-publish | carried as is | 2,860 | 0 | 0 | 10,035 |  | 0 | 0 |
| cf-release | carried as is | 3,311 | 0 | 0 | 7,011 |  | 0 | 0 |
| xtask | carried, cut | 22,776 | 1,333 | 0 | 43,222 |  | 2,988 | 0 |
| app/src-tauri | carried, cut | 5,421 | 250 | 0 | 8,402 |  | 400 | 0 |
| app/ui (page: JS 10,918, CSS 1,403, HTML 446) | left (rewritten as a Rust page, CF4-08) | 0 | 0 | 12,767 | 0 |  | 0 | 0 |
| app/tests (Playwright, JS) | left | 0 | 0 | 0 | 0 |  | 0 | 26,040 |
| app/scripts | left [not read] | 0 | 0 | 693 | 0 |  | 0 | 0 |
| app/feeds.json, tauri*.conf.json, brand/ | carried as is | 0 | 0 | 0 | 0 |  | 0 | 0 |
| tests/plants (TOML, 9,457 plants in 265 files) | carried where it edits kept code (61%); left where it edits left code (39%) | 0 | 0 | 0 | 74,590 |  | 0 | 46,949 |
| tests/*.mjs (install, signature, to-site, specs folder, selftests, helpers) | carried as is | 0 | 0 | 0 | 4,875 |  | 0 | 0 |
| tests/*.mjs (pi-extension, pi-message, board-ui, file-drop, windows-smoke-page) | left | 0 | 0 | 0 | 0 |  | 0 | 2,203 |
| tests/fixtures (ledgers 4,650, install 1,959, other 56) | carried (ledger rows feed the ledger-opening probe) | 0 | 0 | 0 | 6,665 |  | 0 | 0 |
| tests/engine (fixtures) | left with the engine traces [not read] | 0 | 0 | 0 | 0 |  | 0 | 3,615 |
| install/ (install.sh, install.ps1, kit, check-signature, real-install, to-site) | carried as is | 2,551 | 0 | 0 | 0 |  | 0 | 0 |
| skill/ (core 592, specmint 11,354) | carried; core reworded (window words) | 11,946 | 0 | 0 | 0 |  | 0 | 0 |
| hosts/pi-extension | left (Pi delivery by extension folders) | 0 | 0 | 631 | 0 |  | 0 | 0 |
| evals/ (reports, fixtures, logs: data) | left [not read] | 0 | 0 | 716,453 | 0 |  | 0 | 0 |
| .github/workflows (ci, release, installers, windows-build) | carried; ci.yml shards name rig suites [not read in full] | 1,334 | 0 | 0 | 0 |  | 0 | 0 |
| tools/probes (Python, harness probes), tools/*.py goldens movers, under-load | left [not read] | 0 | 0 | 3,278 | 0 |  | 0 | 0 |
| **Rust crates and tools, total** | | **123,273** | **42,368** | **70,032** | **263,387** | **60,968** | **120,167** | **163,494** |
| **all rows, evals data left out** | | **139,104** | **42,368** | **87,401** | **349,517** | **60,968** | **120,167** | **242,301** |
