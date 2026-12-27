---
status: complete
phase: 9
updated: 2026-12-27
---

# Implementation Plan — libharness build_info tool

## Goal

Move the `build_info` tool from `harness_cli` into the shared `libharness` framework so every harness host exposes the same built-in tool, with downstream-stamped provenance and flexible extra key-value fields.

The finished work has these results:

- `libharness_session_run` automatically registers a reserved `build_info` tool in every session. A downstream `tools_json` entry named `build_info` is a startup error.
- `libharness_session_options` gains two optional fields appended at the end: `build_info_json` (JSON object; `version` and `commit` required non-empty strings when provided; `configPath` and `libharness` reserved; other keys emitted verbatim with any JSON value) and `config_path` (optional; emitted as `configPath` when non-empty). The agent API is unchanged.
- Tool output is `{"version","commit","configPath"?,"libharness":{"version","commit"},...extras}`. The nested `libharness` object comes from libharness's own compile-time stamp. Description: `Return build and configuration information for this harness.` Empty object parameters, read-only (`parallel_safe = true`), non-object arguments return a tool error.
- A new C function `libharness_config_resolve_path(app_dir, config_path, out_path, out_error_json)` reuses libharness's XDG/HOME resolution (no existence check, no canonicalization).
- `harness_cli` drops its own `BuildInfoTool` and supplies its stamped `VERSION`/`COMMIT` and config path through the shared session request; its `build_info` output keeps the same JSON shape.
- A new approved `libharness` release `v0.3.32` is published, and `hue-lights` pins it and wires `hue-harness` to pass `{"version": VERSION, "commit": COMMIT}` plus the resolved config path. No extra keys are added in hue-harness.
- `hue-lights` cuts release `v0.1.2` (local publish archive to `~/Downloads`; GitHub upload remains separate).

## Phase protocol

Every phase completes in one context window, runs in sequence, and ends only after all four responsibilities are complete:

1. **Implement** the phase tasks and focused tests.
2. **Verify** using the phase's exact Bazel commands and any stated manual or query checks. Fix failures before proceeding, or record an environment-blocked result with evidence.
3. **Review** the phase diff against the loaded philosophy skills and repository rules, including contract compatibility, error and secret handling, bounded waits and buffers, comment-free sources, ownership and modes (`999:992`, directories `0770`, files `0660`), and no host tools in Bazel actions.
4. **Classify and log defects** in the phase's defect log. Use IDs `S<phase>-NN` for harness phases and `U<phase>-NN` for hue-lights phases. Record an entry for every defect and write `No defects found.` when none are found. Each entry states severity (`Critical`, `High`, `Medium`, `Low`, or `Info`), category, status (`open`, `fixed`, `deferred`, or `blocked`), evidence, description, and resolution or next step. Open `Critical` or `High` defects block the next phase. Fixed defects with testable behavior get a regression test.

Defect logs, appended to and never rewritten:

- Harness phases: `/root/dev/harness/docs/defects/2026-12-26-libharness.md`
- Hue-lights phases: `/root/dev/hue-lights/docs/defects/2026-12-26-hue-lights.md`
- Run-local mirror: `/root/dev/hue-lights/.ralph/20261227T193017Z-libharness-build-info/defects.md`

Git and release rules:

- Commit locally in each changed repository at the end of each phase after review and defect logging.
- Only Phase S5 (`libharness` v0.3.32) and Phase U4 (hue-lights v0.1.2) may tag, push, or publish. The user explicitly approved both releases on 2026-12-27 as part of this plan. Uploading the libharness archive to GitHub is approved for Phase S5 only; uploading the hue-lights archive to GitHub remains a separate unapproved step.
- Never force-push and never rewrite existing history. Never fake a tag or bypass release preflight.
- Do not add a `WORKSPACE` file. Run no host `tar`, `unzip`, `patch`, `curl`, compiler, or package manager from Bazel actions.
- Keep all Starlark, Rust, Go, C, and header source files comment-free.
- Use `--jobs=1` for heavy Rust compilation or linking.
- Keep the run-local and repository plan copies synchronized where this plan edits them.

## Context and Decisions

Settled by design grilling on 2026-12-27 (Q1–Q13), then confirmed by the user.

