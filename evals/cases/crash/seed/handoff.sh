set -eu
transcript=$(ls "$HEADWORK_HOME"/claude/projects/*/"$HEADWORK_SESSION".jsonl)
handoff=$(sed -n 's/.*after a crash .* your recap at \(.*\): they hold everything.*/\1/p' "$transcript" | head -n 1)
grep -q "part one committed, part two is next" "$handoff"
