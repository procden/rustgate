# Tokens and cost of the sessions named as arguments. Only numbers and the name of the model leave the server, nothing that was written.
export LC_ALL=C
for id in "$@"; do
    for f in "${CLAUDE_CONFIG_DIR:-$HOME/.claude}"/projects/*/"$id.jsonl"; do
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
f=$(find "${CODEX_HOME:-$HOME/.codex}/sessions" -name 'rollout-*.jsonl' -mtime -1 -print 2>/dev/null | sort | tail -1)
[ -n "$f" ] && { echo "RG:codex"; tail -c 2000000 "$f" | grep '"token_count"' | tail -1; }
echo "RG:end"
