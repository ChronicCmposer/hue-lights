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

## Phase L4 — HTTP, async, and compression dependency closure pin — 2026-12-27

### L4-01
- Severity: Low
- Category: Pin BUILD generation / crate source layout
- Status: fixed
- Evidence: `bazel build --jobs=1` of the 60 new pin targets failed analysis for `//third_party/fnv:fnv` with `glob pattern 'src/**/*.rs' didn't match anything`; `fnv` ships its crate root at the archive root `lib.rs`. After generating `srcs = ["lib.rs"]` for root-level crate roots, the same build completed and `//third_party:verify_fnv` passes.
- Description: The generated BUILD template assumed every pinned crate keeps sources under `src/`, but `fnv` 1.0.7 places `lib.rs` at the archive root, so its external repository target was not declared.
- Resolution or next step: Fixed in `third_party/fnv/fnv-module-extension.bzl` (and the generator template) by selecting `srcs = ["lib.rs"]` when the pinned crate root is `lib.rs`; all new pin builds pass.

### L4-02
- Severity: Low
- Category: Toolchain compatibility / generated rustc flags
- Status: fixed
- Evidence: `bazel build --jobs=1 //third_party/try_lock:try_lock` failed with four `mismatched_lifetime_syntaxes` errors because `try-lock` 0.2.5 carries `#![deny(warnings)]` and rustc 1.92 enables that lint. Adding `-A mismatched-lifetime-syntaxes` to the generated rustc flags made the crate build and the loopback compression smoke test link and pass.
- Description: The pinned `try-lock` release predates rustc 1.92 and denies all warnings, so the new toolchain lint turns its elided lifetimes into hard errors without a flag.
- Resolution or next step: Fixed in `third_party/try_lock/try_lock-module-extension.bzl` by adding `-A mismatched-lifetime-syntaxes`; no source patch is needed for this closure.

### L4-03
- Severity: Low
- Category: Feature unification / dependency closure
- Status: fixed
- Evidence: Dependency comparison against Cargo metadata reported `CHILD FEATURE MISSING flate2->miniz_oxide: ['simd']`: `flate2` 1.1.4 requests `miniz_oxide` features `with-alloc` and `simd`, and `simd` enables the optional `simd-adler32` crate. The first config dropped `simd` and omitted `simd-adler32`; after restoring `simd` and pinning `simd-adler32` 0.3.10 (with `miniz_oxide` features `simd`, `simd-adler32`, `with-alloc`), the full 60-pin build and smoke test pass.
- Description: The initial closure did not reproduce Cargo's unified features for `miniz_oxide`, so the transitive `simd-adler32` crate was missing from the pinned closure.
- Resolution or next step: Fixed in the `miniz_oxide` pin configuration and added `third_party/simd_adler32/`; dependency/feature parity check now reports no Cargo feature mismatches for the Linux musl target.

### L4-04
- Severity: Info
- Category: Scope / TLS feature deferral
- Status: deferred
- Evidence: `reqwest` 0.12.28 is pinned with `default-features = false` and features `http2`, `gzip`, `brotli`, and `deflate`; `rustls-tls` is not enabled because Phase L4's crate list excludes the TLS crates and Phase L5 explicitly owns the `rustls`/`ring` closure and ring native overlay. The build graph contains no `rustls`, `hyper-rustls`, `tokio-rustls`, `webpki-roots`, or `ring` pins yet.
- Description: The L4.1 wording names `rustls TLS`, but TLS dependencies and the ring build-script replacement are scoped to Phase L5; enabling `rustls-tls` now would require the L5 closure and native overlay.
- Resolution or next step: Phase L5 must add the `rustls`/`ring` pins, extend the `reqwest` feature list with the rustls provider feature, and build the ring native overlay; no open Critical or High defect.

