#!/bin/sh
# Written by RustGate, which shows how much of your Claude plan is used. RustGate can remove it again.
# Claude Code hands its status line what it knows about the session. Only the limits of the plan are kept, on this server.
d=$(dirname "$0")
in=$(cat)
one=$(printf '%s' "$in" | tr '\n' ' ')
limits=$(printf '%s' "$one" | sed -n 's/.*"rate_limits"[[:space:]]*:[[:space:]]*\({\([^{}]*{[^{}]*}\)*[^{}]*}\).*/\1/p')
session=$(printf '%s' "$one" | sed -n 's/.*"session_id"[[:space:]]*:[[:space:]]*"\([A-Za-z0-9-]*\)".*/\1/p')
if [ -n "$limits" ] && [ -n "$session" ]; then
    (
        umask 077
        mkdir -p "$d/limits"
        printf '%s %s\n' "$(date +%s)" "$limits" > "$d/limits/.$session.$$" && mv -f "$d/limits/.$session.$$" "$d/limits/$session"
        find "$d/limits" -type f -mtime +7 -exec rm -f {} +
    ) 2>/dev/null
fi
# The status line that was there before.
[ -s "$d/before" ] && { printf '%s' "$in" | sh -c "$(cat "$d/before")"; exit; }
exit 0
