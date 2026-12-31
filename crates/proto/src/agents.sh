# Lists the AI agents that run on this server. Changes nothing, and sends no command lines, as those can hold secrets.
export LC_ALL=C
PATH="$PATH:$HOME/.local/bin:$HOME/bin:$HOME/.bun/bin:$HOME/.npm-global/bin:/usr/local/bin:/opt/homebrew/bin"
for d in "$HOME"/.nvm/versions/node/*/bin; do [ -d "$d" ] && PATH="$PATH:$d"; done
limit() { if command -v timeout >/dev/null 2>&1; then timeout "$@"; else shift; "$@"; fi; }
T=$(mktemp) || exit 1
trap 'rm -f "$T"' EXIT
# The parent is the program that serves this connection. Agents below it run in one of its terminals.
echo "RG:now"; echo "$(date +%s) $PPID"
echo "RG:processes"
# Number, parent, age, and the names of the first two words.
ps -U "$(id -u)" -o pid= -o ppid= -o etime= -o args= 2>/dev/null | awk '{ a=$4; b=$5; sub(/.*\//,"",a); sub(/.*\//,"",b); if (a !~ /^(node|bun|python[0-9.]*|deno)$/) b="-"; print $1, $2, $3, a, b }' > "$T"
cat "$T"
echo "RG:places"
awk '$4 ~ /^(claude|codex|gemini|opencode|aider|goose|cursor-agent|copilot|amp|qwen)$/ || $5 ~ /^(codex|gemini|opencode|aider|copilot|amp|qwen)(\.m?js)?$/ { print $1 }' "$T" | head -40 | while read -r p; do
    w=$(tr '\0' '\n' < "/proc/$p/environ" 2>/dev/null | sed -n 's/^WINDOW=\([0-9]*\)$/\1/p' | head -1)
    echo "$p ${w:--} $(readlink "/proc/$p/cwd" 2>/dev/null)"
done
echo "RG:installed"; for c in claude codex gemini opencode aider cursor-agent copilot qwen tmux screen; do command -v "$c" >/dev/null 2>&1 && echo "$c"; done
# Codex keeps the notes of its session open, and writes there when a turn begins and ends.
echo "RG:codex"
awk '$4 == "codex" || $5 ~ /^codex(\.m?js)?$/ { print $1 }' "$T" | head -20 | while read -r p; do
    f=$(ls -l "/proc/$p/fd" 2>/dev/null | sed -n 's/.* -> \(\/.*\/rollout-[^/]*\.jsonl\)$/\1/p' | head -1)
    [ -f "$f" ] || continue
    e=$(tail -c 1000000 "$f" | grep -oE '"type":"(task_started|turn_started|task_complete|turn_complete|turn_aborted)"' | tail -1)
    echo "$p ${e:--} $(basename "$f" .jsonl)"
done
echo "RG:tmux"; tmux list-panes -a -F '#{pane_pid} #{pane_id} #{session_name}' 2>/dev/null
echo "RG:screen"; screen -ls 2>/dev/null
echo "RG:claude"; command -v claude >/dev/null 2>&1 && limit 15 claude agents --json 2>/dev/null
echo; echo "RG:end"
