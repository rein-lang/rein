#!/usr/bin/env sh
# Build rein from this checkout, then run its check on every installed program.
# The pre-push hook runs this, so a checker change that breaks an installed program blocks the push.
set -eu

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
cargo build -q -p rein
# cargo writes to CARGO_TARGET_DIR when set; a relative value is relative to $root.
rein="${CARGO_TARGET_DIR:-target}/debug/rein"

list="$(mktemp)"
trap 'rm -f "$list"' EXIT
"$rein" list -l > "$list"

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
  # The branch limit does not stop a run, so it alone does not block a push. Any other failure does.
  if [ "$(printf '%s\n' "$out" | grep -c ': error: ')" -eq 1 ] &&
    printf '%s\n' "$out" | grep -q ': error: the program has [0-9]* branches of logic;'; then
    over_limit="$over_limit $name"
  else
    printf '%s\n' "$out"
    failed="$failed $name"
  fi
done < "$list"

if [ -n "$over_limit" ]; then
  echo "installed programs over the branch limit; split them:$over_limit" >&2
fi

if [ -n "$failed" ]; then
  echo "installed programs fail the check:$failed" >&2
  echo "a checker change breaks an installed program; fix the program first or make the rule a warning" >&2
  exit 1
fi
