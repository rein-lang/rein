#!/usr/bin/env sh
# Release gate: pass only when each required check ran on the tagged commit and every seen check is green.
# Usage: release-gate.sh < runs, one "<name> <status> <conclusion>" line per check run.
# The required names are the job ids in required-checks; release-gate-test.sh checks them against the workflows.
# A required check that has not started yet is missing, so a tag pushed right after a merge fails.
set -eu
dir="$(dirname "$0")"
. "$dir/fail.sh"

# The next step for check lines that are not green: a finished check needs a re-run or a fix,
# and a missing or running one needs time.
next_step() {
  case "$1" in
    *" completed "*) echo "Re-run or fix that check" ;;
    *) echo "Wait for CI on this commit to pass" ;;
  esac
}

[ -s "$dir/required-checks" ] || fail "no required checks in $dir/required-checks. Restore that file."
runs="$(cat)"
[ -n "$runs" ] || fail "no check runs found for this commit. Wait for CI to start, then re-run this job."
for name in $(cat "$dir/required-checks"); do
  printf '%s\n' "$runs" | grep -Fqx "$name completed success" && continue
  seen="$(printf '%s\n' "$runs" | awk -v n="$name" '$1 == n')"
  fail "required check '$name' is ${seen:+not green: }${seen:-not found}. $(next_step "$seen"), then re-run this job."
done
bad="$(printf '%s\n' "$runs" | grep -v ' completed success$' || true)"
[ -z "$bad" ] || fail "these checks are not green: $bad. $(next_step "$bad"), then re-run this job."
echo "release gate: green"
