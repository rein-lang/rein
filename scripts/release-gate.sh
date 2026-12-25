#!/usr/bin/env sh
# Release gate: pass only when each named check ran on the tagged commit and every seen check is green.
# Usage: release-gate.sh CHECK... < runs, one "<name> <status> <conclusion>" line per check run.
# A required check that has not started yet is missing, so a tag pushed right after a merge fails.
set -eu

runs="$(cat)"
[ -n "$runs" ] || { echo "no CI runs found"; exit 1; }
for name in "$@"; do
  printf '%s\n' "$runs" | grep -Fqx "$name completed success" \
    || { echo "required check '$name' is missing or not green"; exit 1; }
done
! printf '%s\n' "$runs" | grep -qv ' completed success$' || { echo "CI is not green"; exit 1; }
echo "release gate: green"
