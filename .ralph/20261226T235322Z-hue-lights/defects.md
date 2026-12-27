# Defect Log — hue-lights: Hue CLIP v2 library, Harness tools, and host

Format: `H<phase>-NN` entries for harness phases and `L<phase>-NN` entries for hue-lights phases, with severity (`Critical`/`High`/`Medium`/`Low`/`Info`), category, status (`open`/`fixed`/`deferred`/`blocked`), evidence, description, and resolution or next step. Critical or High defects block the next phase.

The implementing phase owns implementation verification, review, defect classification, and defect logging for its scope. Append entries; never rewrite historical entries. Mirror entries to `/root/dev/harness/docs/defects/2026-12-26-libharness.md` for harness phases and `/root/dev/hue-lights/docs/defects/2026-12-26-hue-lights.md` for hue-lights phases. Write `No defects found.` plus what was checked when a phase finds none.

No phases have completed yet.

## Phase H1 — Shared framework config and bootstrap extraction — 2026-12-27

No defects found. Checked shared `config_file` API compatibility, harness_cli full 16-field schema/defaults/error messages and public test outcomes, no duplicated bootstrap behavior, token redaction in debug/errors, comment-free sources, ownership/modes (`999:992`, files `0660`), dependency-closure queries, Starlark lint, focused framework/harness config tests, and the libpython link guard.

Verification note (not a code defect): the full phase command `bazel test //core/framework/... //core/harness_cli/... --nocache_test_results --test_output=errors` was environment-blocked only for libpython-linked targets (`session_test`, `harness_cli`, `e2e_test`): the static link action exited with `clang++: error: unable to execute command: Killed` even with `--jobs=1` (available host memory about 3.2 GiB, no swap). All 24 non-blocked tests passed, including every `//core/framework/...` target (`config_file_test` etc.) and all harness_cli light tests including `config_test`; details are recorded in the synchronized hue-lights plan.

## Phase H2 — Framework C ABI agent facade and staticlib target — 2026-12-27

### H2-01
- Severity: Medium
- Category: Reliability / prompt accounting (pre-existing framework behavior exposed by the C ABI)
- Status: open
- Evidence: A loopback mock model response with a tool call whose arguments were `{not json` returned `LIBHARNESS_STATUS_RUNTIME` with `{"error":{"status":3,"code":"runtime","message":"context error: prompt accounting failed: message 1: tool call 0 arguments are not valid JSON: key must be a string at line 1 column 2"}}` on the next model request; valid-JSON argument errors (for example `{"text":5}` and `{}`) returned tool error results and let the turn continue.
- Description: The C ABI contains the malformed-argument failure as structured error JSON without panic or secret leakage, but the framework's context projection aborts the turn on the following model request instead of feeding the malformed-argument tool error back to the model. This contradicts the README statement that malformed arguments become tool error results rather than aborting the turn.
- Resolution or next step: Keep the C ABI's structured runtime error boundary and harden the framework prompt accounting for invalid model tool-call arguments in a follow-up change with regression tests for both prompt renderers. Not introduced by Phase H2; valid-JSON argument errors are covered by `//core/framework:c_api_test`.

### H2-02
- Severity: Low
- Category: Secret handling
- Status: fixed
- Evidence: `//core/framework:c_api_test` `secret_values_are_redacted_from_error_json` passes a tool definition whose unknown field key is the configured `apiToken` and asserts the structured error JSON does not contain the token; `create_agent` redacts tool-definition parse and registration errors with `config.api_token`.
- Description: During implementation review, tool-definition validation errors were not passed through the configured-token redaction path used for config, agent-build, and runtime errors.
- Resolution or next step: Fixed in `core/framework/src/c_api.rs` by wrapping `parse_tools` errors with `redact_secret`; regression coverage added in `core/framework/tests/c_api_test.rs`.

## Phase H3 — Config/bootstrap, build-info, and initial-context C exports — 2026-12-27

