#!/bin/sh
# usage: muse-send.sh <workspace-folder-name> <message>   -> sends through Muse's own door to the session running in that folder
ID=$(muse sessions --json 2>/dev/null | python3 -I -c '
import json,sys
want=sys.argv[1]
d=json.load(sys.stdin)
for s in d.get("sessions",[]):
    if want in json.dumps(s):
        print(s.get("sessionId","")); break
' "$1")
echo "sessions listed: $(muse sessions --json 2>/dev/null | python3 -I -c 'import json,sys; print(len(json.load(sys.stdin).get("sessions",[])))') ; target=$ID"
[ -n "$ID" ] || { echo "no session found for $1"; exit 3; }
printf '%s' "$2" | muse session-message send --target "$ID" --json
