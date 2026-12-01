# Close, Reopen and Resume in the built app (2026-12-01)

The window's pages had been tried against the real host in a browser. This is the app itself: `apps/desktop/target/debug/cf-desktop`, built with `pages-inside` from `3a5b0d6`, run against a host of its own on a scratch home (`/tmp/cf4-app.UdD1mF`, a short path because a socket's path has a length limit).

- **The project:** a plain folder with no git.
- **The team:** a Chief and a worker, both on real Pi (`openai/gpt-5.6-luna`, `--thinking low`). The worker was given one small task (write `hi.txt` holding hi). The Pi Chief read `hi.txt` itself and accepted the task before the app was opened.
- **How the app was driven:** its buttons were pressed by name through the system's accessibility interface, inside the "ConsensFlow 4" window only.
- **How each step was checked:** a capture of that window alone (by its window number), and `cf4 board` against the same host.

| Step | In the app | Seen |
|---|---|---|
| Open | the app is started | The board and the Chief's live terminal (its turn: read `hi.txt`, accepted T-1) |
| Close | the top bar's Close | The project is paused, the Chief's terminal is closed, and the app offers Resume. `cf4 board`: "Paused", both team members not running |
| Quit | Cmd-Q | The app is gone; the host still answers |
| Reopen | the app started again | It joins the running host and shows the project still paused |
| Resume | the paused bar's Resume | The Chief is started again, idle, **in its own conversation**: its terminal shows its earlier turn. The worker, which holds no task, stays not running |
| The host killed | `kill -9` of the host under the open app | The app starts a new host by itself (`CF4_HOST_BIN`). The project opens paused, as every project does after a host starts |
| Resume after the crash | Resume | The Chief is back in its own conversation again |
| End | Cmd-Q, then `cf4 host stop` | Nothing of the check runs. The only settings file that changed was `~/.claude.json`, which the session that ran the check writes |

**Seen on the way:**

- A window that is behind another does not draw its terminal: the panel was blank until the window was brought to the front, and then showed the whole conversation. That is the system's engine not drawing a hidden window, not the board.
- The paused Chief's empty terminal says "resume it with: cf4 project resume", a command, inside the window. The window's own Resume is in the bar above it.

**Not tried here:** the app's own update, and a terminal's full history after the window reopens with a team member mid-turn (both were idle).