No defects found. Checked contract/ABI stability, structured error secrecy/token redaction, no file writes on invalid or non-TTY missing-config paths, initial-context message ordering/pruning/accounting and creation-time overflow errors, build-info unstamped defaults and stamp propagation, exported staticlib symbols, comment-free sources, ownership/modes (`999:992`, files `0660`), `git diff --check`, framework tests, lints, and libpython link guard.

## Phase H4 — `libharness` release archive and publish wiring — 2026-12-27

No defects found. Checked archive exact layout/required files/content/modes and hermetic `pkg_tar` action with no host tools, stamped build-info propagation (`v1.2.3`/commit status then unstamped restore), `//:publish` target manifest and release tooling target list, archive/plugin/docs synchronization, comment-free sources, ownership/modes (`999:992`, files `0660`, directories `0770`), `git diff --check`, focused archive/plugin/framework tests, lints, and libpython link guard.

## Phase H5 — Harness release and `libharness` asset publication — 2026-12-27

### H5-01
- Severity: High
- Category: Release / approval gate
- Status: blocked
- Evidence: `bazel build //...` and `bazel build //... --jobs=1` failed only on libpython-linked static links with `clang++: error: unable to execute command: Killed` (`//core/harness_cli:harness_cli`, `//core/harness_cli:session_test`; about 5.0 GiB available memory, no swap). `bazel test //third_party/... //core/... //tools/... --nocache_test_results --test_output=errors` aborted on the same link kill for `//core/tools/python_eval:python_eval_suite_test`; with `--keep_going`, 116 of 118 tests passed and only `//core/harness_cli:e2e_test` and `//core/harness_cli:session_test` failed to build. `bazel run //tools:verify` passed the libpython link guard (`5 allowed target(s)`) and failed in `bazel build //...` on `//core/harness_cli:harness_cli` with the same OOM kill. Focused framework/archive/release-plugin tests passed 20/20; comment lints passed 2/2. No explicit user approval for release actions was available.
- Description: Phase H5 release actions (commit of release changes, annotated patch version bump, `--config=release` build, tag, push, canonical `//:publish`, and GitHub release upload) require explicit user approval and could not run; therefore no `libharness-linux-aarch64-musl-vX.Y.Z.tar.gz` URL or SHA-256 exists. The libpython link kills match the known host memory limit recorded in Phase H1 and are not a code defect.
- Resolution or next step: Obtain explicit user approval, then run the harness release workflow and upload the libharness archive to the matching GitHub release; record its version, URL, and SHA-256 in the plan and hue-lights status. Later phases remain blocked until then.

## Phase L1 — Hue-lights Bazel workspace scaffold and Rust smoke target — 2026-12-27

### L1-01
- Severity: Low
- Category: Error diagnostics / trust input validation
- Status: fixed
- Evidence: `BridgeFingerprint::parse` originally mapped invalid bytes with `byte as char`, so a non-ASCII fingerprint character was reported as its Latin-1 byte value (for example `'Ã'` instead of `'é'`). Added `parse_reports_non_ascii_characters_at_their_character_index` in `core/libhue/tests/trust_test.rs`; `//core/libhue:trust_test` passes with character-indexed reporting (`InvalidCharacter { index: 1, found: 'é' }`).
- Description: The fingerprint parse error is part of the fail-closed trust boundary introduced in Phase L1; misleading characters reduce the clarity of configuration errors even though rejection itself was correct.
- Resolution or next step: Fixed in `core/libhue/src/trust.rs` by iterating `chars()` for both length and validation; regression coverage added in `core/libhue/tests/trust_test.rs`.

## Phase L2 — Copy verifier, linters, workspace tools, and verify gate — 2026-12-27

### L2-01
- Severity: Low
- Category: Verification contract / third-party verifier wiring
- Status: fixed
- Evidence: The first `bazel test //third_party:verifier_test //third_party:third_party_verification --nocache_test_results --test_output=errors` run failed `//third_party:verify_serde`, `//third_party:verify_serde_core`, and `//third_party:verify_serde_json`, each reporting that its `exports_files` entries for `patches/*_private_include.patch` and `overlays/private.rs` did not exist next to the BUILD file, because the copied `third_party/BUILD.bazel` omitted those serde `extra_srcs` overrides. After adding the overrides, the same command executed 9 of 9 tests and all passed.
- Description: The hue-lights third-party verification coverage did not pass the copied serde pins because the verifier test rule only receives the `pin.json`, `BUILD.bazel`, and extension inputs unless the committed patch and overlay files are declared as `extra_srcs`.
- Resolution or next step: Added the three serde `extra_srcs` overrides in `third_party/BUILD.bazel`; `//third_party:third_party_verification` and `//third_party:verifier_test` pass.

