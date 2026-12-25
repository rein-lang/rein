#!/usr/bin/env sh
# Release gate: pass only when each required check ran on the tagged commit and every seen check is green.
# Usage: release-gate.sh < runs, one "<name> <status> <conclusion>" line per check run.
# The required names are the job ids in required-checks; release-gate-test.sh checks them against the workflows.
# A required check that has not started yet is missing, so a tag pushed right after a merge fails.
set -eu
dir="$(dirname "$0")"
. "$dir/fail.sh"

[ -s "$dir/required-checks" ] || fail "no required checks in $dir/required-checks. Restore that file."
runs="$(cat)"
[ -n "$runs" ] || fail "no check runs found for this commit. Wait for CI to start, then re-run this job."
for name in $(cat "$dir/required-checks"); do
  printf '%s\n' "$runs" | grep -Fqx "$name completed success" && continue
  seen="$(printf '%s\n' "$runs" | awk -v n="$name" '$1 == n')"
  case "$seen" in
    *" completed "*) next="Re-run or fix that check" ;; # failed or cancelled: waiting will not help
    *) next="Wait for CI on this commit to pass" ;;
  esac
  fail "required check '$name' is ${seen:+not green: }${seen:-not found}. $next, then re-run this job."
done
bad="$(printf '%s\n' "$runs" | grep -v ' completed success$' || true)"
[ -z "$bad" ] || fail "these checks are not green: $bad. Fix or re-run them, then re-run this job."
echo "release gate: green"