### H5-04
- Severity: Info
- Category: Release / stripped artifact republish
- Status: fixed
- Evidence: Explicit user approval granted on 2026-12-27 to republish the `libharness` archive to GitHub and update the downstream pin. Harness `main` at `8547bfb9555087e7b882f34927db9891c99e2506` was pushed to `origin` and `github`; `bazel run //:bump_version -- patch` tagged and pushed annotated tag `v0.3.27`. `bazel build --config=release --jobs=1 //:harness_opencode_arm64_deployment //:harness_deepseek_arm64_deployment //:libharness_linux_aarch64_musl` and `bazel run --config=release --jobs=1 //:publish` succeeded, publishing three archives under `/root/Downloads`. Created GitHub release `https://github.com/ChronicCmposer/harness/releases/tag/v0.3.27` and uploaded `libharness-linux-aarch64-musl-v0.3.27.tar.gz` at `https://github.com/ChronicCmposer/harness/releases/download/v0.3.27/libharness-linux-aarch64-musl-v0.3.27.tar.gz` (16,504,578 bytes); GitHub digest and local SHA-256 both `e198522fc3bf3d92555fd0da3b9c10f4f5d313479af08d0a1c54bcafaaa9f4f8`. Inspected archive: `BUILD-INFO.txt` has `GIT_TAG=v0.3.27` and `GIT_COMMIT=8547bfb9555087e7b882f34927db9891c99e2506`; `lib/libharness.a` is 52,540,910 bytes with 1,875 members, 0 `.debug_*` bytes, and retained `libharness_agent_new`, `libharness_config_load`, and `libharness_build_info` symbols. Hue-lights plan Notes and Phase L6 now name `v0.3.27` as the downstream pin source; `v0.3.26` remains superseded and unstripped.
- Description: Resolves the H5-03 limitation where the already-published `v0.3.26` asset remained unstripped; creates a new immutable release instead of rewriting the existing tag or asset.
- Resolution or next step: Release and upload complete; downstream pin source updated to `v0.3.27` for Phase L6 implementation. No open Critical or High defect.

## Phase L5 — TLS dependency closure and ring native overlay — 2026-12-27

### L5-01
- Severity: Low
- Category: Build overlay / Starlark evaluation context
- Status: fixed
- Evidence: The first build of the ring native overlay failed evaluation because `ring_native.bzl` called `glob(...)` inside a macro; Starlark exposes `glob` only to BUILD files. Switching the source and header globs to `native.glob` made `//third_party/ring:ring` build and the rustls+ring smoke test pass.
- Description: The committed ring overlay defines a macro loaded from a `.bzl` file, so it must use `native.glob` for glob expansion; the direct `glob` call cannot resolve when the generated external `@ring` BUILD invokes the macro.
- Resolution or next step: Fixed in `third_party/ring/overlays/ring_native.bzl` by replacing `glob` with `native.glob` for the C/assembly sources and headers; `//third_party:verify_ring`, `//tools/smoke:tls_smoke_test`, and `bazel run //tools:verify` pass.

### L5-02
- Severity: Low
- Category: Test fixture validity / X.509 time encoding
- Status: fixed
- Evidence: The hand-generated leaf certificate fixture used `notAfter` `600101000000Z`; the rustls+ring loopback smoke handshake failed until the fixture was regenerated with `notAfter` `491231235959Z`. The smoke test then completed the TLS handshake over `127.0.0.1`.
- Description: `600101000000Z` is a UTCTime value, and X.509 UTCTime years 50-99 map to 1950-1999, so the fixture encoded 1960 rather than the intended 2060 and was already expired relative to 2026; a 2060 date would require GeneralizedTime.
- Resolution or next step: Regenerated the committed DER fixtures under `tools/smoke/fixtures/tls` with leaf `notAfter` `491231235959Z`; `//tools/smoke:tls_smoke_test` passes.

### L5-03
- Severity: Low
- Category: Pin package visibility / verifier overlay wiring
- Status: fixed
- Evidence: `third_party/BUILD.bazel` passes `"ring": {"extra_srcs": ["overlays/ring_native.bzl"]}` to the third-party verifier, but `third_party/ring/BUILD.bazel` initially exported only `pin.json` and the module extension; unlike the serde overrides, the overlay file was not exported for the cross-package `extra_srcs` label. After adding `overlays/ring_native.bzl` to `exports_files`, `//third_party:verify_ring` passes.
- Description: The ring native overlay is a committed source-side artifact of the pin, and the verifier test rule consumes it as a label from the parent `//third_party` package; without the export the ring pin's verify target cannot resolve the overlay input.
- Resolution or next step: Exported `overlays/ring_native.bzl` from `third_party/ring/BUILD.bazel`; `//third_party:verifier_test`, `//third_party:verify_ring`, and `bazel run //tools:verify` pass.


