# The Mac's window on a host on Windows, through ssh (a spike, 2026-12-02)

The owner: "we should test if from this mac we can connect to a consensflow4 server on win... right? like this UI could connect to any machine?"

**Verdict: yes, it works.**
- This Mac's ConsensFlow 4 window showed and drove a ConsensFlow 4 host running on zeewin2 (Windows 11), with a real Pi Lead working there.
- **The way in is ssh only**, as ConsensFlow 3's remote-machines design says (`.specs/inputs/remote-machines/SPEC.md`). Nothing listens on the network: the host's own pipe on Windows refuses other computers, and the Mac side is a Unix socket in a folder only its user can open.
- **It is a spike, not a feature.** Two commands of `cf4`, started by hand; what a product needs is below.

## How it is put together

```
Mac window ──Unix socket──▶ cf4 remote ──one ssh per connection──▶ cf4 relay (on Windows) ──named pipe──▶ cf-host (on Windows)
```

- **`cf4 relay`**, run on the host's computer by ssh, joins its own input and output to that computer's host, byte for byte, both ways, until either ends (`crates/cf-host/src/relay.rs`).
- **`cf4 --socket <path> remote <ssh host> -- <the relay there>`**, on the Mac, listens on a local socket. It pipes each connection through its own `ssh -o BatchMode=yes -T <host> <the relay there>` (`crates/cf4/src/remote.rs`; the start goes through cf-process's new `Program::spawn_piped`).
- **The window** is started with `CF4_SOCKET` at that socket, and with no host program beside it or named, so it never starts a host of its own.
- **The host on zeewin2.** It was cross-built from this branch (`cf-host.exe`, `cf4.exe`, with the pinned ConPTY files beside them), on a scratch home, and started through WMI so that it outlives the ssh command that starts it. It ran in session 0, which needs no desktop: only the window does.

## What ran (`run/steps.log`, 37 s from the window opening to the end)

| Time | In the Mac window | On Windows |
|---|---|---|
| 01:32:58 | The window opens, on zeewin2's host | |
| 01:32:59 | New project: the folder typed as `C:\Users\<you>\AppData\Local\Temp\cf4-remote\project`; no Chief; a Lead on Pi (`openai/gpt-5.6-luna`, `--thinking low`) with own hands on; Start project | lead1 starts on Pi |
| 01:33:01 | The brief typed into lead1's terminal | |
| 01:33:06 | lead1's question in For you: "Which single word should hello.txt contain?" | |
| 01:33:09 | Answered `hi` in the window's inbox | |
| 01:33:11 | **The window quit**, while lead1 works | lead1 goes on |
| 01:33:21 | (no window open) | T-1 finished by lead1; `hello.txt` holds `104 105 10` (`hi`) |
| 01:33:27 | **The window opened again**: the card "Finished by Lead", and its result waiting in For you | |

**lead1's terminal, in the reopened Mac window** (`pictures/mac-window-on-a-windows-host.png`, cropped to leave out the path with the user name). The whole Pi session on Windows shows there:
- `cf-board/inbox_read` with the answer "hi";
- `feature_open`;
- `write hello.txt`;
- `read hello.txt`;
- `task_finish`;
- "Created hello.txt containing hi, verified it, and finished the feature."

Until the window was brought in front, its terminal pane showed nothing: the window draws on a canvas, and draws nothing while it is hidden on another desktop space. The same screen came back through the relay as text (`cf4 screen lead1`) before that.

**Losing ssh.**
- **What was done.** With the window open, the ssh carrying its connection was killed.
- **What happened.** The window asked again by itself: a new ssh started under `cf4 remote` at once.
- **What showed.** The board was as it was. The inbox read after it reached Windows: it came back with the result, and For you went to "Nothing waiting".

**Latency** (`zeewin2` on the same network):
- a request on the window's open connection: about **31 ms**;
- a `cf4` command from the Mac's terminal: about **0.6 s**, nearly all of it ssh starting, since each connection is its own ssh.

**Tests:**
- `relay::tests`: bytes both ways whole, and one side ending ends the relay.
- `remote::tests`: a connection piped through a program both ways, ending with it.
- Contract `cf4_relay_carries_a_hello_to_the_host_and_its_answer_back_as_they_come`.

## One bug found on the way (fixed, test first)

- **What failed.** `cf4 relay` answered nothing, on Windows and on the Mac alike.
- **Why.** `cf4`'s `main` held standard input and output locked for the whole run, so the relay's own reads and writes waited for ever on those locks.
- **The fix.** `main` no longer holds them for `relay` (`cf4::is_relay`).
- **The test.** The contract test runs the built `cf4 relay` against a host: before the fix it got no answer in 10 s, after it in 0.13 s.

## What does not fit yet

- **Choose… picks a Mac folder.** The system's folder chooser is the Mac's; on a host elsewhere the folder must be typed, as its own computer writes it (`C:\…`). It is not checked on the Mac.
- **Paths are the far computer's.** The project's folder, the title bar and every terminal are Windows' own; a path typed the Mac's way is that machine's problem to refuse.
- **One ssh per connection.** Each `cf4` command pays for starting ssh (0.6 s here). ssh's own connection sharing (ControlMaster) or one long-lived ssh carrying many connections would remove it.
- **Started by hand.** The host on Windows was started through WMI with its home in a `cmd` line, and `cf4 remote` by hand. Nothing installs the host there, starts it at boot or keeps it running, and nothing checks that both ends speak the same protocol before the window opens: the window's own hello does that.
- **The far `cf4`'s path is typed** into `cf4 remote`'s command, quoted for PowerShell (zeewin2's ssh shell).
- **Drops mid-request.** A request on its way when ssh dropped would get no answer and would be asked again by the window. Not tested beyond the drop above.
- **Pi on Windows in session 0** worked (as the end-to-end script's runs do). A harness that needs the desktop (a browser sign-in) would not.

## What it would take as a product feature

The remote-machines design's "Add machine by ssh", for one machine and the app as its screen, is about **5 to 8 days**:
- add a machine by its ssh address, find or install the matching host package there, and keep the host running (a user service, or ConsensFlow 3's design of a boot service with admin once);
- a list of machines in the app, a window that picks which one it is the screen of, and the folder typed or chosen on that machine;
- one ssh kept open and shared, reconnecting with backoff;
- a check of each end's version before connecting;
- harnesses found per machine, with "log in" opening a terminal there.

**Not in that estimate:**
- workers on other machines reporting to one board (the design's option 1);
- two screens on one board.

## Machines left as they were

- **zeewin2.** The scratch folder was removed. No ConsensFlow, Pi or node process started in the spike is left running. Its harness settings files (`~\.pi\agent\settings.json`, `~\.codex\config.toml`, `~\.claude.json`, `~\.claude\settings.json`) kept their times. Nothing persistent was made: no service, task or setting.
- **This Mac.**
  - `~/.claude.json` changed, as Claude Code's own record of the session that ran the spike.
  - `~/.pi/agent/settings.json` changed at 01:29. No Pi ran on the Mac in this spike, so this was another run or the owner's own Pi.
- **Downloads.** One check (`cargo metadata --locked` of the window) fetched 19 crates its lockfile already pins, for other platforms, into the local cache. Nothing was added to any lockfile.