| Decision | Rationale | Source |
|----------|-----------|--------|
| libharness auto-registers `build_info` in every session; downstream `tools_json` defining `build_info` is a startup error | Same tool in every harness; a reserved name prevents divergence | Design grilling Q1 |
| Downstream data travels in one optional `build_info_json` string on `libharness_session_options` | One additive field, same pattern as `redaction_secrets_json` | Design grilling Q2 |
| `version` and `commit` are required non-empty strings when `build_info_json` is provided; extras may be any JSON value; `configPath` and `libharness` are reserved keys | Stable mandatory core plus flexible extra pairs | Design grilling Q3, Q6 |
| `build_info_json` is optional; without it the tool returns `libharness` only (plus `configPath` if given); invalid provided JSON fails session startup with INVALID_ARGUMENT | Keeps ABI compatible for embedders; validation is fail-closed when used | Design grilling Q9 |
| `config_path` is a new optional session option; output emits `configPath` only; never config contents | Config holds `apiToken`; path identifies the file without leaking secrets | Design grilling Q4 |
| New C helper `libharness_config_resolve_path` reuses XDG/HOME resolution without existence check or canonicalization | One resolution implementation; hue-harness can report the real default path | Design grilling Q5 |
| Output includes nested `libharness: {version, commit}` from libharness's own build stamp | Shows framework provenance next to harness provenance | Design grilling Q6 |
| Session runner only; agent API unchanged | All harness hosts use `libharness_session_run`; no current agent-API consumer | Design grilling Q7 |
| `harness_cli` shares the tool with generic description; output JSON shape is the compatibility contract | Removes the duplicate host tool | Design grilling Q8 |
| Tool description: `Return build and configuration information for this harness.`; read-only, empty object parameters, `parallel_safe = true` | Generic wording; tool has no side effects | Design grilling Q8 |
| `hue-harness` passes only `{"version", "commit"}` plus resolved `config_path` now | No extra keys needed yet; mechanism remains available | Design grilling Q10 |
| Release `libharness` `v0.3.32` (patch) and `hue-lights` `v0.1.2` | Additive ABI change in the v0.3.x line; downstream release after pin | Design grilling Q11, Q12 |
| Struct layout change requires downstream rebuild against the new header | libharness is statically linked and pinned per release | Design grilling Q13 |

## Harness phases

### Phase S1: Framework `BuildInfoTool` and session build-info plumbing

- [x] S1.1 Add a shared framework build-info module and `BuildInfoTool` implementing `Tool`: name `build_info`, description `Return build and configuration information for this harness.`, empty object parameters, `parallel_safe() = true`, non-object arguments return a tool error, and execute returns the output object keyed `version`, `commit`, optional `configPath`, nested `libharness: {version, commit}` from libharness's generated build constants, then extra pairs verbatim.
- [x] S1.2 Add a validated build-info input type (version, commit, optional config path, extras map) parsed from JSON: when provided, require a JSON object with non-empty string `version` and `commit`, reject reserved keys `configPath`, `libharness`, `version`, `commit` in extras, and accept any JSON value for other keys. Errors are stable, non-secret, and do not echo rejected values.
- [x] S1.3 Extend `SessionRequest` with an optional build-info value and a builder method; when set, session setup registers the built-in tool and fails cleanly if the request registry already has a tool named `build_info`. Keep existing `SessionRequest::new` callers compiling.
- [x] S1.4 Add framework unit tests: tool name/description/parameters/parallel-safety; full output with config path and extras of several JSON types; output without config path; output with no build-info input (libharness only); invalid JSON, non-object JSON, missing/empty `version` or `commit`, reserved extra keys; duplicate `build_info` tool registration error; non-object arguments.
- [x] S1.5 Document the shared tool and its inputs in `core/framework/README.md` (and `core/framework/libharness/README.md` where relevant).
- [x] S1.6 Verify: `bazel build //core/framework:framework_core //core/framework:framework_session --jobs=1` and `bazel test //core/framework:<new build-info test target> //core/framework:session_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] S1.7 Review and log defects: review validation and error messages, reserved-key handling, JSON value passthrough, secret handling (config path is not secret; no config contents), comment-free sources, ownership and modes; log `S1-NN`; commit locally.

### Phase S2: C ABI session options, reserved tool registration, and config-path resolver

- [x] S2.1 Extend `core/framework/include/libharness.h`: append `const char *build_info_json;` and `const char *config_path;` to `libharness_session_options`; declare `libharness_status libharness_config_resolve_path(const char *app_dir, const char *config_path, char **out_path, char **out_error_json);` and document the optional fields, reserved keys, `configPath`-only rule, and resolver semantics (no existence check, no canonicalization). Keep the agent API declarations and struct unchanged.
- [x] S2.2 Implement the fields in `core/framework/src/c_api.rs`: map them from the C struct, parse and validate `build_info_json` (INVALID_ARGUMENT on invalid JSON, non-object, missing/empty `version`/`commit`, reserved keys; errors redacted), parse `config_path`, pass both to the session request, and return a CONFIG error when `tools_json` defines `build_info` (matching duplicate-tool-name behavior). Leave `libharness_agent_*` unchanged.
- [x] S2.3 Implement `libharness_config_resolve_path` with panic containment, structured error JSON, `out_path` owned by `libharness_string_free`, reusing `config_file::config_path_with_override` and the XDG/HOME rules.
- [x] S2.4 Add C ABI tests in `core/framework/tests/c_api_test.rs`: session without `build_info_json` returns nested `libharness` only; valid input returns `version`, `commit`, optional `configPath`, nested `libharness`, and extras with string/number/boolean/array/object values; invalid JSON, missing/empty version/commit, and reserved keys fail session startup; `tools_json` with `build_info` fails startup; `config_path` present/absent; resolver with an explicit override and with `XDG_CONFIG_HOME`/`HOME`; string ownership; existing tests still pass.
- [x] S2.5 Update `core/framework/README.md` and `core/framework/libharness/README.md` with the new options, tool contract, reserved name, and resolver declaration.
- [x] S2.6 Verify: `bazel build //core/framework:libharness --jobs=1`, `bazel test //core/framework:c_api_test //tools/libharness_archive:archive_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`, and inspect that the static archive exports `libharness_config_resolve_path` while remaining stripped.
- [x] S2.7 Review and log defects: review ABI layout/additive compatibility, null and error paths, string ownership, panic containment, redaction of errors, collision status, comment-free sources, ownership and modes; log `S2-NN`; commit locally.

