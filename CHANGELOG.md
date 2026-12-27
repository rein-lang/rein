# Changelog

All notable changes to rein are listed here. Format: [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Fixed

- `--timeout` and `REIN_TIMEOUT` replace the `@timeout` of `main`. Before, the `@timeout` of `main` still ended the run, also with `--timeout 0` (#390).

## [0.1.40] - 2026-12-23

### Changed

- A `main` with no `@timeout` is a `rein check` error, not a warning (#395). `rein step`, `rein start`, `rein run` and `rein answer` refuse such a program. Add `@timeout(0)` for no limit, or run `rein migrate timeouts`.
- `rein migrate timeouts` changes the entry file of the project, the file that the check reads (#395).
- A run saved before budgets still answers, with no limit (#395).

### Fixed

- `rein check` reports a folder it cannot read with its path and the cause, and no longer drops the error (#397).

## [0.1.39] - 2026-12-22

### Added

- Typed callbacks: a `then: @` parameter takes a function from the caller, passed as `then=@./after` or `then=@program` (#34).
- `rein step --clock JSON` carries the run clock across stateless calls. Text output prints a `clock:` line (#392).

### Fixed

- A stateless `rein step` answer after the run budget ends the run with reason `timeout`, exit 124, and a `{"event":"timeout"}` run-log line (#392, fixes #383).

## [0.1.38] - 2026-12-15

### Added

- Program timeouts (#371): `@timeout("10m")` on a function, `0` for no limit (#374, #375, #376).
- A request budget: `request(..., { timeout: "3m" })` (#375).
- `--timeout <DURATION>` on `rein start`, `rein step` and `rein run`, and the `REIN_TIMEOUT` env var. The flag wins over the env, and the env wins over `@timeout` on `main` (#378).
- Wall-clock enforcement on saved runs and live runs: a run, a function call and a request each have a deadline (#377).
- A timeout error step: `kind` `error` with `reason` `timeout`, exit code 124 (#379, #380).
- `rein migrate timeouts` inserts `@timeout(0)` above `main` (#376).
- `rein check` warns when `main` has no `@timeout` (#375).

### Fixed

- pnpm 11 links programs as real folders: `pnpm-workspace.yaml` with `nodeLinker: hoisted` is written next to `.npmrc` (#373, closes #372).

Earlier releases: see the GitHub releases page.