## Phase L6 — Pin libharness release archive and link smoke test — 2026-12-27

### L6-01
- Severity: Low
- Category: Rust 2024 FFI declaration
- Status: fixed
- Evidence: The first build of `//tools/smoke:libharness_smoke_test` failed with `error: extern blocks must be unsafe` at `tools/smoke/libharness_smoke_test.rs:4`; changing the declaration to `unsafe extern "C"` made the test compile and pass both checks against the pinned `libharness` archive.
- Description: Rust 2024 edition requires `unsafe` on `extern` blocks, so the C ABI functions `libharness_build_info` and `libharness_string_free` must be declared in an `unsafe extern "C"` block.
- Resolution or next step: Changed the smoke test declaration to `unsafe extern "C"`; `//tools/smoke:libharness_smoke_test` passes 2/2 and `bazel run //tools:verify` passes.

## Phase L7 — libhue trust inputs, HTTP client, and SSDP discovery — 2026-12-27

### L7-01
- Severity: Low
- Category: Error mapping / TLS verifier diagnostics
- Status: fixed
- Evidence: The first `client_rejects_certificate_with_other_fingerprint` run classified the error as TLS but its context lacked the specific "fingerprint mismatch" phrase because rustls renders `CertificateError::Other` through the inner error's `Debug` output. After replacing the derived `Debug` on `FingerprintMismatch` with the same explicit message as `Display`, the client error context contains "bridge certificate fingerprint mismatch" and `client_test` passes.
- Description: The custom verifier's rejection message was only guaranteed through `Display`, but rustls formats `OtherError` in its certificate error text using `Debug`, so the client could not identify a fingerprint mismatch distinctly from other certificate failures.
- Resolution or next step: Fixed in `core/libhue/src/tls.rs` with an explicit `Debug` implementation for `FingerprintMismatch`; `//core/libhue:client_test` asserts the mismatch context and the full `//core/libhue/...` suite plus `bazel run //tools:verify` pass.

### L7-02
- Severity: Info
- Category: Scope / test layer interpretation
- Status: fixed
- Evidence: The L7.4 wording asks for "a C test assert that the client does not accept other certificates"; `libhue` exposes only Rust APIs in Phase L7 and the C ABI is scoped to `core/framework` in the harness phases. `core/libhue/tests/client_test.rs` asserts rejection of both the CA certificate fingerprint and an all-zero fingerprint against the loopback TLS mock, with no HTTP request recorded.
- Description: The plan phrase "C test assert" was resolved at the client integration-test layer; adding a C ABI to `libhue` solely for this assertion would exceed the Phase L7 public surface.
- Resolution or next step: Covered by `//core/libhue:client_test` (`client_rejects_certificate_with_other_fingerprint`) and documented in the Phase L7 plan evidence; no open Critical or High defect.

## Phase L8 — `libhue` CLIP v2 read models and resource queries — 2026-12-27

