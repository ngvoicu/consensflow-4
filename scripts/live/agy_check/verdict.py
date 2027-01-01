"""What of what the board tells a member's agy reached the stand-in model."""

import json

# The heading of the team news of a standing seat's first turn (`cf4 session-role --turn`).
TEAM_NEWS = "Your team as it stands:"
# What the notice of waiting messages says, of one or of several (`--mid-turn`).
NOTICE = "for you. End your turn at the next safe step"


def reached(asked, posted):
    """The three checks, by name, of the requests `asked` of the stand-in. Each mark of `posted` is in
    one member's role instructions alone, and names how many requests had been made when a message
    was posted to that member, none while none was: the notice of it is to be in a later request of
    the member's and in none before."""
    # A request with no tools is agy's own, not a turn of the member's.
    turns = [(at, json.dumps(request)) for at, request in enumerate(asked) if request.get("tools")]

    def noticed(mark, posted_at):
        told = [at for at, text in turns if mark in text and NOTICE in text]
        return posted_at is not None and bool(told) and min(told) >= posted_at

    return {
        "role instructions": all(any(mark in text for _, text in turns) for mark in posted),
        "--turn team news": any(TEAM_NEWS in text for _, text in turns),
        "--mid-turn waiting-message notice": all(noticed(mark, at) for mark, at in posted.items()),
    }