### Phase S3: `harness_cli` migration to the shared tool

- [x] S3.1 Remove the host-local `BuildInfoTool` from `core/harness_cli/src/host.rs`; build the session with the framework build-info input from `harness_cli_core::{VERSION, COMMIT}` and the resolved config path when available. Keep the `python_eval` registration, the `build_info` tool name, and the `{version, commit, configPath?}` output shape.
- [x] S3.2 Update `core/harness_cli` tests (`session_test.rs`, `e2e_test.rs`, `cli_test.rs` and any tool-list assertions) for the shared tool definition, the generic description, the added nested `libharness` object, and the with/without config-path cases; keep existing shutdown, stats, and tool-list behavior.
- [x] S3.3 Update `core/harness_cli/README.md` and any framework README references that describe the host-owned `build_info` tool.
- [x] S3.4 Verify: `bazel build //core/harness_cli:harness_cli_core --jobs=1`, the focused `core/harness_cli` tests feasible on this host, and the Starlark/C comment lints; record any environment-blocked libpython static-link result with evidence.
- [x] S3.5 Review and log defects: review parity of output, error paths, removed duplicates, docs accuracy, comment-free sources, ownership and modes; log `S3-NN`; commit locally.

### Phase S4: Harness final verification and defect audit

- [x] S4.1 Run the harness verification set: `bazel build //... --jobs=1`, the focused framework/harness tests, and `bazel run //tools:verify`; record any environment-blocked result (known libpython static-link limits) with evidence rather than masking it.
- [x] S4.2 Audit the complete harness diff: comment-free sources, ownership/modes (`999:992`, directories `0770`, files `0660`), no unrelated edits, READMEs current, no open Critical or High defect.
- [x] S4.3 Update the phase status in the run-local `implementation-plan.md` and the synchronized `docs/plans/2026-12-27-libharness-build-info.md` copy.
- [x] S4.4 Review and log defects (`S4-NN`, or `No defects found.` with what was checked); commit locally.

### Phase S5: libharness v0.3.32 release and provenance

- [x] S5.1 Confirm release preconditions: clean tree on `main`, remotes synced at HEAD, and the user's release approval recorded in this plan. If a precondition fails, stop with a blocked defect.
- [x] S5.2 Follow the `harness-release-workflow` skill: commit, `bazel run //:bump_version -- patch` (or the `harness_bump_patch` tool) to v0.3.32, `bazel build --config=release --jobs=1 //:libharness_linux_aarch64_musl` (and the full release build required by the workflow), and `bazel run --config=release --jobs=1 //:publish`. Do not bypass preflight.
- [x] S5.3 Upload `libharness-linux-aarch64-musl-v0.3.32.tar.gz` to the GitHub `v0.3.32` release (approved for this phase) and verify the uploaded asset matches the local archive; record archive SHA-256, `lib/libharness.a` SHA-256, `include/libharness.h` SHA-256, tag commit, asset URL, and publication time.
- [x] S5.4 Update harness provenance docs (`README.md`, `AGENTS.md`) from `v0.3.30` to `v0.3.32` and commit locally; record provenance for Phase U1 in the handoff.
- [x] S5.5 Review and log defects (`S5-NN`, or `No defects found.`); commit locally.

#### Phase S5 blocked outcome (2026-12-27)

- S5.1 precondition check failed on 2026-12-27 at 19:48Z:
  - Tree/branch: clean `main` at `29353eabec0750aba76fcb59f387a7efb7aaa40d`; both remotes (`origin`, `github`) point `main` to ancestor `a3464cdfbb3b6db5e3a8a9584a2bc4d72a8e5625` (three local commits S1-S3 not pushed).
  - Version conflict: annotated tag `v0.3.31` (`ca5c4e9e728dd773f2463f5b702847729ca8e3a3`) already exists on both remotes at commit `a3464cdfbb3b6db5e3a8a9584a2bc4d72a8e5625` (`Remove DeepSeek deployment archive from release targets`, 2026-12-27 19:14:15Z; tag created 19:14:25Z). `gh release view v0.3.31` reports `release not found`; local `/root/Downloads/libharness-linux-aarch64-musl-v0.3.31.tar.gz` (16,989,748 bytes, SHA-256 `2d49e942382a3965ee1c8f43fe124f15afdd2b0ecde9fdc2e84402ef63a4c7ab`) contains `BUILD-INFO.txt` `GIT_TAG=v0.3.31` and `GIT_COMMIT=a3464cdfbb3b6db5e3a8a9584a2bc4d72a8e5625`.
  - Dependency: Phase S4 checkboxes remain unchecked and no S4 defect entry or commit exists; the stage-04 background `bazel build //... --jobs=1` (PIDs 18178/18182) was still running.