### L8-01
- Severity: Low
- Category: Secret redaction / error context
- Status: fixed
- Evidence: During review, `fetch_list` and `fetch_single` built locally generated NotFound and multiple-resource Protocol contexts from the `what` label (which includes the requested resource ID) without redacting the injected application key. Added regression coverage in `//core/libhue:resource_test` (`missing_resources_map_to_not_found` requests a secret-shaped `ResourceId` equal to the test application key against the mock bridge's default 404 and asserts `ErrorCategory::NotFound`, no application key in `Display`/`Debug`, and `[REDACTED]` present). `bazel test //core/libhue/... --nocache_test_results --test_output=errors --jobs=1` passes 7/7 and `bazel run //tools:verify` passes all 106 tests.
- Description: Transport and decode errors already passed through `HueClient::redact`, but query-layer NotFound and Protocol error messages built from the resource label were not redacted. A valid resource ID equal to the configured application key would have been echoed in an error context.
- Resolution or next step: Fixed in `core/libhue/src/resources.rs` by redacting `what` at the start of `fetch_list` and `fetch_single` before building NotFound/Protocol contexts; regression coverage added in `core/libhue/tests/resource_test.rs`. No open Critical or High defect.

## Phase L9 — `libhue` writable state models and mutation operations — 2026-12-27

### L9-01
- Severity: Medium
- Category: Error mapping / CLIP v2 schema fidelity
- Status: fixed
- Evidence: Reviewing the CLIP v2 `Error` schema showed `description` is the only required field, and real bridge command responses commonly return HTTP 200 with `{"errors":[{"description":"..."}],"data":[]}` and no numeric `type`. `ResourceError` required a numeric `type`, so description-only bridge errors failed decoding as a Protocol error ("missing field `type`") in `set_light`/`set_group`/`recall_scene` and read queries instead of mapping the per-resource error. Added regression coverage in `//core/libhue:models_test` for description-only and non-numeric-type error objects and in `//core/libhue:mutation_test` for a description-only command error and application-key redaction; `bazel test //core/libhue/... --nocache_test_results --test_output=errors --jobs=1` passes 9/9 and `bazel run //tools:verify` passes all 108 tests.
- Description: CLIP v2 error objects carry a required `description` and an optional numeric `type`; the read model treated `type` as required and would also reject a non-numeric `type`, breaking per-resource command error mapping and losing the bridge description.
- Resolution or next step: Made `ResourceError::error_type` optional (`Option<u16>`) with tolerant deserialization that ignores absent or non-numeric values, updated `map_envelope_errors` to redact and include the bridge description, and mapped description-only errors to `HueError::http` without a status code. No open Critical or High defect.

## Phase L10 — `libhue` SSE event stream client — 2026-12-27

No defects found. Checked incremental SSE parser robustness (split chunks, CRLF/CR, BOM, comments/keepalives, multiline data, event/id fields), malformed-frame protocol errors without panic, typed add/update/delete event and resource decoding, bounded line/data/pending-frame buffers, caller-owned reconnect/cancellation and clean drop with no internal tasks or channels, streaming client TLS/app-key auth reuse and redacted errors/Debug output, opt-in live smoke gating, comment-free sources, ownership/modes (`999:992`, files `0660`), focused libhue tests, lints, and `bazel run //tools:verify`.

## Phase L11 — `core/tools` backend trait and read tools — 2026-12-27

No defects found. Checked tool contract names and strict JSON Schemas (object-only, `additionalProperties: false`, ID length/character rules), stable success/error envelopes and `HueError` category mapping, no secret/argument-value echoing in validation errors or logs, malformed JSON/value handling without panic, `HueBackend` boundary simplicity/object safety and no state-store/framework dependency, serializable `GroupView`/`GroupKind` shape, comment-free sources, ownership/modes (`999:992`, files `0660`), focused `//core/tools/...` tests, lints, and `bazel run //tools:verify`.

## Phase L12 — `core/tools` mutation tools — 2026-12-27

No defects found. Checked full L9 writable state surface parity for `hue_set_light`, `hue_set_group`, and `hue_recall_scene` (on, dimming, dimming_delta, color xy, color_temperature mirek, gradient, effects, alert, dynamics, signaling; grouped-light exclusions and duration-only dynamics; recall action/duration/dimming), schema parity with typed validation and shared libhue bounds/enum tables, strict argument rejection before backend calls (missing IDs, missing payloads, empty states, unknown fields, wrong types, ranges, enums, mutually exclusive pairs), serialization of only requested fields, stable success/error envelopes and `HueError` category propagation, no rejected-value or secret echo, additive libhue API (`MutationResult::new`, public bound constants) with preserved public tool paths, deterministic fake-backend tests, comment-free sources, ownership/modes (`999:992`, files `0660`), focused `//core/tools/...` tests, lints, and `bazel run //tools:verify`.

## Phase L13 — `core/harness` NgRx-style state store — 2026-12-27

### L13-01
- Severity: Low
- Category: Cache coherence / reducer state machine
- Status: fixed
- Evidence: During implementation review the reducer accepted `SeedSucceeded`/`SeedFailed` whenever `generation` matched even after the seed reached `Ready` or `Failed`, and accepted `LiveFetchSucceeded`/`LiveFetchFailed` without a pending `Loading` fetch, so a late fetch result after an SSE delete could re-insert the deleted resource. Adding guards required `SeedStatus::Loading` for seed results and `FetchStatus::Loading` for live-fetch results; `//core/harness:store_test` passes 31 tests including `stale_seed_results_are_ignored`, `live_fetch_results_require_a_pending_fetch`, and `event_delete_invalidates_pending_live_fetch`.
- Description: Out-of-order or duplicate seed/live-fetch results could mutate or resurrect cached snapshots after the seed generation advanced, the seed reached a terminal state, or an SSE event invalidated the resource.
- Resolution or next step: Fixed in `core/harness/src/reducer.rs` by requiring a current `Loading` seed generation for seed results and a pending `Loading` fetch for live-fetch results; regression coverage added in `core/harness/tests/store_test.rs`.

### L13-02
- Severity: Low
- Category: Bounded state / resource limits
- Status: fixed
- Evidence: During review the per-key live-fetch status map retained every failure for arbitrary requested resource IDs; after adding `MAX_FETCH_STATES = 64` with deterministic eviction that prefers non-`Loading` entries, `//core/harness:store_test` `fetch_state_map_is_bounded` passes and the map stays at 64 entries while preserving pending loads.
- Description: Repeated live-fetch failures for arbitrary IDs could grow store state without bound, violating the phase's bounded-state review criterion.
- Resolution or next step: Fixed in `core/harness/src/state.rs` and `core/harness/src/reducer.rs` with a bounded fetch-status map and deterministic eviction; regression test added in `core/harness/tests/store_test.rs`. No open Critical or High defect. Phase L13 gate: passed.

### State-update logging follow-up (L13.3-L13.7) — 2026-12-27

No new defects found. Checked injected append-only file state-update logging outside the pure reducer: one flushed JSONL record per `Store::dispatch` in order (including no-op, stale-generation, ignored-failure, and reentrant effect dispatches), monotonic sequence numbers and UTC timestamps from the injected clock, action/`changed`/effects/complete before-and-after `StoreState` serialization, secret-free records (no configuration credential fields), deterministic `MemoryStateLogger` sink, `FileStateLogger` create-parents + append + flush behavior, clear `StateLogError` open/write failures surfaced through `Store::dispatch`, state-lock release before logger I/O, comment-free sources, ownership/modes (`999:992`, dirs `0770`, files `0660`), focused `//core/harness/...` tests (38 pass), and `bazel run //tools:verify`. Host default log path (`HUE_STATE_LOG` otherwise `$XDG_STATE_HOME/hue-lights/state-updates.jsonl` fallback `~/.local/state/hue-lights/state-updates.jsonl`) remains for L15 wiring. No open Critical or High defect.


## Phase L14 — `core/harness` backend, SSE effects, cache fallback, and startup seed — 2026-12-27

### L14-01
- Severity: Medium
- Category: Concurrency / Tokio runtime context
- Status: fixed
- Evidence: The first `bazel test //core/harness/... --test_output=errors --jobs=1` run failed `disconnect_uses_live_fallback_and_reconnect_reseeds_store` with `thread 'hue-sse-listener' panicked at listener.rs: there is no reactor running, must be called from the context of a Tokio 1.x runtime` during reconnect backoff; after wrapping the sleep in an async block inside `runtime.block_on(cancel_or(...))`, `//core/harness:backend_test` passes 5/5 including reconnect reseed, and the fresh harness gate passes 4/4 targets.
- Description: `sleep_backoff` constructed `tokio::time::sleep(delay)` before entering `Runtime::block_on`, so when the listener needed to reconnect or retry the panic aborted the background thread and prevented live recovery/reseed.
- Resolution or next step: Fixed in `core/harness/src/listener.rs` by creating the sleep future inside an `async` block passed to `cancel_or`; reconnect/reseed and shutdown tests in `core/harness/tests/backend_test.rs` cover the path. No other defects found on review of task ownership/joins, bounded queues and retry delays, cache coherence, lock scope, fail-fast startup, and secret redaction; no open Critical or High defect. Phase L14 gate: passed.

## Phase L15 — `core/harness` host CLI and C ABI client — 2026-12-27

### L15-01
- Severity: Medium
- Category: Build / static archive link integration
- Status: fixed
- Evidence: The initial `bazel build //core/harness:harness //core/harness:host_test --jobs=1` failed during link with duplicate-symbol errors for `miniz_oxide` symbols defined both in `external/+libharness+libharness/lib/libharness.a` and in `bazel-out/aarch64-fastbuild/bin/external/+miniz_oxide+miniz_oxide/libminiz_oxide-*.rlib`; after adding `-Clink-arg=-Wl,--allow-multiple-definition` to the host binary/test link flags (with `link_deps` kept on `//core/harness:host` only), `//core/harness:harness`, `//core/harness:host_test`, and `//core/harness:host_binary_test` build and pass (21 host + 3 binary tests), and `bazel run //tools:verify` passes all 117 tests.
- Description: The prebuilt musl `libharness.a` static archive bundles its own Rust dependency objects (including `miniz_oxide` used by reqwest compression); when linked into the hue harness binary alongside the Bazel `reqwest`/`flate2`/`miniz_oxide` rlibs used by `libhue`, rustc places the `libharness` archive before the rlibs so its bundled objects are pulled and then collide with the rlib definitions.
- Resolution or next step: Kept `link_deps = ["//third_party/libharness:libharness"]` on `//core/harness:host` (no duplicate direct binary/test link_deps) and added `-Clink-arg=-Wl,--allow-multiple-definition` to the final host binary and host test link flags; verified runtime tool/streaming/state-log/binary tests and stripped ELF sections; no open Critical or High defect. Phase L15 gate: passed.

## Phase L16 — End-to-end hermetic tests and opt-in live-bridge checks — 2026-12-27

No defects found. Checked e2e determinism (isolated per-test temp dirs and ephemeral loopback mocks, scripted SSE/tool-call responses, deterministic wait conditions), committed TLS fixture/cert pinning and injected fingerprint matching, `#[ignore]` plus `HUE_LIVE_BRIDGE=1` opt-in gating with additional `HUE_LIVE_MUTATE=1` for state-restoring live mutations and pure gating tests, no real bridge writes by default (loopback-only mocks, cleared child env, ignored live tests), live mutation restore ordering, no secret leakage in stdout/stderr/state logs or new sources, comment-free sources, ownership/modes (`999:992`, files `0660`, dirs `0770`), focused e2e/live tests, full 118-test gate, loopback-only hermetic logs, and `bazel run //tools:verify`.

## Phase L17 — Documentation, final audit, and completion — 2026-12-27

### L17-01
- Severity: Low
- Category: Documentation / pinned-dependency sync
- Status: fixed
- Evidence: `third_party/README.md` still stated that TLS (`rustls` and `ring`) "is not part of this phase; its closure and native overlay belong to Phase L5" after Phase L5 had completed, and its `libharness` paragraph omitted the `v0.3.27` release tag and tag commit. After rewriting the TLS paragraph to describe the pinned closure and `ring_native` overlay and adding the `v0.3.27` tag/commit, `bazel test //third_party/...` and the full 118-test gate pass.
- Description: Documentation for pinned dependency groups and release provenance was out of sync with the implemented closure.
- Resolution or next step: Fixed in `third_party/README.md`; `AGENTS.md` now records the final canonical verify policy, pin groups, `libharness` `v0.3.27` tag/URL/sha256 provenance, live-test opt-in variables, and known limitations.

Verification note (not a code defect): the harness repository's full `bazel build //... --jobs=1` was environment-blocked at the libpython-linked static link of `//core/harness_cli:session_test` with `clang++: error: unable to execute command: Killed` (about 1.8 GiB available of 11.9 GiB, no swap), matching `H5-01`. Focused `bazel test //core/framework/... //tools/libharness_archive/... --nocache_test_results --test_output=errors --jobs=1` passed 18/18, `//tools/libharness_archive:archive_test` passed, and `bazel run //tools/lint/libpython_link:check` reported `libpython link guard: 5 allowed target(s)`.

No other defects found. Checked all new and changed files in both repositories for comments in Rust, Starlark, Go, C, and header sources; absence of `WORKSPACE`/`WORKSPACE.bazel`; owner:group `999:992` and directory `0770`/file `0660` modes; unrelated edits; harness-only source references; secret literals and private keys; plan copies synchronized byte-for-byte; package README coverage of public APIs, env vars/trust closure, config/bootstrap, tools, state store and JSONL log, startup fail-fast and SSE fallback, CLI usage, and verification commands; stripped hue harness binary sections (no `.debug_*`, `.symtab`, or `.strtab`); stripped `libharness` archive (0 `.debug_*` bytes, retained linkable symbols); hue-lights `bazel build //...`, 118/118 tests, `bazel run //tools:verify`, and focused host/binary/e2e tests; harness focused framework/archive tests and libpython link guard. No open Critical or High defect. Phase L17 gate: passed.

## Post-completion live startup — optional read-model state objects — 2026-12-27

### L8-02
- Severity: Medium
- Category: CLIP v2 read model / optional state decoding
- Status: fixed
- Evidence: `hue-harness` failed at startup after bridge seed with `startup snapshot failed: protocol: cached grouped_light 04fff3e8-d034-4e98-82d4-317bc09a2cef could not be decoded`. A live `GET /clip/v2/resource` showed all 21 grouped lights return `"color": {}` and `"color_temperature": {}`; `GroupedLightResource` decoded the optional `color` field as `Option<ColorState>` and failed because `ColorState::xy` is required. Fixed with `deserialize_optional_state` on optional read-model state fields in `LightResource`, `GroupedLightResource`, and `SceneActionState`, treating only empty objects as `None`; added `//core/libhue:models_test` `empty_optional_state_objects_decode_as_absent` and `//core/harness:store_test` `grouped_light_empty_optional_state_objects_decode_in_store_selectors`. `bazel test //core/libhue/... //core/tools/... //core/harness/... //tools/... --jobs=1 --nocache_test_results --test_output=errors` passes 28/28.
- Description: The typed read model did not tolerate optional state objects that a real Hue bridge serializes as empty objects for unsupported capabilities, so the seeded cache could not be decoded into a startup snapshot.
- Resolution or next step: Added the read-model deserializer in `core/libhue/src/models.rs`, documented empty optional state handling in `core/libhue/README.md`, and added regression coverage; mutation request state models remain strict and still reject empty nested objects.

## Startup snapshot simplification — 2026-12-27

### L15-02
- Severity: Low
- Category: Startup snapshot / context verbosity
- Status: fixed
- Evidence: The startup seed listed light state (`on`, brightness, color) and group kind/member/state fields, making the initial context unnecessarily verbose. `build_snapshot` now emits only `id` and JSON-escaped `name` for lights and groups; `//core/harness:host_test` and `//core/harness:host_binary_test` pass 2/2 after updating the expected snapshot and assertions, and the host binary assertions reject `kind=`, `members=`, and `on=` in the seed.
- Description: The initial light and group seed included per-resource configuration and state details beyond the IDs and names needed to orient the model.
- Resolution or next step: Reduced `core/harness/src/host/snapshot.rs` to ID/name entries, updated `core/harness/README.md`, host tests, binary tests, and the startup-snapshot note in the plan.

## libharness v0.3.28 release pin update — 2026-12-27

### H5-05
- Severity: Info
- Category: Release / pinned-dependency update
- Status: fixed
- Evidence: Explicit user approval granted to run the Harness release workflow, publish the new `libharness` asset to GitHub, and update the Hue-lights pin. Harness `main` at `83e920457004fb8cab8c2e99d3c8cd8a69bd3dbd` was pushed to `origin` and `github`; `bazel run //:bump_version -- patch` created and pushed annotated tag `v0.3.28`. The first `bazel build --config=release --jobs=1 //:harness_opencode_arm64_deployment //:harness_deepseek_arm64_deployment //:libharness_linux_aarch64_musl` failed because `bazel-bin/third_party/workspace-tools/workspace_status` was missing; bootstrapping with `bazel build --workspace_status_command=/bin/true //third_party/workspace-tools:workspace_status` and rerunning the release build succeeded. `bazel run --config=release --jobs=1 //:publish` published the three archives. GitHub release `https://github.com/ChronicCmposer/harness/releases/tag/v0.3.28` contains asset `https://github.com/ChronicCmposer/harness/releases/download/v0.3.28/libharness-linux-aarch64-musl-v0.3.28.tar.gz` (16,504,075 bytes, SHA-256 `fe78c6de3be4045f7cce24ee4b40c547af444856d6a2e1f6273a0e93b73a5c20`, matching the GitHub digest and a freshly downloaded copy). Archive `BUILD-INFO.txt` records `GIT_TAG=v0.3.28` and `GIT_COMMIT=83e920457004fb8cab8c2e99d3c8cd8a69bd3dbd`; `lib/libharness.a` (52,538,796 bytes, SHA-256 `a0507b483e148f9b6d7e154f608352a12fa1d19043d3c6eb4666dee3e846613e`) has 1,873 ELF members, 0 `.debug_*` sections, and retains `libharness_agent_free`, `libharness_agent_new`, `libharness_agent_run_turn`, `libharness_build_info`, `libharness_config_load`, and `libharness_string_free`; `include/libharness.h` SHA-256 `cd487163c967cda519b5f4db7dbad9dc9677e0aa17308e28cf168fb6c176cf54` is byte-identical to the Harness source. Hue-lights `third_party/libharness/pin.json`, `tools/smoke/libharness_smoke_test.rs`, `AGENTS.md`, `third_party/README.md`, plan notes, and both defect logs were updated to `v0.3.28`. Focused `bazel test //tools/smoke:libharness_smoke_test //third_party:third_party_verification //third_party:verifier_test --jobs=1 --nocache_test_results --test_output=errors` passed 89/89; `bazel build //... --jobs=1` succeeded (229 targets); `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors` passed 118/118; `bazel run //tools:verify --jobs=1` succeeded.
- Description: Resolves the H2-04 follow-up requirement to ship the MiniCPM nested tool-call parameter fix through a new immutable `libharness` release and update the Hue-lights pin; no open Critical or High defect.
- Resolution or next step: Pin update complete; `v0.3.27` remains superseded, and `v0.3.28` is the current Hue-lights pin.

## libharness v0.3.29 release pin update — 2026-12-27

### H5-06
- Severity: Info
- Category: Release / pinned-dependency update
- Status: fixed
- Evidence: Explicit user approval granted to tag and publish a minimal `libharness` `v0.3.29` release from Harness commit `e39cd42aa9b0337c08e9e1e0615616a68e9347aa` (H2-05 session-header fix), upload the GitHub release asset, and update the Hue-lights pin. `main` and annotated tag `v0.3.29` are on `origin` and `github`. Release build completed in 641.5s (7,744 actions), `bazel run --config=release --jobs=1 //:publish` published all three archives, and GitHub release `https://github.com/ChronicCmposer/harness/releases/tag/v0.3.29` contains `libharness-linux-aarch64-musl-v0.3.29.tar.gz` (16,509,468 bytes, SHA-256 `d6fbcc2486235c07d04de7ded9ac83b70577a30a26775c430552ac0e089e0f27`, matching the GitHub digest and local copy). Archive `BUILD-INFO.txt` records `GIT_TAG=v0.3.29` and `GIT_COMMIT=e39cd42aa9b0337c08e9e1e0615616a68e9347aa`; `lib/libharness.a` (52,557,720 bytes, SHA-256 `5490985f8cc4b115c6f786f9a02b74ca47fc3325f65c2ac507849832164d9335`) has 1,874 archive members, 0 `.debug_*` sections, and retains `libharness_agent_free`, `libharness_agent_new`, `libharness_agent_run_turn`, `libharness_build_info`, `libharness_config_load`, and `libharness_string_free`; `include/libharness.h` SHA-256 `cd487163c967cda519b5f4db7dbad9dc9677e0aa17308e28cf168fb6c176cf54`. Hue-lights `third_party/libharness/pin.json`, `tools/smoke/libharness_smoke_test.rs`, `AGENTS.md`, `third_party/README.md`, plan notes, and defects were updated to `v0.3.29`. Focused `bazel test //tools/smoke:libharness_smoke_test //third_party:third_party_verification //third_party:verifier_test --jobs=1 --nocache_test_results --test_output=errors` passed 89/89.
- Description: Ships the H2-05 framework session-header fix to downstream hue-harness and advances the pinned stripped libharness archive from `v0.3.28` to `v0.3.29`.
- Resolution or next step: Pin update complete; `v0.3.28` is superseded and `v0.3.29` is the current Hue-lights pin.
