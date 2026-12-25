#!/usr/bin/env sh
# Exercises release-gate.sh with fake check lists, with the names in required-checks (test, check). Run: sh .github/scripts/release-gate-test.sh
set -u
dir="$(dirname "$0")"
gate="$dir/release-gate.sh"
. "$dir/fail.sh"
fail=0

# Each required name must be a job id under jobs: with no name: override, as the check run carries the job id.
# A renamed job then fails here, not at release time.
jobs="$(awk '/^jobs:/ { j = 1; next } /^[^ #]/ { j = 0 }
  j && /^  [A-Za-z0-9_-]+:/ { id = substr($1, 1, length($1) - 1); ids[id] = 1 }
  j && /^    name:/ { delete ids[id] }
  END { for (id in ids) print id }' "$dir"/../workflows/*.yml)"
for name in $(cat "$dir/required-checks"); do
  if printf '%s\n' "$jobs" | grep -Fqx "$name"; then echo "ok   job '$name' exists"
  else fail_line "FAIL: required check '$name' is no job id in .github/workflows. Fix required-checks."; fail=1; fi
done

expect() { # expect <0|1> <label> <runs>
  printf '%s' "$3" | sh "$gate" >/dev/null 2>&1
  got=$?; [ "$got" -ne 0 ] && got=1
  if [ "$got" -eq "$1" ]; then echo "ok   $2"; else fail_line "FAIL: $2 (exit $got). Fix release-gate.sh."; fail=1; fi
}

expect 0 "all required green" "test completed success
check completed success
"
expect 1 "test missing (tag right after merge)" "check completed success
"
expect 1 "check missing" "test completed success
"
expect 1 "check failed" "test completed success
check completed failure
"
expect 1 "test still running" "test in_progress null
check completed success
"
expect 1 "test failed" "test completed failure
check completed success
"
expect 1 "extra check failed" "test completed success
check completed success
other completed failure
"
expect 1 "no runs" ""
expect 1 "name is only a prefix" "tests completed success
check completed success
"
exit "$fail"