- Action: stopped at S5.1 as instructed. No commit, bump, tag, push, stamped build, publish, GitHub release upload, or provenance documentation change was made; S5.2-S5.4 were not run. Defect log: `S5-01` High `Release / precondition` status `blocked`; `S5-02` High `Process / phase dependency` status `blocked`. Phase S5 gate: blocked. Phase U1 must not start until Phase S4 is completed and the user resolves the release-version/tag conflict.

- 2026-12-27: Phase S4 completed and passed its phase gate. Ran the harness verification set: `bazel build //... --jobs=1` succeeded (331 targets); the focused suite `bazel test //core/framework/... //core/harness_cli/... //tools/libharness_archive/... //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 35/35; `bazel run //tools:verify --jobs=1` passed the libpython link guard (`libpython link guard: 5 allowed target(s)`) and was environment-blocked in its `bazel build //...` step while relinking libpython-linked `//core/harness_cli:session_test` with `clang++: error: unable to execute command: Killed` (host memory 11929 MiB total, 664 MiB available, no swap), matching the known host limit recorded in H1/H5. Audited the full diff (`a3464cd..HEAD`): comment-free sources, ownership/modes (`999:992`, files `0660`, directories `0770`), no unrelated edits, READMEs current, plan copies synchronized. Removed the unused `BuildInfoTool::from_json` helper (`S4-01`, Low, fixed) and re-verified `bazel test //core/framework/... --jobs=1 --nocache_test_results --test_output=errors` (28/28 pass), `//core/framework:build_info_test`, `//core/framework:c_api_test`, `//core/harness_cli:cli_test`, `//core/harness_cli:config_test`, `//core/harness_cli:e2e_test`, `//tools/libharness_archive:archive_test`, and both comment lints (8/8 pass). Logged `S4-01` (Low, fixed) and `S4-02` (Info, blocked: `//tools:verify` environment limit); no open Critical or High defect from Phase S4. The plan-level blocked state from later phases (`S5-01`, `S5-02`, `U1-01`, `U1-02`, `U2-01`, `U2-02`, `U3-01`, `U4-01`, `U4-02`) is unchanged.

## Hue-lights phases

### Phase U1: Pin libharness v0.3.32 in hue-lights

- [x] U1.1 Update `third_party/libharness/pin.json` with version `0.3.32`, asset name/URL, archive SHA-256, binary SHA-256, and header SHA-256 from Phase S5. Update `third_party/README.md`, `AGENTS.md`, and `tools/smoke/libharness_smoke_test.rs` for the new pinned version, tag commit, and provenance; add a smoke link check for `libharness_config_resolve_path`.
- [x] U1.2 Verify: `bazel test //third_party:third_party_verification //third_party:verifier_test //third_party:pin_overlay_test //tools/smoke:libharness_smoke_test --jobs=1 --nocache_test_results --test_output=errors`, `bazel build //core/harness:harness --jobs=1`, and lint tests; bootstrap workspace-status once before builds if needed.
- [x] U1.3 Review and log defects: review pin hashes against the published release, Bazel-native download rules, docs consistency, comment-free sources, ownership and modes; log `U1-NN`; commit locally.

#### Phase U1 blocked outcome (2026-12-27)

- U1.1 precondition failed: Phase S5 is blocked (`S5-01`, `S5-02`) and recorded no `v0.3.31` build_info release provenance (`S5.2`-`S5.4` were not run).
- Verified on 2026-12-27: harness HEAD `6f805f8`; `origin/main` and `github/main` still at `a3464cd`; annotated tag `v0.3.31` (`ca5c4e9e728dd773f2463f5b702847729ca8e3a3`) resolves to `a3464cdfbb3b6db5e3a8a9584a2bc4d72a8e5625`, before the S1-S3 build_info commits; no `v0.3.32` tag exists; `gh release list` latest is `v0.3.30` and `gh release view v0.3.31` reports no release; local `/root/Downloads/libharness-linux-aarch64-musl-v0.3.31.tar.gz` (SHA-256 `2d49e942382a3965ee1c8f43fe124f15afdd2b0ecde9fdc2e84402ef63a4c7ab`) has `BUILD-INFO.txt` `GIT_COMMIT=a3464cd`, so it lacks the build_info work and the `libharness_config_resolve_path` export.
- Action: stopped at U1.1 as instructed. No pin, docs, smoke, source, or build change was made; U1.2 verification was not run; U1.3 review logged `U1-01` and `U1-02` (both High, blocked). Phase U1 gate: blocked. Phase U2 must not start until a `libharness` release with build_info provenance is published and the user approves the resulting pin version.

