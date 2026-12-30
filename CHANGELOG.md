# Changelog

All notable changes to rein are listed here. Format: [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Fixed

- `rein check` warns about a recursion through `await` that passes its own `boolean` or union parameters on unchanged. Such a call asks nothing new, so the run could not end. (#142)
- A boolean answer sent as `true` or `false` comes back as a JSON boolean in the `answers` of the reply, from `--answer` and from `--stdin`. Before, it came back as the string `"true"` (#362).

## [0.1.43] - 2026-12-30

### Fixed

- `rein check` does not warn that a function is `not reachable` when a call passes it as a callback, such as `then=@./after` (#128).

## [0.1.42] - 2026-12-29

### Added

- `rein check` and the editor give an error for a program with more than 20 branches of logic. Such a program has more than one responsibility: move part of it into its own program and call it. Each `if` counts one, and each `case` body of a `switch` counts one, over all files of the program. A called program does not count. `rein.json` cannot raise the limit. The program still runs.
- `rein check` prints the code of an error or a warning after its message, such as `[branch-limit]`, for each one that has a code.

### Fixed

- `rein graph` and `rein watch` mark a function on a retry cycle with the answers of its latest visit. Before, the graph marked `retry` as current after `rein step` returned `done`, and `rein watch` dropped the answers of a later visit (#429).

## [0.1.41] - 2026-12-29

### Added

- A program can import a schema type or a shared struct of another installed program, such as `import { Findings } from "review-handler/findings.schema";`. When your program has a `package.json`, the other program must be a declared dependency in it. `rein check`, `rein step` and saved runs check the values against that type (#414).

### Changed

- `rein runs` and `rein_list` list only the newest 20 saved runs by default, newest first. `rein runs --limit N`, or `limit` in `rein_list`, shows more. A notice says how many runs are left out: on stderr for the CLI, and as a second text item for MCP (#436).
- A saved run that does not load is an error entry in the list, and the other runs still show. The entry has the program and clock when the saved file itself can be read. `rein runs` exits 1 when it cannot read the folder of saved runs (#436).
- `rein check` also reports the faults in a linked program that a hand-off reaches: syntax errors, unresolved local references, broken struct or schema imports, and wrong import names. `rein step`, `rein start`, `rein run` and `rein answer` refuse a program with such a fault, also when the run does not reach it. Fix the linked program, or install a version that has the fix. A run that is already saved keeps its copy, so start a new run after the fix (#432).

### Fixed

- A failed struct import gives the real cause. For an import, "cannot find struct" now means only that the file is missing (#432).
- A struct file with a wrong declaration is asked for `export default interface`, and a function file for `export default function` (#432).
- `rein runs` shows the real cause when it cannot read a saved run, and `rein stop` shows it when it cannot remove one (#436).
- `rein check` does not warn about a union answer that the callee maps to another word before it gives it back. The warning names the word that the caller gets (#438).
- `rein check` gives one error, not two, for a quoted string passed to a boolean parameter, and the wrong-type error for a boolean literal passed to a union (#165, #174).
- `rein check` gives no extra errors for an argument that binds to no parameter (#167).
- `rein check` shows names as the source writes them, and says what to do about a string in a condition (#418).
- The `rein_answer` tool description says that a timeout error ends the run (#418).
- `rein debug` keeps the zoom, restores the start state on Reset, and drops the answers of keys that no longer apply (#417).
- Rename in the editor skips `true` and `false`, and refuses them as a new name (#166).

### Security

- `serde_json` 1.0.157, for RUSTSEC-2026-0649 and RUSTSEC-2026-0650 (#348).

### Internal

- The release workflow publishes only when `test` and `check` are green on the tagged commit and the tag matches the version, and it skips a version that is already on crates.io (#225, #421). Actions are pinned by SHA (#421, #422). The pre-push hook finds `rein` under `CARGO_TARGET_DIR` (#370).
- Lints, tests, docs and theme tokens: #162, #163, #168, #169, #171, #173, #203, #243, #249, #425, #433, #434.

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
