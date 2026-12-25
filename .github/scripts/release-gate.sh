#!/usr/bin/env sh
# Release gate: pass only when each named check ran on the tagged commit and every seen check is green.
# Usage: release-gate.sh CHECK... < runs, one "<name> <status> <conclusion>" line per check run.
# A required check that has not started yet is missing, so a tag pushed right after a merge fails.
set -eu

# Every failure names the run, so its log is easy to find.
fail() { echo "release gate [run ${GITHUB_RUN_ID:-local}]: $*" >&2; exit 1; }

runs="$(cat)"
[ -n "$runs" ] || fail "no check runs found for this commit. Wait for CI to start, then re-run this job."
for name in "$@"; do
  printf '%s\n' "$runs" | grep -Fqx "$name completed success" && continue
  seen="$(printf '%s\n' "$runs" | awk -v n="$name" '$1 == n')"
  fail "required check '$name' is ${seen:+not green: }${seen:-not found}. Wait for CI on this commit to pass, then re-run this job."
done
bad="$(printf '%s\n' "$runs" | grep -v ' completed success$' || true)"
[ -z "$bad" ] || fail "these checks are not green: $bad. Fix or re-run them, then re-run this job."
echo "release gate: green"
