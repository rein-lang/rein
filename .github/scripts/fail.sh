# The one failure line of the workflow shell steps. It names the run, so its log is easy to find.
# Usage: . .github/scripts/fail.sh; fail "<what failed>. <next step>."
fail() { echo "[run ${GITHUB_RUN_ID:-local}] $*" >&2; exit 1; }
