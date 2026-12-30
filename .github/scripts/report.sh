#!/usr/bin/env bash
# Puts the folder "report" on a branch of its own, so that results can be read with git alone. Only the newest is kept.
set -euo pipefail
branch="$1"
cd report
git init -q
git checkout -q -b "$branch"
git add -A
git -c user.name="github-actions[bot]" -c user.email="41898282+github-actions[bot]@users.noreply.github.com" commit -q -m "Results for $GITHUB_REF_NAME at $GITHUB_SHA"
git -c http.extraheader="AUTHORIZATION: basic $(printf 'x-access-token:%s' "$GH_TOKEN" | base64 -w0)" push -q -f "https://github.com/$GITHUB_REPOSITORY.git" "$branch"
