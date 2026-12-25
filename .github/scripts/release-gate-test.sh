#!/usr/bin/env sh
# Exercises release-gate.sh with fake check lists. Run: sh .github/scripts/release-gate-test.sh
set -u
gate="$(dirname "$0")/release-gate.sh"
fail=0

expect() { # expect <0|1> <label> <runs>
  printf '%s' "$3" | sh "$gate" test check >/dev/null 2>&1
  got=$?; [ "$got" -ne 0 ] && got=1
  if [ "$got" -eq "$1" ]; then echo "ok   $2"; else echo "FAIL [run ${GITHUB_RUN_ID:-local}] $2 (exit $got)"; fail=1; fi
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