### Phase U2: hue-harness build_info wiring

- [x] U2.1 Extend `core/harness/src/host/ffi.rs` and `core/harness/src/host/mod.rs`: declare and call `libharness_config_resolve_path` for the `hue-lights` app dir with any `--config` override, pass the resolved path as `config_path`, and pass `build_info_json` `{"version": VERSION, "commit": COMMIT}` using the existing host build-info constants. Keep startup bootstrap and error ordering behavior; report resolve failures as non-secret startup errors.
- [x] U2.2 Add tests: session tool definitions include the `build_info` tool with the shared description and empty parameters; a tool-call round trip returns `version`, `commit`, `configPath`, and nested `libharness`; `configPath` matches an explicit `--config` override and a resolved default path using a temp `XDG_CONFIG_HOME`; no secret appears in tool definitions or results.
- [x] U2.3 Update `core/harness/README.md` to describe the harness-supplied build info and config path.
- [x] U2.4 Verify: `bazel build //core/harness/... --jobs=1` and `bazel test //core/harness:host_test //core/harness:host_binary_test //core/harness:e2e_test //core/harness:startup_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] U2.5 Review and log defects: review FFI struct layout matching the header, string lifetimes, config path resolution, tool output contract, secret handling, comment-free sources, ownership and modes; log `U2-NN`; commit locally.

#### Phase U2 blocked outcome (2026-12-27)

- U2.1 precondition failed: Phase U1 is blocked (`U1-01`, `U1-02`) and the pinned `third_party/libharness/pin.json` remains at `0.3.30`.
- Verified on 2026-12-27: the pinned header (`header_sha256` `6d2687a9...`) has no `build_info_json` or `config_path` in `libharness_session_options` and declares no `libharness_config_resolve_path`; the pinned `lib/libharness.a` (`binary_sha256` `4bc4448a...`) contains no `config_resolve_path` symbol and no `build_info` tool description. `/root/dev/harness` HEAD is still `6f805f8`, tag `v0.3.31` points to pre-build_info commit `a3464cd` on both remotes, no `v0.3.32` tag exists, and `gh release list` shows `v0.3.30` as latest.
- Action: stopped at U2.1 as instructed. No change to `core/harness/src/host/ffi.rs`, `core/harness/src/host/mod.rs`, its tests, or `core/harness/README.md`; U2.2 and U2.3 were not run; U2.4 verification was not run. Review logged `U2-01` (High, `ABI / pinned dependency`, blocked) and `U2-02` (High, `Process / phase dependency`, blocked). Phase U2 gate: blocked. Phase U3 must not start until Phase S4 and Phase S5 complete, the build_info release is published and pinned by Phase U1, and Phase U2 is re-run.

### Phase U3: Hue-lights final verification and defect audit

- [x] U3.1 Run the hue-lights gate: `bazel build //... --jobs=1`, `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors`, and `bazel run //tools:verify`; record any environment-blocked result with evidence.
- [x] U3.2 Audit the complete diff: comment-free sources, ownership/modes, no unrelated edits, docs and plan copies synchronized, no open Critical or High defect.
- [x] U3.3 Update plan status in the run-local `implementation-plan.md` and `docs/plans/2026-12-27-libharness-build-info.md`; log `U3-NN` (`No defects found.` if none); commit locally.

#### Phase U3 blocked outcome (2026-12-27)

- Prerequisite: Phase U2 is blocked (`U2-01`, `U2-02`, both High/blocked), and the hue-lights build_info implementation is absent. `third_party/libharness/pin.json` still pins `0.3.30`, and `git diff --name-only 831309f..HEAD` lists only `docs/plans/2026-12-27-libharness-build-info.md` and `docs/defects/2026-12-26-hue-lights.md` (no source, test, README, or pin change).
- U3.1 hue-lights gate (run 2026-12-27 on the unchanged baseline):
  - `bazel build --workspace_status_command=/bin/true //third_party/workspace-tools:workspace_status --jobs=1` (one-time workspace-status bootstrap) succeeded.
  - `bazel build //... --jobs=1` -> `Build completed successfully, 8 total actions` (21.1s).
  - `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors` -> `Executed 124 out of 124 tests: 124 tests pass.` (comment lints `//tools/lint/c:no_comments` and `//tools/lint/starlark:no_comments` passed).
  - `bazel run //tools:verify --jobs=1` -> passed (`build` and `test` steps; `124 tests pass`).
  - These results cover the pre-existing baseline only; they do not verify any build_info change because no hue-lights build_info change has landed.
- U3.2 audit: plan-scoped diff is docs-only; `docs/plans/2026-12-27-libharness-build-info.md` and `docs/defects/2026-12-26-hue-lights.md` are owner `999:992`, mode `0660`; `docs`, `docs/plans`, `docs/defects` are `999:992` mode `0770`; `git diff --check 831309f..HEAD` is clean; run-local and repository plan copies are identical; comment-free sources are unaffected (docs only); open High defects `U2-01`, `U2-02`, `U3-01` remain.
- Action: logged `U3-01` (High, `Process / phase dependency`, blocked); did not run Phase U4; committed locally.

