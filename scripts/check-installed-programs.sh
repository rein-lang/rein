#!/usr/bin/env sh
# Build rein from this checkout, then run its check on every installed program.
# The pre-push hook runs this, so a checker change that breaks an installed program blocks the push.
set -eu

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
# The pre-push hook has no GITHUB_RUN_ID, so each local run gets its own code.
GITHUB_RUN_ID="${GITHUB_RUN_ID:-local-$(date -u +%Y%m%dT%H%M%SZ)-$$}"
. .github/scripts/fail.sh
cargo build -q -p rein || fail "could not build rein. Fix the build error above, then push again."
# cargo writes to CARGO_TARGET_DIR when set; a relative value is relative to $root.
rein="${CARGO_TARGET_DIR:-target}/debug/rein"

list="$(mktemp)" || fail "could not create a temporary file. Check TMPDIR and the free disk space."
trap 'rm -f "$list"' EXIT
"$rein" list -l > "$list" || fail "could not list the installed programs. Fix the error above, then push again."

if [ ! -s "$list" ]; then
  echo "no installed programs; nothing to check"
  exit 0
fi

failed=""
over_limit=""
# Columns: scope version name path description. The path has no spaces in the default layout.
while read -r _scope _version name dir _rest; do
  code=0
  out="$("$rein" check "$dir" 2>&1)" || code=$?
  echo "$name: $(printf '%s\n' "$out" | tail -n 1)"
  if [ "$code" -eq 0 ]; then
    continue
  fi
  printf '%s\n' "$out"
  # The branch limit does not stop a run, so it alone does not block a push. Any other failure does.
  if [ "$(printf '%s\n' "$out" | grep -c ': error: ')" -eq 1 ] &&
    printf '%s\n' "$out" | grep -q ': error: .* \[branch-limit\]$'; then
    over_limit="$over_limit $name"
  else
    failed="$failed $name"
  fi
done < "$list"

if [ -n "$over_limit" ]; then
  fail_line "installed programs over the branch limit; split them:$over_limit"
fi

if [ -n "$failed" ]; then
  fail "installed programs fail the check:$failed. Fix the program first, or make the rule a warning."
fi