### L2-02
- Severity: Low
- Category: Build provenance / bootstrap documentation
- Status: fixed
- Evidence: With the new `.bazelrc` `workspace_status_command` pointing at `./bazel-bin/third_party/workspace-tools/workspace_status`, moving that materialized binary aside and running `bazel build //tools/build_info:build_info_writer` failed with `BazelWorkspaceStatusAction stable-status.txt failed: ... No such file or directory`. The binary was restored and the one-time bootstrap command was added to `AGENTS.md`.
- Description: A fresh checkout cannot run `bazel build //...` or `bazel run //tools:verify` until the pinned workspace-status tool is materialized once, and `AGENTS.md` did not yet record that bootstrap step.
- Resolution or next step: Documented `bazel build --workspace_status_command=/bin/true //third_party/workspace-tools:workspace_status` as the fresh-checkout bootstrap in `AGENTS.md`; subsequent `bazel build //...`, `bazel test //third_party/... //core/... //tools/...`, and `bazel run //tools:verify` pass.

### H5-02
- Severity: Info
- Category: Release / approval gate closure
- Status: fixed
- Evidence: Explicit user approval granted on 2026-12-27. Pushed `main` commit `c1cfc616b2eeff917bc684946716fd0b74f6cdf3` to both `origin` and `github`. `bazel run //:bump_version -- patch` created and pushed annotated tag `v0.3.26` at `c1cfc61`. `bazel build --config=release --jobs=1 //:harness_opencode_arm64_deployment //:harness_deepseek_arm64_deployment //:libharness_linux_aarch64_musl` succeeded; `bazel run --config=release --jobs=1 //:publish` succeeded. Created GitHub release `https://github.com/ChronicCmposer/harness/releases/tag/v0.3.26` and uploaded `libharness-linux-aarch64-musl-v0.3.26.tar.gz` at `https://github.com/ChronicCmposer/harness/releases/download/v0.3.26/libharness-linux-aarch64-musl-v0.3.26.tar.gz` (18,338,198 bytes); downloaded asset SHA-256 `875582746c2a6dd022fbd309db016dd6ce83d901587d7f6c3f231dec0329e814` matches the GitHub digest and the staged archive. Archive contents: `BUILD-INFO.txt` (`GIT_TAG=v0.3.26`, `GIT_COMMIT=c1cfc616b2eeff917bc684946716fd0b74f6cdf3`), `README.md`, `include/libharness.h`, `lib/libharness.a`.
- Description: Resolves the H5-01 release approval gate; no code change or new defect found during release execution.
- Resolution or next step: Release complete; `H5-01` remains as historical blocked evidence and this entry supersedes its blocked status. Hue-lights Phase L6 can pin the release asset using the recorded URL and SHA-256.

## Phase L3 — Third-party pin pipeline and shared Rust crate pins — 2026-12-27

### L3-01
- Severity: Low
- Category: Starlark overlay token validation / implementation
- Status: fixed
- Evidence: The first `bazel test //third_party:pin_overlay_test ...` load failed while parsing `third_party/pin_overlay.bzl`: `'while' not supported, use 'for' instead`. Replaced the `while True` scan with a bounded `for _ in range(content.count("{{") + 1)` loop. `//third_party:pin_overlay_test`, `//third_party:verifier_test`, `//third_party:third_party_verification`, and `bazel run //tools:verify` then passed.
- Description: Starlark does not support `while`, so the new shared overlay renderer could not be loaded until the token scan used a bounded `for` loop.
- Resolution or next step: Fixed in `third_party/pin_overlay.bzl`; the deterministic token tests cover missing, malformed, unexpected, and required-token failures, and the verifier and full verify suite pass.