### Phase U4: hue-lights v0.1.2 release

- [x] U4.1 Confirm release preconditions and the recorded user approval: clean tree, `main` at HEAD, and both remotes (`github`, `origin`) synced at HEAD before bumping.
- [x] U4.2 Run the hue-lights release workflow: `bazel run //:bump_version -- patch` to v0.1.2, `bazel build --config=release --jobs=1 //:hue_lights_linux_aarch64_musl`, and `bazel run --config=release --jobs=1 //:publish`. Do not upload the archive to GitHub (separate approval).
- [x] U4.3 Record the new tag, commit, archive path, and SHA-256 in `AGENTS.md`/README/docs and the defect log; commit any documentation changes locally.
- [x] U4.4 Review and log defects (`U4-NN`, or `No defects found.`); final report.

#### Phase U4 blocked outcome (2026-12-27)

- Prerequisite: Phase U3 is blocked (`U3-01` High/blocked; `U2-01`, `U2-02`, `U1-01`, `U1-02`, `S5-01`, `S5-02` are also open/blocked High defects), so the plan's hue-lights changes never landed.
- U4.1 precondition check (2026-12-27T19:59Z):
  - Tree/branch: `git status --porcelain --branch` reported only `## main...origin/main [ahead 7]`; HEAD is `192c6ea41fe5c30eeaa402d474f2e75bff39cd2d` on `main` (clean tree).
  - Remotes: `git ls-remote origin refs/heads/main` and `git ls-remote github refs/heads/main` both report `831309fba01f2a571b68f3fcfb54b69a80024002`, while local `main` is 7 commits ahead (the S5/U1/U2/U3 blocked-outcome commits). Both remotes are not synced at HEAD.
  - Release content: `third_party/libharness/pin.json` is still `0.3.30` and `git diff --name-only 831309f..HEAD` lists only `docs/plans/2026-12-27-libharness-build-info.md` and `docs/defects/2026-12-26-hue-lights.md`; no U1 pin or U2 `hue-harness` build_info wiring exists, so a v0.1.2 cut now would ship the plan's blocked-record docs without the plan's build_info change.
  - Tags/archives: no local or remote `refs/tags/v0.1.2` exists (local tags are `v0.1.0`, `v0.1.1`); `/root/Downloads` contains only `hue-lights-linux-aarch64-musl-v0.1.0.tar.gz` and `hue-lights-linux-aarch64-musl-v0.1.1.tar.gz`.
- Action: stopped at U4.1 as instructed. No `bazel run //:bump_version -- patch`, no release build, no `//:publish`, no commit, push, tag, or GitHub upload; U4.2-U4.3 were not run and no release provenance was recorded. Review logged `U4-01` and `U4-02` (both High, blocked). Phase U4 gate: blocked. Unblock in order: complete Phase S4, resolve `S5-01`/`S5-02`, publish a stamped build_info libharness release, pass Phase U1 to pin it, pass Phase U2 to wire `hue-harness`, re-run Phase U3, sync `main` at HEAD on both remotes, then run Phase U4.

## Notes

- 2026-12-27: Phase S1 completed and passed its phase gate. Added `core/framework/src/build_info.rs` (`BuildInfo`, `BuildInfoTool`, libharness stamp), `SessionRequest::with_build_info` duplicate-safe registration, `//core/framework:build_info_test`, and framework README documentation. Verified `bazel build //core/framework:framework_core //core/framework:framework_session --jobs=1` and `bazel test //core/framework:build_info_test //core/framework:session_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` (4/4 pass). Review fixed `S1-01`; no open defects.

- 2026-12-27: Phase S2 completed and passed its phase gate. Extended `libharness_session_options` with `build_info_json` and `config_path`, always registered the reserved `build_info` tool in `libharness_session_run` (collision returns `LIBHARNESS_STATUS_CONFIG`), added `libharness_config_resolve_path` with panic containment and owned structured output, updated both framework READMEs and archive symbol checks, and added resolver/session C ABI tests. Verified `bazel build //core/framework:libharness --jobs=1` (success) and `bazel test //core/framework:c_api_test //tools/libharness_archive:archive_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` (4/4 pass); also `//core/framework:build_info_test` and `//core/framework:session_test` passed. Review logged and fixed `S2-01`; no open defects.

- 2026-12-27: Phase S3 completed and passed its phase gate. Removed the host-local `BuildInfoTool` from `core/harness_cli/src/host.rs`, wired the shared framework `build_info` input from `harness_cli_core::{VERSION, COMMIT}` plus the resolved config path when available, updated `session_test` and `e2e_test` for the shared tool definition, generic description, nested `libharness` object, and with/without config-path cases (adding a direct `//core/framework:framework` dep to `session_test`), and refreshed `core/harness_cli/README.md`. Verified `bazel build //core/harness_cli:harness_cli_core --jobs=1` (success), `bazel test //core/harness_cli:cli_test //core/harness_cli:config_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` (4/4 pass), `bazel test //core/harness_cli:session_test --jobs=1 --nocache_test_results --test_output=errors` (1/1 pass), and `bazel test //core/harness_cli:e2e_test --jobs=1 --nocache_test_results --test_output=errors` (1/1 pass). Review found no defects.

