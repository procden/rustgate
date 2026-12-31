# Tokens, cost and limits. The arguments are sessions of Claude Code. Only numbers and names of models and plans leave the server, nothing that was written.
export LC_ALL=C
c="${CLAUDE_CONFIG_DIR:-$HOME/.claude}"
for id in "$@"; do
    for f in "$c"/projects/*/"$id.jsonl"; do
        [ -f "$f" ] || continue
        echo "RG:claude $id"
        tail -c 4000000 "$f" | awk '
            /"type":"cost-state"/ { if (match($0, /"totalCostUSD":[0-9.eE+-]+/)) cost = substr($0, RSTART, RLENGTH) }
            /"type":"assistant"/ && !/"isSidechain":true/ {
                if (match($0, /"model":"claude[A-Za-z0-9._-]*"/)) { model = substr($0, RSTART, RLENGTH); if (match($0, /"usage":\{/)) use = substr($0, RSTART, 300) }
            }
            END { print cost; print model; gsub(/[^A-Za-z0-9_":,{]/, "", use); print use }'
        break
    done
done
# See meter.sh.
d="${XDG_DATA_HOME:-$HOME/.local/share}/rustgate/claude"
if [ -f "$d/status.sh" ] && grep -q 'rustgate/claude/status\.sh' "$c/settings.json" 2>/dev/null; then
    echo "RG:meter"
    for f in "$d"/limits/*; do [ -f "$f" ] && head -c 4000 "$f"; done
fi
# The newest first, and as far back as the longest limit goes.
find "${CODEX_HOME:-$HOME/.codex}/sessions" -name 'rollout-*.jsonl' -mtime -8 -exec ls -t {} + 2>/dev/null | head -8 | while read -r f; do
    echo "RG:codex $(basename "$f" .jsonl)"
    tail -c 2000000 "$f" | awk '/"token_count"/ { any = $0; if (/"rate_limits":\{/) full = $0 } END { print full == "" ? any : full }'
done
echo "RG:end"
