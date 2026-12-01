# A real store of the previous layout, opened by today's build (2026-12-01)

The owner: "preserve the previous board layout before asking me to put a real project on it."

**Passed.**
- **The store.** It is the board from [run 1 of the complete Pi run](complete-pi-run.md): real Pi agents, nine messages, a feature checked by you. It was made by `1b5a2c4` plus the test door, so it is of layout 23.
- **How it was opened.** A copy of that run's home was opened by `cf-host` built at `e935408` plus the two fixes below, which is layout 24. Only `cf4` read it.

| Looked at | Found |
|---|---|
| The store's layout before | 23 (`PRAGMA user_version`) |
| A copy of it as it was | `board.sqlite3.layout-23`, beside it |
| Every message (`cf4 messages --all`) | the same, byte for byte, as `runs/complete-pi/messages.txt`, saved before the upgrade |
| The board | T-1 still "checked by you", T-2 and T-3 finished. w1 reads as a "standard worker" (a worker of a layout with no tiers is a standard one). lead1 has no tier |
| What started | nothing: the project came back paused, and waits for Resume |

**Held by tests:**
- `every_kept_layout_brought_up_is_the_layout_a_new_store_has` brings layouts 21, 22 and 23 up, and compares each with a new store column by column.
- `a_store_of_a_kept_layout_is_brought_up_whole_and_a_copy_of_it_is_kept_beside_it` covers the copy and the tier.

You have no ConsensFlow 4 store yet (`~/.consensflow4` is not there), so a real project you start now begins on layout 24.