- 2026-12-27: Phase S5 blocked at S5.1. Annotated tag `v0.3.31` already exists on both remotes at commit `a3464cdfbb3b6db5e3a8a9584a2bc4d72a8e5625` (created 19:14:25Z, before the build_info commits `52754d2`, `656460f`, `29353ea`), and a local `v0.3.31` archive exists from that earlier commit; the approved `v0.3.31` release cannot be created at HEAD without rewriting published history (forbidden), while a normal patch bump would produce `v0.3.32`. Phase S4 is also incomplete (all checkboxes unchecked, no S4 defect entry or commit, background `bazel build //... --jobs=1` still running). Logged `S5-01` and `S5-02` (both High, blocked); no release action, provenance update, or Phase U1 work occurred.

- 2026-12-27: Phase U1 blocked at U1.1. Phase S5 is blocked and recorded no `v0.3.31` release provenance (tag commit, asset URL, archive/binary/header SHA-256). Confirmed tag `v0.3.31` still points to pre-build_info commit `a3464cd` on both remotes and no `v0.3.31` GitHub release or `v0.3.32` tag exists. Logged `U1-01` and `U1-02` (both High, blocked); `third_party/libharness/pin.json` remains at `0.3.30`; no verification run and no pin/docs changes.
- 2026-12-27: Phase U2 blocked at U2.1. Phase U1 is blocked (`U1-01`, `U1-02`), and the pinned libharness `0.3.30` header and archive lack `libharness_config_resolve_path`, the `libharness_session_options` `build_info_json`/`config_path` fields, and the auto-registered `build_info` tool, so U2.1/U2.2 cannot compile or pass. Logged `U2-01` and `U2-02` (both High, blocked); no source, test, docs, or pin change and no verification run; Phase U3 must not start.

- 2026-12-27: Phase U3 blocked. Phase U2 is blocked (`U2-01`, `U2-02`), so the hue-lights build_info implementation is absent (`pin.json` still `0.3.30`; plan-scoped diff is docs-only). Ran the U3.1 gate on the unchanged baseline: `bazel build //... --jobs=1` succeeded, `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors` passed 124/124, and `bazel run //tools:verify --jobs=1` passed. Logged `U3-01` (High, blocked); no Phase U4 work, no push/tag/publish/deploy.

- 2026-12-27: Phase U4 blocked at U4.1. Phase U3 is blocked (`U3-01`) and the plan's hue-lights build_info pin/wiring never landed; local `main` (`192c6ea`) is 7 commits ahead of `origin/main` and `github/main` (`831309f`), so the U4.1 remote-sync precondition fails. Logged `U4-01` and `U4-02` (both High, blocked); no bump, release build, publish, tag, push, or provenance change.

- 2026-12-27: User approved releasing the build_info work as `v0.3.32` (the existing `v0.3.31` tag at `a3464cd` remains untouched). Retargeted Phases S5 and U1 from `v0.3.31` to `v0.3.32`; Phase S4 is complete and the remaining phases are resumed with full verification.

- 2026-12-27: Phase S5 completed and passed its phase gate on the retargeted `v0.3.32` release. Pushed harness `main` (`406137b`) to `origin` and `github`, ran `bazel run //:bump_version -- patch` (`bumping v0.3.31 -> v0.3.32 (patch)`, tag `v0.3.32` pushed to both remotes), ran `bazel build --config=release --jobs=1 //:harness_opencode_arm64_deployment //:libharness_linux_aarch64_musl` (success) and `bazel run --config=release --jobs=1 //:publish` (`/root/Downloads/libharness-linux-aarch64-musl-v0.3.32.tar.gz`, 17,015,699 bytes, SHA-256 `d3dbc5591e9072780050609079dc4d99a0863dd6fbf54819794a0a1e46432aaf`), and published the GitHub release `v0.3.32` (asset digest matches; asset URL `https://github.com/ChronicCmposer/harness/releases/download/v0.3.32/libharness-linux-aarch64-musl-v0.3.32.tar.gz`; published 2026-12-27T20:13:05Z). Archive contents: `lib/libharness.a` SHA-256 `3350c0bb640db45c9b4a06a6a57c811406715c9ed62775d2d1c8ab5188c8bbe3`, `include/libharness.h` SHA-256 `c9a64ec829382fb8da9b2ac50a622fcd50876b1bb899ec27b7f0a18ff6b8de36`, `BUILD-INFO.txt` `GIT_TAG=v0.3.32`/`GIT_COMMIT=406137bbe2a8944de47aa29e9aacb688d24f0a10`; tag commit `406137bbe2a8944de47aa29e9aacb688d24f0a10`. Updated harness README provenance and logged `S5-03` (Info, fixed; resolves historical `S5-01`/`S5-02` by retargeting to the user-approved `v0.3.32` and completing S4). Harness commit `4aad91c`; no open Critical or High defect from Phase S5.

