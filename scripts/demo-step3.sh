#!/bin/sh
# ConsensFlow 4, step 3: a Chief and one worker finish one task, from the command line.
#
# Both seats run Pi on your own login, on a cheap model. Everything happens in a scratch
# folder this script makes and names at the end; your projects are not touched, and none of
# your Pi settings are read or changed (the seats are started with Pi's own --no-session, so
# no session is saved either).
#
#   scripts/demo-step3.sh
#   MODEL=openai/gpt-5.6-luna scripts/demo-step3.sh
set -eu

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
MODEL="${MODEL:-openai/gpt-5.6-luna}"
DEMO="$(mktemp -d /tmp/cf4-demo.XXXXXX)"
export CONSENSFLOW4_HOME="$DEMO/home"
export CF4_SOCKET="$DEMO/host.sock"
CF4="$ROOT/target/debug/cf4"

echo "Building..."
(cd "$ROOT" && cargo build -q)

mkdir -p "$DEMO/project"
cd "$DEMO/project"
git init -q -b main
echo demo > README.md
git add README.md
git -c user.name=Demo -c user.email=demo@example.com commit -q -m start

"$ROOT/target/debug/cf-host" --socket "$CF4_SOCKET" &
HOST=$!
WATCH=""
finish() {
    [ -n "$WATCH" ] && kill "$WATCH" 2>/dev/null
    "$CF4" host stop >/dev/null 2>&1 || kill "$HOST" 2>/dev/null
    wait "$HOST" 2>/dev/null || true
}
trap finish EXIT
while [ ! -S "$CF4_SOCKET" ]; do sleep 0.2; done

"$CF4" project add
"$CF4" seat add chief --role chief --harness pi --model "$MODEL" -- --no-session --thinking low
"$CF4" seat add w1 --harness pi --model "$MODEL" -- --no-session --thinking low
"$CF4" say chief "Please get a file named hello.txt added to this project, containing the single word hi. Write one task for it, give it to w1, and accept it when it is done. Then tell me it is in."

echo
echo "The board, shown again each time it changes (up to 5 minutes):"
"$CF4" board --watch &
WATCH=$!
tries=0
until "$CF4" board | grep -q 'T-1  finished' || [ "$tries" -ge 150 ]; do
    sleep 2
    tries=$((tries + 1))
done
# The Chief's turn ends a moment after it accepts.
tries=0
while "$CF4" board | grep -q '^  chief .* working' && [ "$tries" -lt 30 ]; do
    sleep 2
    tries=$((tries + 1))
done
{ kill "$WATCH" && wait "$WATCH"; } 2>/dev/null || true
WATCH=""

echo
echo "The project's history:"
git log --oneline
echo "hello.txt: $(cat hello.txt 2>/dev/null || echo '(not there)')"
echo
echo "Messages for you on the board:"
"$CF4" inbox
echo
echo "The Chief's terminal at the end (its answer to you is here):"
"$CF4" screen chief | grep -v '^[[:space:]]*$' | tail -25
echo
echo "The scratch folder is $DEMO"
