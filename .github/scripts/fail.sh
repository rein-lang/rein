# The one failure line of the workflow shell steps. It names the run, so its log is easy to find.
# Usage: . .github/scripts/fail.sh; fail "<what failed>. <next step>."
# Outside a workflow there is no GITHUB_RUN_ID, so each local run gets its own code.
: "${GITHUB_RUN_ID:=local-$(date -u +%Y%m%dT%H%M%SZ)-$$}"
fail_line() { echo "[run $GITHUB_RUN_ID] $*" >&2; }
fail() { fail_line "$@"; exit 1; }

# Installs the pinned Rust of the job; extra args go to rustup, such as --component clippy.
install_rust() {
  rustup toolchain install "$RUSTUP_TOOLCHAIN" --profile minimal "$@" \
    || fail "could not install Rust $RUSTUP_TOOLCHAIN. Re-run this job."
}
