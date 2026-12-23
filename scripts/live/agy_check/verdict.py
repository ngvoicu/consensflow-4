"""What of what the board tells a member's agy reached the stand-in model."""

import json

# The heading of the team news of a standing seat's first turn (`cf4 session-role --turn`).
TEAM_NEWS = "Your team as it stands:"
# What the notice of waiting messages says, of one or of several (`--mid-turn`).
NOTICE = "for you. End your turn at the next safe step to read"


def reached(asked, role_marks, posted_at):
    """The three checks, by name, of the requests `asked` of the stand-in. Each of `role_marks`
    is in one member's role instructions alone. `posted_at` is how many requests had been made
    when a message was posted to the worker, none while none was: the notice of it is to be in a
    later request and in none before."""
    # A request with no tools is agy's own, not a turn of the member's.
    turns = [(at, json.dumps(request)) for at, request in enumerate(asked) if request.get("tools")]
    noticed = [at for at, text in turns if NOTICE in text]
    return {
        "role instructions": all(any(mark in text for _, text in turns) for mark in role_marks),
        "--turn team news": any(TEAM_NEWS in text for _, text in turns),
        "--mid-turn waiting-message notice": posted_at is not None and bool(noticed) and min(noticed) >= posted_at,
    }