- 2026-12-27: Phase U1 completed and passed its phase gate on `libharness` `v0.3.32`. Updated `third_party/libharness/pin.json` to version `0.3.32` with upstream asset `https://github.com/ChronicCmposer/harness/releases/download/v0.3.32/libharness-linux-aarch64-musl-v0.3.32.tar.gz` (SHA-256 `d3dbc5591e9072780050609079dc4d99a0863dd6fbf54819794a0a1e46432aaf`), `lib/libharness.a` SHA-256 `3350c0bb640db45c9b4a06a6a57c811406715c9ed62775d2d1c8ab5188c8bbe3`, `include/libharness.h` SHA-256 `c9a64ec829382fb8da9b2ac50a622fcd50876b1bb899ec27b7f0a18ff6b8de36`; updated `third_party/README.md`, `AGENTS.md`, and `tools/smoke/libharness_smoke_test.rs` (pinned version `0.3.32`, commit `406137bbe2a8944de47aa29e9aacb688d24f0a10`, and a link check for `libharness_config_resolve_path`). Verified `bazel build --workspace_status_command=/bin/true //third_party/workspace-tools:workspace_status --jobs=1`, `bazel test //third_party:third_party_verification //third_party:verifier_test //third_party:pin_overlay_test //tools/smoke:libharness_smoke_test --jobs=1 --nocache_test_results --test_output=errors` (91/91 pass), `bazel build //core/harness:harness --jobs=1` (success), and comment lints (2/2 pass). Logged `U1-03` (Info, fixed; resolves historical `U1-01`/`U1-02`). No open Critical or High defect from Phase U1.

- 2026-12-27: Phase U2 completed and passed its phase gate. Updated `core/harness/src/host/ffi.rs` (`libharness_session_options` now includes trailing `build_info_json` and `config_path`; added `libharness_config_resolve_path` declaration and `resolve_config_path`) and `core/harness/src/host/mod.rs` (resolves the `hue-lights` config path with any `--config` override after config load and before trust validation; passes `build_info_json` from `VERSION`/`COMMIT` and the resolved `config_path`). Added host tests for the shared `build_info` tool definition, explicit `configPath`, nested `libharness`, and secret-free tool definitions/results, plus an e2e test with the real binary and a temporary `XDG_CONFIG_HOME` for the default resolved config path; updated the 11-to-12 tool-count assertions in `host_test` and `e2e_test`, and documented the supplied build info/config path in `core/harness/README.md`. Verified `bazel build //core/harness/... --jobs=1` (success) and `bazel test //core/harness:host_test //core/harness:host_binary_test //core/harness:e2e_test //core/harness:startup_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` (6/6 pass). Logged `U2-03` (Info, fixed; resolves historical `U2-01`/`U2-02`). No open Critical or High defect from Phase U2.

- 2026-12-27: Phase U3 completed and passed its phase gate after Phases U1–U2 landed. Verified `bazel build //... --jobs=1` (252 targets, success), `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors` (124/124 pass), and `bazel run //tools:verify --jobs=1` (124/124 pass). Audited `831309f..HEAD`: 11 changed files, all owner `999:992` mode `0660`, comment-free sources, docs and plan copies synchronized, `git diff --check` clean, no unrelated edits, and no open Critical or High defect from the resumed phases (U1-03/U2-03 fixed). Logged `U3-02` (Info, fixed; resolves historical `U3-01`).

- 2026-12-27: Phase U4 completed and passed its phase gate. Confirmed the clean tree at `4da8d13` and synced `main` to `origin` and `github` before bumping (`git push origin main`, `git push github main`). Ran `bazel run //:bump_version -- patch` (`bumping v0.1.1 -> v0.1.2 (patch)`, annotated tag `v0.1.2` at `4da8d138c5fa9b51b33901c2632716d8a15d942b`, pushed to both remotes), bootstrapped `//third_party/workspace-tools:workspace_status`, ran `bazel build --config=release --jobs=1 //:hue_lights_linux_aarch64_musl` (success), and ran `bazel run --config=release --jobs=1 //:publish` (`/root/Downloads/hue-lights-linux-aarch64-musl-v0.1.2.tar.gz`, 11,246,378 bytes, SHA-256 `55de4c94b5c970be1064326185462d1cad386fa23e0d754b741e2c78d1876fd3`; archive `BUILD-INFO.txt` records `GIT_TAG=v0.1.2` and `GIT_COMMIT=4da8d138c5fa9b51b33901c2632716d8a15d942b`). Recorded the release in `AGENTS.md` and the defect log; did not upload the archive to GitHub. Logged `U4-03` (Info, fixed; resolves historical `U4-01`/`U4-02`). No open Critical or High defect remains; the plan is complete.
