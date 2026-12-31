# Defect Log — hue-lights: Hue CLIP v2 library, Harness tools, and host

Format: `L<phase>-NN` entries for hue-lights phases, with severity (`Critical`/`High`/`Medium`/`Low`/`Info`), category, status (`open`/`fixed`/`deferred`/`blocked`), evidence, description, and resolution or next step. Open `Critical` or `High` defects block the next phase. Append entries; never rewrite historical entries. Write `No defects found.` plus what was checked when a phase finds none.

Mirror entries to `/root/dev/hue-lights/.ralph/20261226T235322Z-hue-lights/defects.md`.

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

## Post-completion Hue-harness nested state prompt-accounting failure — 2026-12-27

### H2-04
- Severity: Medium
- Category: Reliability / prompt accounting
- Status: fixed
- Evidence: Live `hue-harness` reported `turn failed: context error: prompt accounting failed: message 8: tool call 0 parameter "state" must be a scalar value`. Hue model tools send `state` as a nested JSON object such as `{"on":{"on":true}}`; the pinned MiniCPM prompt renderer rejected object and array parameters during prompt accounting. The harness fix renders non-scalar parameters as Python `tojson` JSON text with CDATA protection when needed; `//core/framework:minicpm_prompt_test` and `//core/framework:agent_test` now cover array and nested Hue-like tool arguments, and the focused framework suite passes 19/19.
- Description: Valid Hue mutation tool calls with nested object state could not be projected through MiniCPM prompt accounting, so a live turn failed before returning a tool result.
- Resolution or next step: Fixed in Harness `core/framework/src/prompt/minicpm.rs` with fixtures, regression tests, and README updates; the prebuilt `libharness` pin remains `v0.3.27` until a new release is explicitly approved and published.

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

## Post-completion session identity fix — 2026-12-27

### H2-05
- Severity: High
- Category: Protocol / session routing and host parity
- Status: fixed
- Evidence: Live `hue-harness` received `HTTP 400 (bad-request)` with `MissingSessionID` because the `x-opencode-session` header was generated and attached only in `core/harness_cli/src/session.rs`, not by the framework used by hosts entering through libharness. The framework now owns a random `ses_<32 hex>` session ID and sends the header on every model request unless overridden. `//core/framework:agent_test` and `//core/framework:c_api_test` cover generated and overridden headers; the focused framework suite and lint tests passed 19/19, and `//core/harness_cli:harness_cli_core` built successfully.
- Description: Hue-harness model turns could fail before any routing because the framework did not attach a session ID; moving session identity into libharness fixes all hosts at once.
- Resolution or next step: Fixed in Harness `core/framework/src/wire.rs`, `agent.rs`, `core_lib.rs`, `lib.rs`, `core/harness_cli/src/session.rs`, tests, and READMEs; Harness commit follows. No open Critical or High defect remains.

## libharness v0.3.29 release pin update — 2026-12-27

### H5-06
- Severity: Info
- Category: Release / pinned-dependency update
- Status: fixed
- Evidence: Explicit user approval granted to tag and publish a minimal `libharness` `v0.3.29` release from Harness commit `e39cd42aa9b0337c08e9e1e0615616a68e9347aa` (H2-05 session-header fix), upload the GitHub release asset, and update the Hue-lights pin. `main` and annotated tag `v0.3.29` are on `origin` and `github`. Release build completed in 641.5s (7,744 actions), `bazel run --config=release --jobs=1 //:publish` published all three archives, and GitHub release `https://github.com/ChronicCmposer/harness/releases/tag/v0.3.29` contains `libharness-linux-aarch64-musl-v0.3.29.tar.gz` (16,509,468 bytes, SHA-256 `d6fbcc2486235c07d04de7ded9ac83b70577a30a26775c430552ac0e089e0f27`, matching the GitHub digest and local copy). Archive `BUILD-INFO.txt` records `GIT_TAG=v0.3.29` and `GIT_COMMIT=e39cd42aa9b0337c08e9e1e0615616a68e9347aa`; `lib/libharness.a` (52,557,720 bytes, SHA-256 `5490985f8cc4b115c6f786f9a02b74ca47fc3325f65c2ac507849832164d9335`) has 1,874 archive members, 0 `.debug_*` sections, and retains `libharness_agent_free`, `libharness_agent_new`, `libharness_agent_run_turn`, `libharness_build_info`, `libharness_config_load`, and `libharness_string_free`; `include/libharness.h` SHA-256 `cd487163c967cda519b5f4db7dbad9dc9677e0aa17308e28cf168fb6c176cf54`. Hue-lights `third_party/libharness/pin.json`, `tools/smoke/libharness_smoke_test.rs`, `AGENTS.md`, `third_party/README.md`, plan notes, and defects were updated to `v0.3.29`. Focused `bazel test //tools/smoke:libharness_smoke_test //third_party:third_party_verification //third_party:verifier_test --jobs=1 --nocache_test_results --test_output=errors` passed 89/89.
- Description: Ships the H2-05 framework session-header fix to downstream hue-harness and advances the pinned stripped libharness archive from `v0.3.28` to `v0.3.29`.
- Resolution or next step: Pin update complete; `v0.3.28` is superseded and `v0.3.29` is the current Hue-lights pin.

## Phase U1 — Pin the approved shared-session `libharness` release — 2026-12-27

No defects found. Checked `third_party/libharness/pin.json` against the immutable `v0.3.30` release recorded in Phase S9 (version `0.3.30`, tag commit `785cd28656408f4ba590107bbc2d720e41c25641`, upstream asset URL `https://github.com/ChronicCmposer/harness/releases/download/v0.3.30/libharness-linux-aarch64-musl-v0.3.30.tar.gz`, archive SHA-256 `683982b12f002efb016a117f0108f2879b277f7b610ecdf3ade6a9a3e945756f`, `lib/libharness.a` SHA-256 `4bc4448a449b372d8da497ef4a3b3ba855aaaa4a96cb14abcee7a7832d8fdab0`, `include/libharness.h` SHA-256 `6d2687a914e9a648724635d204de9d2bd5458fff4fa311b5581cef15409ece82`), unchanged generic module extension using Bazel-native download/extract with no host tools and no local source replacement, extracted external-repository hashes matching the pin, additive `libharness_session_run` declaration in the pinned header linked by `//tools/smoke:libharness_smoke_test` (3/3 tests pass: pinned version/commit, session-run symbol, null string free), extracted `lib/libharness.a` inspection (1,891 ELF members, 0 `.debug_*` sections, retained `libharness_agent_free`, `libharness_agent_new`, `libharness_agent_run_turn`, `libharness_build_info`, `libharness_config_load`, `libharness_session_run`, and `libharness_string_free`), Harness `//tools/libharness_archive:archive_test` pass, `bazel build //core/harness:harness --jobs=1` success, `bazel test //third_party:third_party_verification //third_party:verifier_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` pass 90/90, comment-free changed sources, ownership/modes (`999:992`, files `0660`), `git diff --check` clean, and synchronized run-local/repository plan copies.

## Phase U2 — Hue-harness adopts the C ABI session runner — 2026-12-27

No defects found. Checked callback lifetime and borrow rules (the host callback context is boxed and retained for the whole `libharness_session_run` call, output and line C strings stay valid until the next callback, no lock is held across callbacks, and every callback boundary contains panics), C string ownership and cleanup (all option strings are NUL-terminated temporaries, all returned config/error strings free through `libharness_string_free`, and the tool error fallback is static NUL-terminated JSON), redaction of host errors and tool output (model `apiToken` and the injected Hue application key are redacted from host errors; tool output remains redacted through `BridgeTrustConfig` before returning to the shared session; the application key is passed to the shared session redaction secret list and never printed or logged), startup ordering (config load, trust/bridge resolution, state-log path/open, authenticated seed/`Harness::start`, snapshot generation, then session), preserved state store/JSONL log/SSE listener/Hue API semantics, injected versus default I/O (`HostStreams::stdio` passes null C ABI I/O and gets process stdio/raw-mode TTY/editor/theme/signals; injected test streams pass line-read/write/is-tty/clear callbacks and capture session output in the same streams), terminal behavior, removed observer references (`src/observer.rs`, `TurnTextSink`, `HostToolLogSink`, `run_input_loop`, `execute_turn`, old host tool-log wiring and `observer_startup_test` replaced by `startup_test`), comment-free sources, ownership/modes (`999:992`, files `0660`), `git diff --check`, and synchronized run-local/repository plan copies. Verification: `bazel build //core/harness/... --jobs=1` succeeded; `bazel test //core/harness:host_test //core/harness:host_binary_test //core/harness:e2e_test //core/harness:store_test //core/harness:backend_test //core/harness:live_test //core/harness:startup_test --jobs=1 --nocache_test_results --test_output=errors` passed 7/7; `bazel test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 2/2; and `bazel run //tools:verify` succeeded with 118/118 tests passing.


## Phase U3 — Hue-harness parity regression coverage — 2026-12-27

No defects found. Checked color-role parity and plain non-TTY output with injected TTY callbacks, invalid config color startup errors, PTY terminal color capability failure through the shared clear error, shared rendering parity for Hue tool calls and responses, REPL and one-shot stats, blank-line/section transitions, and command side effects; PTY default-binary interactive coverage for raw-mode prompt indicators, multiline input, history/search, `/clear`, `/exit`, Ctrl+C cancellation notice, graceful SIGINT notice, forced-shutdown exit 130 and termios restoration, SSE shutdown cleanup, and child-process cleanup; redaction parity for split model text/reasoning deltas, tool arguments/results, model and startup errors, state-update logs, and tool-output redaction before model history; `HostStreams` injected TTY propagation and `FileStateLogger::open_with_redaction` state-log secret filtering; comment-free sources, ownership/modes (`999:992`, files `0660`), and `git diff --check`. Verification: `bazel test //core/harness:host_test //core/harness:host_binary_test //core/harness:e2e_test //core/harness:live_test //tools/... --jobs=1 --nocache_test_results --test_output=errors` passed 13/13 (the plan text `//tools:...` is not a valid Bazel target pattern, so `//tools/...` was used); `bazel test //core/harness:host_binary_test --runs_per_test=5 --jobs=1 --nocache_test_results --test_output=errors` passed 5/5; and `bazel run //tools:verify` passed 118/118.

## Phase U4 — Documentation, final audit, and completion — 2026-12-27

No defects found. Checked final documentation synchronization (`core/harness/README.md`, `third_party/README.md`, `AGENTS.md`, and both plan copies), comment-free changed Starlark/Rust/Go/C/header sources in both repositories (`//tools/lint/starlark:no_comments` and `//tools/lint/c:no_comments` passed; changed-file source scan found no comment lines), no duplicate session/UI source left in `core/harness_cli` or `core/harness` (`observer.rs`/`observer_startup_test.rs` removed; `harness_cli` has no `session.rs`/`session_lib.rs`), no `HostObserver`/`TextStreamSink`/`ToolLogSink` source references, no `WORKSPACE`, changed repository files owner:group `999:992` mode `0660` and tracked directories `0770`, no secret literals in changed source, no unrelated edits, new symbols documented, stripped Hue binary (aarch64 ELF stripped with no `.debug_*`, `.symtab`, or `.strtab` sections; `--version` reports the local unstamped build) and stripped pinned release archive (0 `.debug_*` sections; `libharness_agent_free`, `libharness_agent_new`, `libharness_agent_run_turn`, `libharness_build_info`, `libharness_config_load`, `libharness_session_run`, and `libharness_string_free` retained), and synchronized plan/defect records. Verification: Harness `bazel test //core/framework/... //core/harness_cli:all //tools/... --jobs=1 --nocache_test_results --test_output=errors` passed 48/48, `bazel build //core/framework:libharness //tools/libharness_archive/... --jobs=1` succeeded, `bazel run //tools/lint/libpython_link:check --jobs=1` reported `libpython link guard: 5 allowed target(s)`, and no libpython static-link target was environment-blocked; Hue-lights `bazel build //... --jobs=1` succeeded (229 targets), `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors` passed 118/118, and `bazel run //tools:verify --jobs=1` passed 118/118.
## Phase T1 — Event-confirmed light and group writes with advisory bridge errors — 2026-12-27

### T1-01
- Severity: Medium
- Category: Write confirmation / relative and transient state fields
- Status: deferred
- Evidence: `LightState` and `GroupedLightState` accept `dimming_delta`, `alert`, `dynamics`, and `signaling`, while cached light and grouped-light state snapshots expose only persisted fields such as `on`, `dimming`, `color`, `color_temperature`, and `mode`. `HueStoreBackend::confirm_write` compares every requested JSON field in `matches_requested`, so a literal `hue_set_light` or `hue_set_group` using only relative or transient fields can time out with `unconfirmed` even when the bridge accepted the PUT. Phase T1 covers absolute `on`, dimming, color, and color-temperature confirmation with hermetic tests; the live-bridge environment was unavailable for a bridge-specific check of transient-field events.
- Description: Confirmation matching does not translate relative deltas into expected absolute state or define completion semantics for transient commands.
- Resolution or next step: Deferred to a follow-up after the T4/T5 composite writer work: derive expected absolute brightness for `dimming_delta` from the pre-PUT cache, define confirmation semantics for `alert`, `dynamics`, and `signaling`, and add regression tests. Existing no-op and absolute-state writes are unaffected.

### T1-02
- Severity: Low
- Category: Bounded wait / injected timeout overflow
- Status: fixed
- Evidence: Review of the initial confirmation loop found that `Instant::now() + self.confirmation_timeout` could panic for an injected timeout near `Duration::MAX`. The loop now stores `Instant::now()` and compares `elapsed >= confirmation_timeout` with `saturating_sub` for the remaining sleep. `backend_test` includes `huge_confirmation_timeout_waits_for_event_without_overflow`, which confirms a write under `Duration::MAX` after a confirming SSE event and passes.
- Description: Computing a deadline by adding an arbitrary injected duration could overflow `Instant` instead of remaining bounded by elapsed time.
- Resolution or next step: Fixed in `core/harness/src/backend.rs` with the regression test above.

Verification note (not a code defect): opt-in live bridge checks for whether a no-op write emits an event and for the exact error-array envelope were environment-blocked. The repository-root `.env` is absent, and `HUE_LIVE_BRIDGE`, `HUE_LIVE_MUTATE`, `HUE_BRIDGE_CERT_SHA256`, `HUE_APPLICATION_KEY`, and `HUE_BRIDGE_HOST` are unset. Hermetic loopback tests cover no-op immediate confirmation, advisory HTTP 2xx errors with and without a confirming event, and live-GET fallback. No open Critical or High defect remains.


## Phase T2 — Cache merge safety for partial events — 2026-12-27

### T2-01
- Severity: Info
- Category: Cache merge / empty-object semantics
- Status: deferred
- Evidence: `merge_value` in `core/harness/src/state.rs` treats every incoming empty object `{}` as absent, matching `null`. `//core/harness:store_test` `event_update_with_empty_objects_preserves_cached_state_and_adds_nothing` shows `on: {}`, `dimming: {}`, `color_temperature: {}`, `color: {"xy": {}, "gamut": {}}`, and an absent `dynamics: {}` leave the cached snapshot unchanged. `event_update_replaces_arrays_and_scalars_while_merging_objects` shows arrays, including an empty array, replace the cached value while nested objects merge, and `event_update_with_null_gamut_preserves_cached_color_fields` covers the `gamut: null` reproduction. Recursion depth is bounded by the JSON nesting limit applied when seed and event bodies are parsed into `serde_json::Value`.
- Description: A future CLIP v2 field whose legitimate value is an empty object cannot be stored or cleared through an `update` event, because `{}` is interpreted as absent by the settled merge rule (design decision Q11).
- Resolution or next step: Deferred by design; revisit only if a concrete state field needs an empty object as a meaningful value, and keep the rule documented in `core/harness/README.md`.

No other defects found. Checked recursive nested-object merge and immutable `id`/`type` handling, `null` and empty-object skipping, array and scalar replacement, add/update/delete and wholesale-replacement paths, bounded recursion, comment-free Rust sources, ownership/modes (`999:992`, files `0660`), focused `//core/harness` build and tests, and synchronized plan copies. No open Critical or High defect. Phase T2 gate: passed.

## Phase T3 — Compact read output and read freshness metadata — 2026-12-27

### T3-01
- Severity: Info
- Category: Read freshness metadata / conservative timestamps
- Status: deferred
- Evidence: `HueStoreBackend::read_timestamp` reports the oldest `updated_at` across the resource types read for a result, and `hue_list_lights` applies its optional `on` filter in `core/tools/src/read_tools.rs` after the backend returns the light list. `//core/tools:read_tools_test` `list_lights_on_filter_selects_matching_lights` and `compact_rows_omit_absent_optional_fields_without_nulls` cover filtering and omission; `//core/harness:backend_test` `read_results_report_cache_or_live_source_and_snapshot_timestamp` covers `cache`/`live` source, exact `as_of`, bridge/light/group/scene reads, and live fallback; `//core/harness:store_test` `snapshots_track_last_update_time_from_the_injected_clock` covers clock-driven snapshot timestamps and `oldest_updated_at`.
- Description: For a filtered light list, `as_of` is the oldest timestamp among all cached light snapshots before filtering, and for group reads it spans all room, zone, grouped_light, and light snapshots rather than only the requested group. The timestamp can therefore be older than the returned rows (conservative, never fresher than the data), and `core/tools/README.md` and `core/harness/README.md` document this behavior.
- Resolution or next step: Deferred; if per-row or per-group timestamps become necessary, extend the read result or backend read API to carry metadata per snapshot and recompute after filtering.

No other defects found. Checked strict list schemas and rejection of `fresh_within_ms` and wrong-type/unknown arguments, compact null-free rows for lights/groups/scenes, `on` filter behavior for compact and detailed output, full-shape `detail` parity, `get_light`/`get_group` full output with metadata, injected-clock timestamp determinism in store and backend tests, cache/live source reporting, absence of secrets in new metadata and logs, comment-free changed Rust sources, ownership/modes (`999:992`, files `0660`), focused `//core/tools` and `//core/harness` build and tests, and synchronized plan copies. No open Critical or High defect. Phase T3 gate: passed.

## Phase T4 — `hue_set` declarative and batch writer — 2026-12-27

### T4-01
- Severity: Low
- Category: Error handling / rejected-value echo
- Status: fixed
- Evidence: Review of `core/harness/src/backend.rs` found resolved duplicate-target errors constructed as `duplicate target: light {id}` and `duplicate target: grouped_light {id}`, echoing a requested ID or resolved identifier. The messages now report only the target index and resource kind; `//core/harness:backend_test` `set_targets_rejects_duplicates_that_resolve_to_the_same_resource` asserts `target 2: duplicate target: light`, rejects both `light-1` and `Desk` from the message, and confirms no PUT. Tool-level duplicate selectors reject before the backend call with only the argument path.
- Description: Duplicate resolved target diagnostics could echo an input resource ID, contrary to the fail-without-echo rule.
- Resolution or next step: Fixed in `HueStoreBackend::build_plans` with a target-index prefix and no identifier echo; regression test added.

No other defects found. Checked selector resolution, candidate-listing ambiguity and unknown-name errors without requested-name echo, per-resolved-kind state validation, duration injection and conflict, duplicate rejection, grouped-versus-fan-out decisions including off membership and `on: true`, missing grouped-light fallback, sequential PUTs with one shared confirmation deadline, partial PUT failures and unconfirmed targets, per-target result fields and path reporting, bounded loops, secret and rejected-value handling, comment-free sources, ownership and modes, focused build, tests and lints, and synchronized plan copies. No open Critical or High defect. Phase T4 gate: passed.

## Phase T5 — `hue_adjust` relative brightness writer — 2026-12-27

No defects found. Checked `factor` multiplication and signed `brightness_delta` addition with round-to-nearest and 0–100 clamping, mutually exclusive adjustment validation, selector and duplicate rejection without value echo, room and zone expansion to member lights, off-light skip reporting and `include_off` behavior without `on`, confirmed-cache brightness reads, duration default 0, reuse of the sequential PUT and shared confirmation deadline pipeline, partial PUT failure and unconfirmed results, skipped result payload fields, bounded target counts, comment-free sources, ownership and modes (`999:992`, files `0660`), focused build, seven-target test/lint run, and synchronized plan copies. No open Critical or High defect. Phase T5 gate: passed.

## Phase T6 — Event-confirmed scene recall — 2026-12-27

### T6-01
- Severity: Low
- Category: Expected-state derivation / read-model serialization
- Status: fixed
- Evidence: Initial `//core/harness:backend_test` run failed four recall tests because serializing `libhue` read-model scene action states wrote `dimming.min_dim_level: null` (and would write null optional `color_temperature` and `color` fields), so expected state never matched the cached light state. `scene_action_fields` now builds expected fields from accessors (`on`, `brightness`, `mirek`, `xy`) without null optional fields; `//core/harness:backend_test`, `//core/harness:e2e_test`, `//core/tools:mutation_tools_test`, and `//core/tools:read_tools_test` pass.
- Description: The scene recall expected-state derivation initially used the read models' derived serialization, whose absent optional fields serialize as JSON nulls instead of being omitted, preventing confirmation matching.
- Resolution or next step: Fixed during implementation in `core/harness/src/backend.rs` by explicitly constructing expected wire-state objects from scene action accessors and recall `dimming` brightness.

No other defects found. Checked expected member-light state from scene `on`, `dimming`, `color_temperature`, and `color` actions plus recall `dimming` override, non-light action skipping, deterministic light ordering, member lookup, immediate confirmation of matching cached members, partial confirmation, shared confirmation deadline and overflow-safe remaining time, disconnected live-GET fallback with per-light errors, scene lookup and not-found behavior, `hue_recall_scene` argument compatibility, success and failure envelope shapes, advisory diagnostics and rejected-value absence, comment-free sources, ownership and modes (`999:992`, files `0660`), focused build, five-target test/lint run, affected read-tools test, and synchronized plan copies. No open Critical or High defect. Phase T6 gate: passed.

## Phase T7 — Per-tool-call metrics JSONL — 2026-12-27

No defects found. Checked append-only `tool-metrics.jsonl` resolution beside the state-update log and create-append-open behavior; one flushed record per tool call in call order with exact fields `tool`, `target_count`, `put_count`, `accept_ms`, `event_ms`, `total_ms`, and `outcome`; known-tool mapping and `unknown` for unrecognized names; injected-clock determinism for single writes, composite writes, skipped adjust targets, scene recalls, cache reads, and live-fetch reads; PUT and target counts, zero phases for reads and skipped targets, validation and unknown-tool outcomes, and bounded `u64` conversion; secret and rejected-value absence from records and warnings; open failure warning without startup failure, write failure warning without changing the tool result, and redacted host warnings; file append after existing content; comment-free sources; ownership and modes (`999:992`, files `0660`); focused build and six-target test/lint run (`6/6`); full `//tools:verify` run; and synchronized plan copies. No open Critical or High defect. Phase T7 gate: passed.

## Phase T8 — Documentation, final audit, and completion — 2026-12-27

### T8-01
- Severity: Low
- Category: Repository hygiene / file ownership and modes
- Status: fixed
- Evidence: Final audit of the changed paths since plan commit `ba99134` found ten tracked files at mode `0600` and worktree directories at mode `0700` instead of the required `0660` and `0770` (`core/harness/BUILD.bazel`, `core/harness/src/actions.rs`, `core/harness/src/harness.rs`, `core/harness/src/lib.rs`, `core/harness/src/host/mod.rs`, `core/harness/src/host/state_path.rs`, `core/libhue/README.md`, `core/libhue/src/error.rs`, `core/libhue/src/mutations.rs`, `core/libhue/tests/mutation_test.rs`). After normalizing repository files to `0660` and directories to `0770` under owner:group `999:992`, the worktree reports 440 files at `0660` and 131 directories at `0770`, with every changed tracked path at `999:992 0660`.
- Description: Changed files and worktree directories did not consistently match the repository rule (`999:992`, directories `0770`, files `0660`).
- Resolution or next step: Fixed by applying `chmod 0660` to repository files and `chmod 0770` to repository directories; no content changed and no regression test applies to filesystem metadata.

### T8-02
- Severity: Low
- Category: Documentation / known limitations completeness
- Status: fixed
- Evidence: Final documentation review found that `core/harness/README.md` and `core/tools/README.md` documented the implemented contracts but their known-limitations coverage omitted the deferred confirmation, empty-object merge, and conservative `as_of` limitations recorded as T1-01, T2-01, and T3-01. Both READMEs now list those limitations, including the literal-writer `dimming_delta`/`alert`/`signaling` confirmation caveat, ignored `dynamics`, empty-object merge semantics, conservative read timestamps, and the fixed 1-second confirmation deadline. `bazel build //... --jobs=1`, the 118-test full suite with `--nocache_test_results`, and `bazel run //tools:verify` all pass.
- Description: Final user-facing documentation did not consolidate the known behavioral limitations from earlier phases.
- Resolution or next step: Fixed in `core/harness/README.md` Known limitations and a new `core/tools/README.md` Known limitations section; plan copies synchronized.

No other defects found. Checked all changed files for comments in Starlark, Rust, Go, C, and header sources (comment lints pass), absence of `WORKSPACE`, no secret literals, no unrelated edits, synchronized package READMEs and plan copies, ownership/modes (`999:992`, directories `0770`, files `0660`), final `bazel build //... --jobs=1`, `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors` (118/118), and `bazel run //tools:verify`; opt-in live tests are environment-blocked (`.env` absent and all `HUE_LIVE_*` and trust variables unset). No open Critical or High defect. Phase T8 gate: passed.

## T1-01 follow-up — 2026-12-27

### T1-01
- Severity: Medium
- Category: Write confirmation / relative and transient state fields
- Status: fixed
- Evidence: Added seven hermetic `//core/harness:backend_test` regressions that failed before the fix: derived `dimming_delta` `up` and clamped `down`, `stop` without a brightness event, transient-only `alert`/`dynamics`/`signaling`, `set_group` derived delta, and light and grouped composite `set_targets` derived deltas. All seven pass after the fix, along with the full `backend_test`, `store_test`, `e2e_test`, `read_tools_test`, and `mutation_tools_test` targets.
- Description: Literal light and group writes and composite writes that requested relative `dimming_delta` or transient `alert`/`signaling` fields timed out as `unconfirmed` even when the bridge accepted the PUT, because confirmation matched only persisted cached state.
- Resolution or next step: Fixed in `core/harness/src/backend.rs`. Confirmation fields now omit transient `alert`, `dynamics`, and `signaling`; `dimming_delta` with action `up` or `down` and an explicit `brightness_delta` is converted to expected absolute `dimming.brightness` from the pre-write cached brightness, clamped to 0–100; `stop` and omitted `brightness_delta` are treated as transient. A write whose remaining confirmation fields are empty confirms once the PUT is accepted and the resource exists in the cache. README and plan known-limitations notes updated.

## Phase F1 — Write outcome taxonomy and explicit write state — 2026-12-27

### F1-01
- Severity: Medium
- Category: Metrics / injected clock consumption
- Status: fixed
- Evidence: Adding a separate `store.now_timestamp()` call for `written_at` consumed an extra `SequenceClock` tick in `//core/harness:backend_test`, shifting `accept_ms`, `event_ms`, and `total_ms` expectations and leaving skipped `hue_adjust` total time at `0` instead of `300`. `set_light`, `set_group`, and `execute_plans` now read the injected clock once for the accept timestamp and reuse `format_timestamp` for `written_at`; skipped-only plans do not read the clock. `tool_metrics_records_single_write_phases_from_injected_clock`, `tool_metrics_records_composite_target_and_put_counts`, and `tool_metrics_records_skipped_adjust_target_without_put` pass.
- Description: The first implementation consumed an additional clock sample for `written_at`, making phase timings non-deterministic against the existing ordered clock fixtures.
- Resolution or next step: Fixed by reusing the accept clock read for `written_at` and skipping the clock read when no PUT is issued; existing metrics regressions pass.

### F1-02
- Severity: Low
- Category: Result reporting / grouped target error path
- Status: fixed
- Evidence: Review found the grouped-write PUT error branch of `execute_plans` discarded the `affected_light_ids` and `skipped_light_ids` computed by `build_plans`, returning empty arrays for a rejected grouped-light write. The branch now carries both lists; `bazel build //core/... --jobs=1` and `//core/harness:backend_test` plus `//core/tools:mutation_tools_test` pass.
- Description: Rejected grouped-light writes omitted the member light IDs that the success path reports.
- Resolution or next step: Fixed by moving the computed member lists into the error result alongside the other state fields.

No other defects found. Checked write status and reason mapping, accepted-unverified `ok: true` behavior, PUT rejection and transport error envelopes, pre/expected/post state capture and changed-field calculation, grouped member affected/skipped IDs, harness-clock `written_at`, `request_id` validation and echo without rejected-value echo, recall per-light status/reason, secret handling, comment-free sources, ownership and modes (`999:992`, files `0660`), focused build and seven-target test/lint run. Review identified F1-01 and F1-02, both fixed; no open Critical or High defect. Phase F1 gate: passed.

## Phase F2 — Built-in verification switch and poll observations — 2026-12-27

### F2-01
- Severity: Medium
- Category: Confirmation timing / verification window scaling
- Status: fixed
- Evidence: The first F2 implementation applied `duration + 1000` margin even when the write duration was zero, so an injected 700 ms confirmation window became 1000 ms and `set_targets_shares_one_confirmation_deadline_across_targets` observed a late second event as verified instead of returned `unverified`. `Verification::max_ms` now uses the base window unchanged when duration is zero and scales only for nonzero duration; the shared-deadline test passes.
- Description: Duration scaling enlarged explicit and base confirmation windows for zero-duration writes.
- Resolution or next step: Fixed in `core/tools/src/backend.rs`; `//core/harness:backend_test` passes.

### F2-02
- Severity: Medium
- Category: Schema scope / recall tool contract
- Status: fixed
- Evidence: Adding `verify` to the shared mutation argument schema also exposed it on `hue_recall_scene`, which F2 did not change and which has no backend verification-window parameter. `mutation_schemas_require_id_and_payload_object` and the recall schema test exposed the extra property. The shared builder now takes `supports_verify`; only `hue_set_light` and `hue_set_group` include `verify`.
- Description: `verify` leaked into the recall tool schema through a shared helper.
- Resolution or next step: Fixed in `core/tools/src/schema.rs`; mutation tool schema tests pass.

No other defects found. Checked `verify` parsing for defaults, boolean disable, custom bounds, invalid values, duration scaling across `set_light`, `set_group`, `hue_set`, and `hue_adjust`; poll attempts and `confirmed_at` payloads; disabled write behavior; shared confirmation deadlines; injected sleeper seam; comment-free sources; ownership and modes (`999:992`, files `0660`); focused builds and tests. Review identified F2-01 and F2-02, both fixed; no open Critical or High defect. Phase F2 gate: passed.

## Phase F3 — Advancing read timestamps and per-resource freshness — 2026-12-27

### F3-01
- Severity: Low
- Category: Harness freshness helper / test seam
- Status: fixed
- Evidence: The first F3 freshness helper wrapped `store.select` in `unwrap_or_default`, but `Store::select` returns its closure value directly; the build failed with `no method named unwrap_or_default found for Vec`. Removing the erroneous unwrap compiled cleanly and `//core/harness:backend_test` passes the new advancing-`as_of` and mixed-age freshness tests.
- Description: Misread the `Store::select` return shape while adding per-resource freshness calculation.
- Resolution or next step: Fixed in `core/harness/src/backend.rs`; build and focused tests pass.

No other defects found. Checked grouped read `as_of` advancing after SSE grouped-light changes, per-resource `source`/`as_of`/`stale` on compact and detail rows and single resource reads, mixed-age stale flags, tool payload annotation for lights at least, read errors without freshness metadata, tool metrics clock unchanged, comment-free sources, ownership and modes (`999:992`, files `0660`), focused builds and tests. Review found F3-01, fixed; no open Critical or High defect. Phase F3 gate: passed.

## Phase F4 — Freshness controls on single-resource reads — 2026-12-27

### F4-01
- Severity: Medium
- Category: Argument validation / shared id helper
- Status: fixed
- Evidence: `get_read_tools_forward_freshness_controls_and_reject_unknown_ones` failed with `unknown argument: fresh` because the new `fresh` and `max_age_ms` fields were rejected by `required_id`, which only allows `id`. `get_light` and `get_group` now validate with `id_field(map)` after their own allowed-field check; `//core/tools:read_tools_test` passes the forwarding and rejection cases.
- Description: The shared `required_id` helper's strict field allowlist rejected the new freshness controls.
- Resolution or next step: Fixed in `core/tools/src/read_tools.rs`; focused read tool tests pass.

No other defects found. Checked `fresh` and `max_age_ms` parsing and rejection (`fresh_within_ms` still rejected), schema bounds, young-cache serving, forced/expired live light reads, forced/expired live group refreshes, live source and per-resource freshness reporting, unchanged default read behavior and metrics clock, comment-free sources, ownership and modes (`999:992`, files `0660`), focused builds and tests. Review found F4-01, fixed; no open Critical or High defect. Phase F4 gate: passed.

## Phase F5 — Transition state, color mode, and documented asymmetry — 2026-12-27

### F5-01
- Severity: Low
- Category: Compiler warnings / dead helpers after freshness controls
- Status: fixed
- Evidence: After F4 moved `hue_get_light`/`hue_get_group` to `id_field(map)`, `core/tools:tools` emitted warnings for unused `required_id` and, after the schema swap, unused `id_arguments_schema`. Both helpers were removed; the build is warning-free and focused tests pass.
- Description: Freshness-control changes left obsolete argument helpers behind.
- Resolution or next step: Removed the unused helpers in `core/tools/src/arguments.rs` and `core/tools/src/schema.rs`.

No other defects found. Checked optional read `dynamics` deserialization on light and grouped-light resources, compact row `min_dim_level`/`color_mode`/`dynamics`, `color_mode` derivation with invalid mirek, absent fields omitted without nulls, detail read dynamics passthrough, grouped-vs-member asymmetry documentation in tool descriptions and READMEs, no invented transition timestamps or targets, comment-free sources, ownership and modes (`999:992`, files `0660`), focused builds and tests including libhue. Review found F5-01, fixed; no open Critical or High defect. Phase F5 gate: passed.

## Phase F6 — Documentation, final audit, and completion — 2026-12-27

### F6-01
- Severity: Low
- Category: Documentation drift
- Status: fixed
- Evidence: Final audit found `core/harness/README.md` still described `as_of` as the oldest snapshot timestamp and listed only the old read methods; `core/tools/README.md` tool table omitted `fresh`/`max_age_ms`/`ids` arguments and the compact `min_dim_level`/`color_mode`/`dynamics` fields; `core/libhue/README.md` lacked the read `dynamics` and derived `color_mode` note. All three were updated to match the implemented schemas and payloads.
- Description: Package READMEs lagged behind the applied schema, freshness, and transition-field changes.
- Resolution or next step: Updated `core/tools/README.md`, `core/harness/README.md`, and `core/libhue/README.md`; final verification passed.

No other defects found. Final audit checked comment-free changed sources, no `WORKSPACE`, no secret literals, ownership `999:992`, directories `0770`, files `0660`, and no unrelated edits. `bazel build //... --jobs=1` succeeded, `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors` passed 124/124 tests, and `bazel run //tools:verify --jobs=1` passed. No open Critical or High defects. Plan complete; local commit only, no push, tag, publish, or deploy.

## Phase F4 follow-up — Transition timing derivation and stale alignment — 2026-12-27

### F4-02
- Severity: High
- Category: Spec gap / read transition model
- Status: fixed
- Evidence: Final spec audit found F4.3/F4.6 required `started_at`/`ends_at`/`remaining_ms` derived from the injected clock and observed writes when the bridge does not supply them, but the implementation only exposed raw bridge `dynamics` and the READMEs declared those fields absent. F3.2 defined `stale` as cached-while-disconnected or older than supplied `max_age_ms`, while the implementation and README defined it only as older than the newest row in the same result. New hermetic tests `write_transition_timing_is_derived_from_injected_clock_and_reads_surface_it`, `write_transition_timing_expires_from_injected_clock`, and `grouped_write_transition_timing_surfaces_on_group_and_affected_member_lights` cover derived timing on observed writes, reads, compact/detail/group rows, member-light propagation, expiry, and clearing; `//core/tools:read_tools_test` and `//core/harness:backend_test` pass.
- Description: Missing transition timing derivation and incomplete `stale` semantics left the implemented surface narrower than the plan spec.
- Resolution or next step: Added `TransitionTiming` to `hue_tools`, per-resource transitions to `HueReadResult`, observed-write recording in `HueStoreBackend` for light/grouped/composite/scene writes, tools-layer attachment to compact and detailed `dynamics`, F3.2 `stale` conditions in `build_freshness`, and README updates. Follow-up focused/full verification passed.

### F4-03
- Severity: Low
- Category: Test isolation / injected clock call count
- Status: fixed
- Evidence: `tool_metrics_records_live_read_total_time_without_write_counts` failed with `elapsed_ms` 0 instead of 400 after the first implementation called `store.now()` unconditionally in `collect_transitions` even when no transition was recorded, consuming a `SequenceClock` entry. Skipping the clock read when the transition map is empty restored the existing clock-consumption contract and the test passes.
- Description: Eager clock reads on read paths changed deterministic clock-call sequencing for unrelated metrics tests.
- Resolution or next step: `collect_transitions` returns immediately when the transition map is empty; focused and full tests pass.

No other defects found. Checked derived timing for single light, grouped, fan-out, and scene writes; active/expired/cleared transitions; compact, detailed, group, and member-light read surfaces; `stale` cutoff/disconnected/mixed-age conditions; README alignment; comment-free sources; ownership and modes (`999:992`, files `0660`); focused tests and full verification. Review found F4-02 and F4-03, fixed; no open Critical or High defect.

## Phase U1 — Pin libharness v0.3.31 in hue-lights — 2026-12-27

### U1-01
- Severity: High
- Category: Release / provenance dependency
- Status: blocked
- Evidence: Stage 06 handoff from Phase S5 records S5.2-S5.4 as not run and lists no `v0.3.31` archive SHA-256, `lib/libharness.a` SHA-256, `include/libharness.h` SHA-256, tag commit, asset URL, or publication time. Re-checked on 2026-12-27: `/root/dev/harness` HEAD is `6f805f8` on `main`, `git ls-remote origin` and `git ls-remote github` report `main` at `a3464cdfbb3b6db5e3a8a9584a2bc4d72a8e5625` and tag `v0.3.31` at tag object `ca5c4e9e728dd773f2463f5b702847729ca8e3a3` pointing to `a3464cd` (before the S1-S3 build_info commits `52754d2`, `656460f`, `29353ea`); no `refs/tags/v0.3.32` exists; `gh release list --limit 5` shows `v0.3.30` as latest release with no `v0.3.31` release; the only local `/root/Downloads/libharness-linux-aarch64-musl-v0.3.31.tar.gz` (SHA-256 `2d49e942382a3965ee1c8f43fe124f15afdd2b0ecde9fdc2e84402ef63a4c7ab`) carries `BUILD-INFO.txt` `GIT_COMMIT=a3464cdfbb3b6db5e3a8a9584a2bc4d72a8e5625`, so it predates the build_info changes and was not produced by a stamped Phase S5 release. `third_party/libharness/pin.json` is still `0.3.30` with SHA-256 `683982b1...`.
- Description: Phase U1.1 requires the exact `v0.3.31` tag commit, asset URL, archive SHA-256, binary SHA-256, and header SHA-256 recorded by Phase S5. None of those build_info values exist because Phase S5 stopped at its precondition check, and the tag-prompt rule forbids inventing values or reusing `v0.3.30` values.
- Resolution or next step: Stopped at U1.1 with no pin, doc, smoke, source, or build changes and no verification run. Complete Phase S4, resolve `S5-01`/`S5-02`, publish a stamped `libharness` release (likely `v0.3.32` after user approval) with recorded provenance, then re-run Phase U1 against those recorded values.

### U1-02
- Severity: High
- Category: Process / phase dependency
- Status: blocked
- Evidence: Phase U1 declares `Depends on: Phase S5`. In `/root/dev/harness`, commit `6f805f8` is the S5 blocked-defect log commit; Phase S4 checkboxes remain unchecked in both synchronized hue-lights plan copies; `S5-01` and `S5-02` are open/blocked High defects; both remotes lag local `main`. The stage-06 plan gate requires no open Critical or High defect before the next phase.
- Description: The upstream release phase gate is blocked, so Phase U1 cannot consume a release pin and Phase U2 must not start.
- Resolution or next step: Keep Phase U1 blocked and do not start Phase U2 until Phase S4 and Phase S5 pass and the pinned release provenance is recorded.

## Phase U2 — hue-harness build_info wiring — 2026-12-27

### U2-01
- Severity: High
- Category: ABI / pinned dependency
- Status: blocked
- Evidence: `third_party/libharness/pin.json` still pins version `0.3.30` (archive SHA-256 `683982b12f002efb016a117f0108f2879b277f7b610ecdf3ade6a9a3e945756f`, binary SHA-256 `4bc4448a449b372d8da497ef4a3b3ba855aaaa4a96cb14abcee7a7832d8fdab0`, header SHA-256 `6d2687a914e9a648724635d204de9d2bd5458fff4fa311b5581cef15409ece82`). The extracted pinned header at `/cache/bazel/_bazel_root/236dec49cbd7e02297053faf8369eef5/external/+libharness+libharness/include/libharness.h` matches that header SHA-256; its `libharness_session_options` has no `build_info_json` or `config_path` field and it declares no `libharness_config_resolve_path`. The extracted pinned `lib/libharness.a` matches the pinned binary SHA-256; it contains zero occurrences of `config_resolve_path` and zero occurrences of the shared `Return build and configuration information` tool description, so the pinned framework does not auto-register `build_info` either. Re-checked 2026-12-27T19:52Z: `/root/dev/harness` HEAD `6f805f8`, `origin/main` and `github/main` at `a3464cdfbb3b6db5e3a8a9584a2bc4d72a8e5625`, tag `v0.3.31` at `ca5c4e9e728dd773f2463f5b702847729ca8e3a3` pointing to `a3464cd` (before the build_info commits `52754d2`, `656460f`, `29353ea`), no `refs/tags/v0.3.32`, and `gh release list --limit 5` shows `v0.3.30` as the latest release with no `v0.3.31` release.
- Description: Phase U2.1 requires declaring and calling `libharness_config_resolve_path` and passing `build_info_json` and `config_path` through `libharness_session_options`; Phase U2.2 requires the shared `build_info` tool to appear in session tool definitions and return the documented payload. None of those ABI elements exist in the pinned `v0.3.30` archive, so the phase cannot compile or pass its tests without a new pin.
- Resolution or next step: Stopped at U2.1 without modifying `core/harness/src/host/ffi.rs`, `core/harness/src/host/mod.rs`, its tests, or `core/harness/README.md`, and without running the U2 verification set. Complete Phase S4, resolve `S5-01`/`S5-02`, publish a stamped `libharness` release (likely `v0.3.32` after user approval) with recorded provenance, complete Phase U1 to pin it, then re-run Phase U2.

### U2-02
- Severity: High
- Category: Process / phase dependency
- Status: blocked
- Evidence: Phase U2 declares `Depends on: Phase U1`. Phase U1 is blocked with open High defects `U1-01` (missing `v0.3.31` build_info release provenance) and `U1-02` (upstream phase dependency). In both synchronized plan copies (`/root/dev/hue-lights/.ralph/20261227T193017Z-libharness-build-info/implementation-plan.md` and `/root/dev/hue-lights/docs/plans/2026-12-27-libharness-build-info.md`), frontmatter is `status: blocked` and `phase: 6`, all U1 checkboxes are unchecked, all S4 and S5.2-S5.4 checkboxes are unchecked, and `S5-01`, `S5-02`, `U1-01`, and `U1-02` are all open/blocked. `third_party/libharness/pin.json` is unchanged at `0.3.30`; `git show --stat c8def4a` confirms Phase U1 committed only the defect log and plan record.
- Description: The prerequisite Phase U1 gate is blocked, and the plan's phase protocol states that open Critical or High defects block the next phase.
- Resolution or next step: Kept Phase U2 blocked and did not start Phase U3. Unblock in order: complete Phase S4, resolve Phase S5 and publish the build_info release, pass Phase U1 to pin it, then run Phase U2.

## Phase U3 — Hue-lights final verification and defect audit — 2026-12-27

### U3-01
- Severity: High
- Category: Process / phase dependency
- Status: blocked
- Evidence: Phase U3 declares `Depends on: Phase U2`. Phase U2 is blocked with open High defects `U2-01` (pinned libharness `0.3.30` lacks `libharness_config_resolve_path`, the `build_info_json`/`config_path` fields, and the `build_info` tool) and `U2-02` (upstream phase dependency). `git diff --name-only 831309f..HEAD` lists only `docs/plans/2026-12-27-libharness-build-info.md` and `docs/defects/2026-12-26-hue-lights.md`; `third_party/libharness/pin.json` is still `0.3.30` and `core/harness/src/host/ffi.rs` and `core/harness/src/host/mod.rs` are unchanged. The U3.1 gate ran on that unchanged baseline: `bazel build //... --jobs=1` succeeded (`Build completed successfully, 8 total actions`), `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors` reported `Executed 124 out of 124 tests: 124 tests pass.`, and `bazel run //tools:verify --jobs=1` passed. Both synchronized plan copies are identical; frontmatter `phase: 8`, `status: blocked`; U3.2 remains incomplete because open High defects remain.
- Description: Phase U3's final verification and defect audit cannot certify the plan's hue-lights build_info changes because Phase U1 (pin `v0.3.31`) and Phase U2 (`hue-harness` build_info wiring) never landed; the green gate result covers only the pre-existing baseline, and the plan's phase protocol states that open Critical or High defects block the next phase.
- Resolution or next step: Kept Phase U3 blocked and did not run Phase U4. Unblock in order: complete Phase S4, resolve Phase S5 and publish a stamped build_info libharness release, pass Phase U1 to pin it, pass Phase U2 to wire `hue-harness`, then re-run Phase U3 against the landed changes and cut `v0.1.2` in Phase U4.
## Phase U4 — hue-lights v0.1.2 release — 2026-12-27

### U4-01
- Severity: High
- Category: Process / phase dependency
- Status: blocked
- Evidence: Phase U4 declares `Depends on: Phase U3`. Phase U3 is blocked with open High defect `U3-01`, and `U2-01`, `U2-02`, `U1-01`, `U1-02`, `S5-01`, and `S5-02` are also open/blocked High defects. In both synchronized plan copies frontmatter is `status: blocked` and U3.2 remains unchecked, while U3.3 committed only the blocked-outcome record (`192c6ea`). The phase protocol states that open Critical or High defects block the next phase.
- Description: The prerequisite Phase U3 verification and defect-audit gate is blocked, so Phase U4 cannot treat the tree as a verified release candidate.
- Resolution or next step: Kept Phase U4 blocked and did not run the release workflow. Unblock in order: complete Phase S4, resolve `S5-01`/`S5-02` and publish a stamped build_info libharness release, pass Phase U1 to pin it, pass Phase U2 to wire `hue-harness`, re-run Phase U3, then run Phase U4.

### U4-02
- Severity: High
- Category: Release / precondition
- Status: blocked
- Evidence: Precondition check on 2026-12-27T19:59Z: `git status --porcelain --branch` reported `## main...origin/main [ahead 7]` (clean tree) at HEAD `192c6ea41fe5c30eeaa402d474f2e75bff39cd2d`. `git ls-remote origin refs/heads/main` and `git ls-remote github refs/heads/main` both report `831309fba01f2a571b68f3fcfb54b69a80024002`, so both remotes lag local `main` by 7 commits (the S5/U1/U2/U3 blocked-outcome commits) and are not synced at HEAD. `third_party/libharness/pin.json` is still version `0.3.30`, and `git diff --name-only 831309f..HEAD` lists only `docs/plans/2026-12-27-libharness-build-info.md` and `docs/defects/2026-12-26-hue-lights.md`; no U1 pin update and no U2 `hue-harness` build_info wiring exist. No local or remote `refs/tags/v0.1.2` exists (local tags are `v0.1.0`, `v0.1.1`), and `/root/Downloads` holds only `hue-lights-linux-aarch64-musl-v0.1.0.tar.gz` and `hue-lights-linux-aarch64-musl-v0.1.1.tar.gz`.
- Description: The U4.1 release preconditions fail on the remote-sync requirement, and the plan's hue-lights build_info change never landed, so cutting v0.1.2 now would ship a release that contains the plan's blocked-record docs without the pin/wiring changes the release is meant to carry.
- Resolution or next step: Stopped at U4.1 without running `bazel run //:bump_version -- patch`, the release build, `//:publish`, or any commit, push, tag, publish, or GitHub upload, and without recording release provenance. Complete the upstream phases and re-run Phase U3, sync `main` at HEAD on `github` and `origin`, then run U4.2-U4.3.


## Phase U1 — Pin libharness v0.3.32 in hue-lights — 2026-12-27

### U1-03
- Severity: Info
- Category: Pin / provenance
- Status: fixed
- Evidence: Phase S5 published `libharness` `v0.3.32` at tag commit `406137bbe2a8944de47aa29e9aacb688d24f0a10` with asset `https://github.com/ChronicCmposer/harness/releases/download/v0.3.32/libharness-linux-aarch64-musl-v0.3.32.tar.gz` (17,015,699 bytes, SHA-256 `d3dbc5591e9072780050609079dc4d99a0863dd6fbf54819794a0a1e46432aaf`, GitHub asset digest matching). Updated `third_party/libharness/pin.json` to version `0.3.32`, that asset URL/name, and archive/binary/header SHA-256 `d3dbc5591e9072780050609079dc4d99a0863dd6fbf54819794a0a1e46432aaf`, `3350c0bb640db45c9b4a06a6a57c811406715c9ed62775d2d1c8ab5188c8bbe3`, and `c9a64ec829382fb8da9b2ac50a622fcd50876b1bb899ec27b7f0a18ff6b8de36`. Updated `third_party/README.md`, `AGENTS.md`, and `tools/smoke/libharness_smoke_test.rs` (version `0.3.32`, commit `406137bbe2a8944de47aa29e9aacb688d24f0a10`, link check for `libharness_config_resolve_path`). Verified `bazel build --workspace_status_command=/bin/true //third_party/workspace-tools:workspace_status --jobs=1`; `bazel test //third_party:third_party_verification //third_party:verifier_test //third_party:pin_overlay_test //tools/smoke:libharness_smoke_test --jobs=1 --nocache_test_results --test_output=errors` passed 91/91; `bazel build //core/harness:harness --jobs=1` succeeded; comment lints passed 2/2. Bazel fetched the new archive through the unchanged Bazel-native module extension and verified all pinned hashes; the pinned header contains `build_info_json`, `config_path`, and `libharness_config_resolve_path`, and the pinned archive `lib/libharness.a` contains `config_resolve_path` and the shared `build_info` description.
- Description: Historical `U1-01` and `U1-02` blocked pinning because no `v0.3.31` build_info release existed; Phase S5 published the user-approved `v0.3.32` release.
- Resolution or next step: Pinned `v0.3.32` and updated all pin documentation and smoke checks; `U1-01`/`U1-02` resolved by the new release. No open Critical or High defect from Phase U1.


## Phase U2 — hue-harness build_info wiring — 2026-12-27

### U2-03
- Severity: Info
- Category: ABI / pinned dependency
- Status: fixed
- Evidence: With `libharness` `v0.3.32` pinned by Phase U1, added the trailing `build_info_json` and `config_path` fields to `LibharnessSessionOptions` and the `libharness_session_run` options in `core/harness/src/host/ffi.rs`, declared and called `libharness_config_resolve_path("hue-lights", <explicit --config or null>)`, and added `resolve_config_path` returning the resolved path or a structured non-secret error. In `core/harness/src/host/mod.rs`, the host resolves the config path after `libharness_config_load` and before trust validation, reports resolve failures as redacted `startup failed:` errors, passes `build_info_json` as `{"version", "commit"}` from the stamped `VERSION`/`COMMIT`, and passes the resolved path as `config_path`. Added `one_shot_build_info_tool_definition_and_explicit_config_path` in `host_test` (shared description, empty object parameters, explicit `configPath`, nested `libharness`, host version/commit, no secret in tool definitions or results), `build_info_reports_resolved_default_config_path` in `e2e_test` (real binary, temporary `XDG_CONFIG_HOME`, default `configPath`), and updated the tool-count assertions in both tests to 12. Updated `core/harness/README.md`. Verified `bazel build //core/harness/... --jobs=1` and `bazel test //core/harness:host_test //core/harness:host_binary_test //core/harness:e2e_test //core/harness:startup_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` (6/6 pass).
- Description: Historical `U2-01` (pinned `0.3.30` lacked the new ABI) and `U2-02` (blocked Phase U1) prevented the hue-harness wiring.
- Resolution or next step: Wired the pinned `v0.3.32` ABI and verified the shared `build_info` tool and config path; `U2-01`/`U2-02` resolved by the new pin. No open Critical or High defect from Phase U2.


## Phase U3 — Hue-lights final verification and defect audit — 2026-12-27

### U3-02
- Severity: Info
- Category: Verification / phase dependency
- Status: fixed
- Evidence: After Phases U1–U2 landed on `libharness` `v0.3.32` (`aa348a0`, `65b24ba`), the U3.1 gate passed: `bazel build //... --jobs=1` built 252 targets successfully; `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors` passed 124/124; `bazel run //tools:verify --jobs=1` passed 124/124. The U3.2 audit of `831309f..HEAD` lists 11 changed paths (`AGENTS.md`, `core/harness/README.md`, `core/harness/src/host/ffi.rs`, `core/harness/src/host/mod.rs`, `core/harness/tests/e2e_test.rs`, `core/harness/tests/host_test.rs`, `docs/defects/2026-12-26-hue-lights.md`, `docs/plans/2026-12-27-libharness-build-info.md`, `third_party/README.md`, `third_party/libharness/pin.json`, `tools/smoke/libharness_smoke_test.rs`), all owner `999:992` mode `0660`, `git diff --check` clean, comment lints passing, run-local and repository plan copies identical, no unrelated edits, and no open Critical or High defect from the resumed S4/U1/U2 phases.
- Description: Historical `U3-01` recorded that the U3 gate ran on the unchanged pre-build_info baseline because Phases U1 and U2 were blocked.
- Resolution or next step: Re-ran the full gate and audit against the actual landed `v0.3.32` pin and hue-harness wiring; `U3-01` resolved. No open Critical or High defect from Phase U3.


## Phase U4 — hue-lights v0.1.2 release — 2026-12-27

### U4-03
- Severity: Info
- Category: Release / provenance
- Status: fixed
- Evidence: U4.1 confirmed a clean tree at `4da8d138c5fa9b51b33901c2632716d8a15d942b`, synced `main` to both `origin` and `github`, and bumped via `bazel run //:bump_version -- patch` (`bumping v0.1.1 -> v0.1.2 (patch)`, annotated tag `v0.1.2` at `4da8d13`, pushed to both remotes). Bootstrapped `bazel build --workspace_status_command=/bin/true //third_party/workspace-tools:workspace_status --jobs=1`, ran `bazel build --config=release --jobs=1 //:hue_lights_linux_aarch64_musl` (success), and ran `bazel run --config=release --jobs=1 //:publish`, producing `/root/Downloads/hue-lights-linux-aarch64-musl-v0.1.2.tar.gz` (11,246,378 bytes, SHA-256 `55de4c94b5c970be1064326185462d1cad386fa23e0d754b741e2c78d1876fd3`). Archive members are `BUILD-INFO.txt`, `README.md`, `bin/hue-harness`; `BUILD-INFO.txt` records `GIT_TAG=v0.1.2` and `GIT_COMMIT=4da8d138c5fa9b51b33901c2632716d8a15d942b`. Recorded the tag, commit, archive path, and SHA-256 in `AGENTS.md`; archived the release locally without uploading it to GitHub.
- Description: Historical `U4-01` and `U4-02` blocked the release because Phase U3 was blocked and the remotes were not synced at HEAD.
- Resolution or next step: Ran the approved hue-lights release workflow after Phases U1–U3 passed; `U4-01`/`U4-02` resolved. No open Critical or High defect remains and the plan is complete.

## Phase S1 — Delta record model, store emission, and replay tests — 2026-12-28

No defects found.
Checked: Phase S1 diff (`core/harness/src/actions.rs`, `core/harness/src/harness.rs`, `core/harness/src/state_log.rs`, `core/harness/src/store.rs`, `core/harness/tests/store_test.rs`) against the code-review layers and loaded philosophy, envelope/delta contract, secret redaction, deterministic ordering, no-op skip and per-session sequence, replay reset and state equality, comment-free sources, ownership/modes `999:992`/`0660`, and clean `git diff --check`; `bazel build //core/harness:harness_lib //core/harness:store_test --jobs=1` passed and `bazel test //core/harness:store_test //core/harness:backend_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 4/4; no open Critical or High defect.

## Phase S2 — Host integration, end-to-end coverage, and documentation — 2026-12-28

No defects found.
Checked: Phase S2 diff (`core/harness/tests/host_test.rs`, `core/harness/tests/host_binary_test.rs`, `core/harness/tests/e2e_test.rs`, `core/harness/README.md`) against the code-review layers and loaded philosophy, record envelope and delta assertions (string `action`, no `changed`/`before`/`after`/`effects` or action payloads, sequence starting at 1 with `session_started`, contiguous emitted-record sequences, non-empty deltas, seed/event/fetch deltas), REPL and one-shot `session_started`-before-seed ordering, startup failure on state-log open and marker write failure (`/dev/full` symlink), secret-free log assertions, README contract accuracy, comment-free sources, ownership/modes `999:992`/`0660`, and clean `git diff --check`; `bazel build //core/harness/... --jobs=1` passed and `bazel test //core/harness:store_test //core/harness:host_test //core/harness:host_binary_test //core/harness:e2e_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 6/6; no open Critical or High defect.

## Phase S3 — Final verification and defect audit — 2026-12-28

No defects found.
Checked: Full gate `bazel build //... --jobs=1` passed (252 targets, 931 actions), `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors` passed 124/124, and `bazel run //tools:verify --jobs=1` passed 124/124. Audited the complete plan diff (`76bce2b..HEAD`): changed files `core/harness/src/actions.rs`, `core/harness/src/harness.rs`, `core/harness/src/state_log.rs`, `core/harness/src/store.rs`, `core/harness/tests/store_test.rs`, `core/harness/tests/host_test.rs`, `core/harness/tests/host_binary_test.rs`, `core/harness/tests/e2e_test.rs`, `core/harness/README.md`, `docs/plans/2026-12-28-state-log-deltas.md`, and `docs/defects/2026-12-26-hue-lights.md`; comment-free Rust sources; ownership/modes `999:992` with directories `0770` and files `0660`; no unrelated edits; no public replay helper or delta export (`StateDelta` and delta change types are crate-private, replay helper is test-private); README contract current; run-local and repository plan copies identical; `git diff --check` clean; no open Critical or High defect; no push, tag, publish, or deploy.

## Phase P1 — libhue duration cap, rejection diagnostics, and HTTP error bodies — 2026-12-28

### P1-01
- Severity: Low
- Category: Plan / verification command
- Status: fixed
- Evidence: Running the Phase P1.6 command `bazel build //core/libhue/libhue --jobs=1` failed with `no such package 'core/libhue/libhue': BUILD file not found`; the repository package target is `//core/libhue:libhue`, which built successfully after the documented fresh-checkout workspace-status bootstrap.
- Description: The Phase P1.6 verification command named a non-existent Bazel package path for the libhue library target.
- Resolution or next step: Corrected P1.6 in both synchronized plan copies to `bazel build //core/libhue:libhue --jobs=1` and ran the canonical target and required tests successfully. No code defect was found in the Phase P1 review; no open Critical or High defect remains.

## Phase P2 — Tools schemas, verify default cap, and rejected write result contract — 2026-12-28

No defects found.
Checked: Phase P2 diff (`core/tools/src/schema.rs`, `core/tools/src/backend.rs`, `core/tools/src/read_tools.rs`, `core/tools/src/mutation_tools.rs`, `core/tools/src/outcome.rs`, `core/tools/src/lib.rs`, `core/tools/tests/read_tools_test.rs`, `core/tools/tests/mutation_tools_test.rs`) against the code-review layers and loaded philosophy: `MAX_TRANSITION_DURATION_MS` as the schema maximum for `hue_set`, `hue_adjust`, light dynamics, grouped dynamics, and scene recall while signaling keeps its own cap; flat 5000 ms default `Verification::max_ms` independent of duration with explicit values clamped to `MAX_VERIFY_MAX_MS`; `hue_bridge_info` `capabilities.max_transition_ms`; rejected/partial target status mapping, `ok: false` rejection envelopes, top-level `rejected` category, diagnostics aggregation without doubles or redaction leaks; accepted-but-unverified `ok: true` behavior preserved; comment-free sources; ownership/modes `999:992`/`0660`; clean `git diff --check`. `bazel build //core/tools/tools --jobs=1` passed, `bazel test //core/tools:read_tools_test //core/tools:mutation_tools_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 4/4, and compatibility `bazel build //core/... //tools/... --jobs=1` passed 50 targets; no open Critical or High defect.

## Phase P3 — Harness write rejection, transition recording, and observed refresh — 2026-12-28

No defects found.
Checked: Phase P3 diff (`core/harness/src/backend.rs`, `core/harness/tests/backend_test.rs`) against the code-review layers and loaded philosophy: rejected envelope writes surface as rejected/partial target results with bridge diagnostics, pre-write and post-write observed state, changed_fields, no rollback, and no transition timing; `partial` only when at least one requested field changed in the refreshed post-write live state; bounded post-write observed refresh after rejected writes, `verify: false`, unconfirmed timeouts, and accepted-but-unverified scene recall; out-of-cap durations fail pre-flight before any PUT or state change with zero PUT metric and no later transition timing; accepted 6,000,000 ms transition timing and flat default verification cap; obsolete advisory-success tests updated to the rejected-write contract (no test weakened without documented behavior change); comment-free Rust sources; ownership/modes `999:992`/`0660`; clean `git diff --check`. `bazel build //core/harness:harness_lib --jobs=1` passed and `bazel test //core/harness:backend_test //core/harness:store_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 4/4; no open Critical or High defect.

## Phase P4 — libhue scheduling and diagnostic resource APIs with validation — 2026-12-28

### P4-01
- Severity: Low
- Category: Plan / verification command
- Status: fixed
- Evidence: Running the Phase P4.6 command `bazel build //core/libhue/libhue --jobs=1` failed with `no such package 'core/libhue/libhue': BUILD file not found`; the repository package target is `//core/libhue:libhue`, which built successfully.
- Description: The Phase P4.6 verification command named a non-existent Bazel package path for the libhue library target.
- Resolution or next step: Corrected P4.6 in both synchronized plan copies to `bazel build //core/libhue:libhue --jobs=1` and ran the canonical target plus the required P4.6 tests successfully. No code defects were found in the Phase P4 review; no open Critical or High defect remains.


## Phase P5 — Tools read surface and harness read implementations — 2026-12-28

### P5-01
- Severity: Low
- Category: Plan / verification command
- Status: fixed
- Evidence: Running the Phase P5.4 command `bazel build //core/tools/tools //core/harness:harness_lib --jobs=1` failed with `no such package 'core/tools/tools': BUILD file not found`; the repository package target is `//core/tools:tools`, and `bazel build //core/tools:tools //core/harness:harness_lib --jobs=1` built successfully.
- Description: The Phase P5.4 verification command named a non-existent Bazel package path for the tools library target.
- Resolution or next step: Corrected P5.4 in both synchronized plan copies to `bazel build //core/tools:tools //core/harness:harness_lib --jobs=1` and ran the canonical target, the required tests, extra mutation/store tests, and the compatibility build successfully. No code defects were found in the Phase P5 review; no open Critical or High defect remains.

## Phase P6 — Write tools and harness write implementations for scheduling resources and scenes — 2026-12-28

### P6-01
- Severity: Low
- Category: Plan / verification command
- Status: fixed
- Evidence: The Phase P6.5 command named `//core/tools/tools`, which failed with `no such package 'core/tools/tools': BUILD file not found`; the repository package target is `//core/tools:tools`, and `bazel build //core/tools:tools //core/harness:harness_lib --jobs=1` passed.
- Description: The Phase P6.5 verification command named a non-existent Bazel package path for the tools library target.
- Resolution or next step: Corrected P6.5 in both synchronized plan copies to `bazel build //core/tools:tools //core/harness:harness_lib --jobs=1`, ran the canonical build and required tests successfully, and fixed the P6 live-observation resource-type parsing gap found during the phase before completion. Review found no open code defect; no open Critical or High defect remains.

## Phase P7 — Host integration, documentation, and focused end-to-end coverage — 2026-12-28

No defects found.
Checked: Phase P7 diff (`core/harness/tests/host_test.rs`, `core/harness/tests/host_binary_test.rs`, `core/harness/tests/e2e_test.rs`, `core/libhue/README.md`, `core/tools/README.md`, `core/harness/README.md`) against the code-review layers and loaded philosophy: 28-tool count and focused name/description assertions for the new scheduling and diagnostic tools; hermetic loopback e2e listing of smart scenes, behavior instances, behavior scripts, and device diagnostic resources with secret-free output/state-log checks and an unchanged lights-and-groups startup snapshot; README accuracy for the 6,000,000 ms transition cap and `capabilities.max_transition_ms`, rejected/partial error semantics, HTTP error body diagnostics, flat 5000 ms default verification, all 27 Hue tools and the four-type diagnostic allowlist, behavior-instance schema validation and fallback rule, and unchanged startup snapshot. Comment-free sources, ownership/modes `999:992`/`0660`, and clean `git diff --check`. `bazel build //core/... --jobs=1` passed; `bazel test //core/harness:host_test //core/harness:host_binary_test //core/harness:e2e_test //core/harness:startup_test //core/harness:store_test //core/harness:backend_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 8/8. No open Critical or High defect.

## Phase P8 — Final verification and defect audit — 2026-12-28

No defects found.
Checked: Complete plan diff (`4c439c3..HEAD`) against the code-review layers, loaded philosophy, and AGENTS.md: acceptance tests 1-7 coverage (over-cap validation plus schema maximum and zero-PUT pre-flight, rejected write `ok: false`/category `rejected` with `observed`/`post_state` matching pre-write state and no transition timing, accepted 6,000,000 ms transition timing with `ends_at` about 100 minutes later, no recorded transition after rejection, post-write `observed` matching a fresh live read for both `verify: false` and default verification, and flat 5000 ms default verification on a long transition); ownership/modes `999:992` with `0770` directories and `0660` files for all changed files, plan copies, and defect logs; comment-free Starlark/Rust sources; no host tools in Bazel actions; README accuracy for transition cap, `capabilities.max_transition_ms`, rejected/partial semantics, HTTP error body diagnostics, flat 5000 ms verification, 27 Hue tools plus built-in `build_info` (28 model tools), diagnostic allowlist, scheduling validation fallback, and unchanged startup snapshot; synchronized run-local and repository plan copies; clean `git diff --check`; no open Critical or High defect. `bazel build //... --jobs=1` passed 252 targets; `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors` passed 124/124 tests; `bazel run //tools:verify --jobs=1` passed.

## Phase P1 — Scheduler model, durable store, and validation foundations — 2026-12-28

No defects found.
Checked: Phase P1 diff (`core/harness/src/scheduler.rs`, `core/harness/src/lib.rs`, `core/harness/BUILD.bazel`, `core/harness/tests/scheduler_test.rs`) against the code-review layers and loaded philosophy: versioned durable types for jobs, triggers, baselines, terminal results, target specs/write specs, and notifications; terminal statuses `fired`, `failed`, `aborted_state_drift`, `cancelled`, `missed` plus pending/dispatching; validation for exactly one trigger, at most 32 pending jobs, at most 24 h future delay, no past `run_at`, duration `0..=MAX_TRANSITION_DURATION_MS`, non-empty unique targets, bounded drift tolerance, non-empty identifiers, and deterministic never-reused job IDs; atomic temp-file write, fsync, rename, parent-dir sync, bounded read, schema-version and malformed-file rejection, store lock with timeout, exclusive owner lock, latest-100 terminal-job and delivered-notification retention, bounded pending-notification retention, and `request_id` idempotency across reload; 10 pure scheduler tests covering parsing/validation, trigger exclusivity, retention, reload idempotency, corrupt/oversized file handling, lock contention, notification bounds, and encoded/decoded JSON shapes; comment-free sources, ownership/modes `999:992`/`0660`, and clean `git diff --check`.

## Phase P1 — Extract scheduler library, DI contracts, and package boundaries — 2026-12-28

No defects found.
Checked: Phase P1 diff (`core/scheduler/BUILD.bazel`, `core/scheduler/src/lib.rs`, `core/scheduler/src/model.rs`, `core/scheduler/src/store.rs`, `core/scheduler/src/host.rs`, `core/scheduler/tests/scheduler_test.rs`, `core/harness/src/lib.rs`, `core/harness/BUILD.bazel`, and removal of `core/harness/src/scheduler.rs` and `core/harness/tests/scheduler_test.rs`) against the code-review layers and loaded philosophy: standalone `hue_scheduler` package depending only on `libhue`, serde, serde_json, and libc (no tools or harness references, enforced by a source/BUILD boundary test); scheduler-owned `MAX_WRITE_TARGETS` replacing `hue_tools::MAX_SET_TARGETS`; moved model/validation/store/lock/retention behavior and existing tests intact plus host-contract fake and boundary tests; injected contracts for bridge time/time-zone, target resolution and baseline capture, observed-state reads, scheduled write execution with verification/transition results, clock/sleeper, and notification intake, all `Send + Sync` with fakes only in tests; harness scheduler module, BUILD entry, re-exports, and test removed; comment-free sources; ownership/modes `999:992` with `0770` directories and `0660` files; clean `git diff --check`. `bazel build //core/scheduler:scheduler //core/scheduler:scheduler_test //core/harness:harness_lib //core/tools:tools --jobs=1` passed; `bazel test //core/scheduler:scheduler_test //core/harness:backend_test //core/harness:store_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 5/5. No open Critical or High defect.

## Phase P2 — Parallel bridge worker pool — 2026-12-28

No defects found.
Checked: Phase P2 diff (`core/harness/src/service.rs`, `core/harness/tests/service_test.rs`, `core/harness/BUILD.bazel`) against the code-review layers and loaded philosophy: bounded worker pool with default 4 workers, max 16, configurable internal test limits, one `HueClient` and Tokio runtime per worker, shared bounded 32-command queue using condvar backpressure with no unbounded thread spawning, panic isolation per job, startup error propagation and partial-worker cleanup, shutdown that stops accepting work, wakes blocked senders with a protocol error, drains queued work, joins every worker, and remains idempotent, synchronous per-caller ordering preserved, closed-service rejection, hermetic loopback TLS service tests for overlapping blocked requests, sequential ordering, queue-bound backpressure, panic isolation, shutdown/join, and construction bounds; comment-free sources; ownership/modes `999:992` with `0770` directories and `0660` files; clean `git diff --check`. `bazel build //core/harness:harness_lib //core/harness:service_test --jobs=1` passed; `bazel test //core/harness:service_test //core/harness:backend_test //core/harness:store_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 5/5. No open Critical or High defect.

## Phase P3 — Scheduler control-plane library — 2026-12-28

No defects found.
Checked: Phase P3 diff (`core/scheduler/src/control.rs`, `core/scheduler/src/time.rs`, `core/scheduler/src/store.rs`, `core/scheduler/src/lib.rs`, `core/scheduler/tests/scheduler_test.rs`, `core/scheduler/BUILD.bazel`) against the code-review layers and loaded philosophy: scheduler-owned create/list/cancel request/result/error contracts and compact/detail views with UTC timestamps and bridge time zone; ISO-8601 UTC parse/format helpers with date, leap-year, offset, fraction, range, and epoch rejection coverage; idempotent `request_id` lookup before time/validation across time advance and store reload; bridge-time authority; host target resolution and baseline capture with empty-light and missing-baseline rejection; creation validation and bounds (exactly one trigger, write spec/targets/state, drift tolerance, 32 pending cap, 24 h limit, past `run_at`); time-trigger persistence; compact/detail listing shapes; pending-only cancellation with recursive `after_job` cascade, unknown/not-pending/dispatching rejection, and atomic no-write domain errors via `SchedulerStore::update_checked`; store lock limited to short read and read-modify-write windows and never held across host/bridge work; anchor triggers rejected cleanly until Phase P7; `Send + Sync` control; package boundary remains free of tools/harness types; comment-free sources; ownership/modes `999:992` with `0770` directories and `0660` files; clean `git diff --check`. `bazel build //core/scheduler:scheduler //core/scheduler:scheduler_test --jobs=1` passed; `bazel test //core/scheduler:scheduler_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 3/3. No open Critical or High defect.

## Phase P4 — Tools and harness control-plane integration — 2026-12-28

### P4-01
- Severity: Medium
- Category: time authority
- Status: deferred
- Evidence: `core/harness/src/scheduler_host.rs` `SchedulerHost::bridge_time` derives `now_ms` from `Store::now` and only reads the cached bridge time zone; `core/libhue` has no HTTP `Date` header extraction yet.
- Description: Absolute `run_at` trigger validation and scheduling timestamps use the harness system clock instead of the bridge HTTP `Date` header, contrary to the shared UTC authority contract. Relative `delay_ms` jobs are unaffected.
- Resolution or next step: Phase P6.1 adds bridge HTTP `Date` support in `core/libhue` and `HueService` and replaces this time source; Phase P4 keeps the adapter over the existing store and service boundaries.

No other defects found.
Checked: Phase P4 diff (`core/tools/src/schema.rs`, `core/tools/src/arguments.rs`, `core/tools/src/outcome.rs`, `core/tools/src/backend.rs`, `core/tools/src/schedule_tools.rs`, `core/tools/src/mutation_tools.rs`, `core/tools/src/execute.rs`, `core/tools/src/lib.rs`, `core/tools/BUILD.bazel`, `core/harness/src/harness.rs`, `core/harness/src/backend.rs`, `core/harness/src/scheduler_host.rs`, `core/harness/src/lib.rs`, `core/harness/BUILD.bazel`, `core/tools/tests/mutation_tools_test.rs`, `core/tools/tests/read_tools_test.rs`, `core/harness/tests/backend_test.rs`) against the code-review layers and loaded philosophy: three new tool schemas with `MAX_SET_TARGETS`/transition/delay/drift bounds, trigger exclusivity, required `request_id`, compact/detail list convention, and required job ID; tools handler reusing `hue_set` target/state/duration parsing, converting scheduler contracts only at the boundary, mapping scheduler `validation` errors to category `validation`, echoing `request_id` on create errors, and formatting create/list/cancel JSON including `job_id`, trigger, pre-state, scheduled/expected times, UTC bridge time/zone, and cascade-cancelled IDs; `HueBackend` typed scheduler methods thin-delegated in `HueStoreBackend`; `SchedulerHost` reusing existing candidate resolution, group member expansion, target index diagnostics, observed snapshot extraction, and live snapshot refresh for missing baselines; injectable `SchedulerStore` on `HarnessOptions` with absent-store host errors; anchor triggers rejected cleanly through scheduler validation; tools tests free of harness imports; deterministic hermetic tools and loopback harness tests for schema shape, argument errors, result JSON, idempotent request-id forwarding, create/list/cancel, target resolution diagnostics, baseline capture, persistence across harness restart, and unsupported anchor errors; comment-free sources; clean `git diff --check`. `bazel build //core/scheduler:scheduler //core/tools:tools //core/harness:harness_lib --jobs=1` passed; `bazel test //core/tools:mutation_tools_test //core/scheduler:scheduler_test //core/harness:backend_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 5/5. No open Critical or High defect remains.


## Phase P5 — Time-triggered scheduler engine — 2026-12-28

No defects found.
Checked: Phase P5 diff (`core/scheduler/src/engine.rs`, `core/scheduler/src/host.rs`, `core/scheduler/src/model.rs`, `core/scheduler/src/store.rs`, `core/scheduler/src/lib.rs`, `core/scheduler/BUILD.bazel`, `core/scheduler/tests/scheduler_test.rs`) against the code-review layers and loaded philosophy: additive bounded observed-state read contract with default compatibility, scheduled write request with default 5000 ms verification and transition timing, injected clock/sleeper with no scheduler-created threads, `EngineHost`/`SchedulerEngine` `Send + Sync`, non-blocking readiness API, atomic due-job claim as `dispatching` under the store lock with no lock held across host calls, fire-time baseline drift diff with default abort/proceed/tolerance, off-light skip unless `include_off`, all-skipped `fired` result with zero writes, per-target pre/post state/changed fields/drift/diagnostics/verification/timing/attempts persistence with result sanitization and validation, bounded 3-attempt/30 s retry loop through the injected clock/sleeper, terminal status plus stable-ID durable notification in one store transaction, durable recovery of overdue pending time jobs and interrupted dispatching jobs as `missed` without duplicate writes, deterministic fake-host/clock/sleeper tests covering firing once, earliest-due order, readiness, drift abort/proceed/tolerance, off skip, all-skipped, retry success/exhaustion, recovery, interrupted dispatch, notification admission, resolution failure, and zero writes for aborted/skipped jobs; comment-free sources; ownership/modes `999:992` with `0770` directories and `0660` files; clean `git diff --check`. `bazel build //core/scheduler:scheduler //core/scheduler:scheduler_test --jobs=1` passed; `bazel test //core/scheduler:scheduler_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 3/3; dependent `//core/tools:tools` and `//core/harness:harness_lib` built. No open Critical or High defect.

## Phase P6 — Harness scheduler worker and execution adapter — 2026-12-28

### P6-01
- Severity: Medium
- Category: Scheduled write result contract
- Status: fixed
- Evidence: Review of `scheduled_target_result` in `core/harness/src/backend.rs` found the requested transition duration was attached to every scheduled target result status, including rejected and skipped targets; the Phase P3 contract records transition timing only for accepted applied writes.
- Description: Rejected or skipped scheduled target results could report a transition duration and end time from the requested state even though no transition was accepted.
- Resolution or next step: Transition duration and end timing are now recorded only for `AppliedVerified` and `AppliedUnverified` target results; the required Phase P6 test gate passed after the fix.

### P6-02
- Severity: Low
- Category: Error handling
- Status: fixed
- Evidence: Review of the scheduler worker startup path found `SchedulerEngine::recover()` errors were discarded in the background worker thread.
- Description: Store recovery failures were silently ignored instead of surfacing or failing startup.
- Resolution or next step: Recovery now runs synchronously in `Harness::start` before spawning the worker, listener/service cleanup runs on failure, and `Harness::start` returns a `HueError::config` scheduler recovery error.

P4-01 is resolved by P6.1: bridge HTTP `Date` support is implemented in `core/libhue`/`HueService` and used by `SchedulerHost`.
Checked: Phase P6 diff (`core/libhue/src/client.rs`, `core/libhue/tests/client_test.rs`, `core/harness/src/service.rs`, `core/harness/src/scheduler_host.rs`, `core/harness/src/backend.rs`, `core/harness/src/scheduler_worker.rs`, `core/harness/src/harness.rs`, `core/harness/src/lib.rs`, `core/harness/BUILD.bazel`, `core/harness/tests/backend_test.rs`, `core/harness/README.md`, and synchronized plan/docs updates) against the code-review layers and loaded philosophy: HTTP `Date` parsing ignores malformed/missing headers, bridge UTC/time-zone authority is used for scheduling, scheduled observed reads refresh stale or missing light snapshots with bounded freshness, scheduled writes reuse the existing target verification/write path with default verification, mapped diagnostics/pre/post state/verification attempts/changed fields, applied-only transition timing, and host error mapping; `HarnessOptions` scheduler store/clock/sleeper/executor setters and startup recovery error propagation; one worker thread started only when a store is configured, driven by the injected clock/sleeper seam, no scheduler store lock held across bridge calls, worker bridge work submitted through the parallel `HueService` pool, and clean stop/join from shutdown and drop; hermetic loopback tests cover due firing once with persisted terminal/stable-ID notification, non-blocking start, clean shutdown, absent-store behavior, and worker plus tool-style caller bridge-pool overlap; `//core/harness:hue_harness` target rename with no alias and all current deps/docs/plans/prompts updated; comment-free sources; ownership/modes `999:992` with `0770` directories and `0660` files; clean `git diff --check`. `bazel build //core/harness:hue_harness --jobs=1` passed; `bazel test //core/scheduler:scheduler_test //core/harness:backend_test //core/harness:store_test //core/harness:service_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 6/6; `bazel test //core/libhue:client_test --jobs=1 --nocache_test_results --test_output=errors` passed 1/1; `bazel build //core/... --jobs=1` passed. No open Critical or High defect.


## Phase P7 — Anchor creation and transition tracking — 2026-12-28

### P7-01
- Severity: Medium
- Category: anchor fail-closed contract
- Status: fixed
- Evidence: Review of `create` in `core/scheduler/src/control.rs` found a listed light with an active recorded transition but an unknown expected target fell back to the creation-time baseline in `anchor_expected_state`.
- Description: An active transition whose target was unknown received a synthesized baseline expected state instead of staying unknown, contrary to the fail-closed anchoring rule.
- Resolution or next step: Active transitions with a known target record their expected end state, active transitions with an unknown target stay absent from `anchor_expected_state`, and only non-transitioning listed lights use the creation-time baseline. The scheduler fake-host test now asserts the mixed known/unknown/baseline case.

### P7-02
- Severity: Low
- Category: injected clock behavior
- Status: fixed
- Evidence: `TransitionLedger::collect` originally received an eagerly evaluated `self.store.now()` argument, so every read consumed an injected clock tick even when no tracked transitions existed; `tool_metrics_records_live_read_total_time_without_write_counts` returned `total_ms: 0` instead of `400`.
- Description: Read-only transition queries changed injected clock consumption and could break deterministic time and metric tests.
- Resolution or next step: `collect` now takes a lazy clock closure and reads the store clock only after confirming at least one tracked transition exists.

Checked: Phase P7 diff (`core/scheduler/src/control.rs`, `core/scheduler/src/host.rs`, `core/scheduler/src/model.rs`, `core/scheduler/src/lib.rs`, `core/scheduler/tests/scheduler_test.rs`, `core/harness/src/backend.rs`, `core/harness/src/scheduler_host.rs`, `core/harness/tests/backend_test.rs`, `core/harness/BUILD.bazel`, `core/harness/src/host/mod.rs`, `core/harness/src/host/snapshot.rs`, `core/harness/src/main.rs`, `core/harness/tests/host_test.rs`, `core/harness/tests/live_test.rs`, `core/harness/tests/store_test.rs`, `core/harness/tests/startup_test.rs`, `core/harness/README.md`, `core/tools/tests/mutation_tools_test.rs`, root `BUILD.bazel`, `third_party/README.md`, and synchronized plan/prompt updates) against the code-review layers and loaded philosophy: tracked transition records hold optional per-light expected end-state snapshots only for known targets across direct light writes, grouped writes expanding to affected members, target sets, and scene recall, with unknown targets and grouped dimming deltas left unknown; the read-only host query exposes remaining transition time and expected completion state; anchor creation requires at least one listed light with an active tracked transition and known target, records expected state or creation baseline only for non-transitioning lights, persists anchor metadata and bridge-time expected end, and rejects no-transition requests without creating a job; `after_job` validates exactly one existing older predecessor, rejects self/unknown IDs, dependency cycles, and terminal failed/cancelled/missed/drift-aborted predecessors, and accepts fired predecessors; pending-only cancellation and cascade behavior preserved; tests cover propagation per write path, anchor persistence, rejections, predecessor validation, and cycles; the approved target/crate rename maps runtime library to `//core/harness:hue_harness_core` (`hue_harness_core`), host adapter to `//core/harness:hue_harness_host` (`hue_harness_host`), and executable to `//core/harness:hue_harness` (`hue_harness`) with no aliases and all references updated; comment-free sources; ownership/modes `999:992` with `0770` directories and `0660` files; clean `git diff --check`. `bazel build //core/scheduler:scheduler //core/harness:hue_harness_core //core/harness:hue_harness_host //core/harness:hue_harness --jobs=1` passed; `bazel test //core/scheduler:scheduler_test //core/harness:backend_test //core/tools:mutation_tools_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 5/5; `bazel build //core/... --jobs=1` passed 28 targets. No open Critical or High defect.

## Phase P8 — Anchor firing and fail-closed cascades — 2026-12-28

No defects found.
Checked: Phase P8 diff (`core/scheduler/src/engine.rs`, `core/scheduler/src/model.rs`, `core/scheduler/src/control.rs`, `core/scheduler/src/lib.rs`, `core/scheduler/tests/scheduler_test.rs`, `core/harness/tests/backend_test.rs`, and synchronized plan copies) against the code-review layers and loaded philosophy: anchor readiness and firing through injected clock/sleeper without scheduler threads; `after_transition_of` waits until every listed light stops reporting `dynamics.status == "transitioning"` through bounded observed-state reads and `after_job` waits for `fired` predecessor plus its written transition end using bridge timing; expected-baseline drift checks at fire time abort with zero writes; pending anchor polling is throttled and readiness includes anchor waits; startup recovery marks overdue anchored jobs and interrupted `dispatching` jobs `missed` without duplicate bridge work and cascades pending dependents; terminal non-fired outcomes recursively cancel pending `after_job` dependents in the same store transaction while cancellation remains pending-only and unknown trigger fields such as `run_anyway` are rejected; deterministic scheduler fake-host tests and hermetic loopback harness backend tests cover both anchors, expected-baseline drift, predecessor success/failure/cancel/drift cascades, missed anchored recovery, interrupted dispatch, compressed two-piece ramp progression, and zero second writes after drift or cancellation; comment-free sources; ownership/modes `999:992` with `0660` files; clean `git diff --check`. `bazel build //core/scheduler:scheduler //core/harness:hue_harness_core --jobs=1` passed; `bazel test //core/scheduler:scheduler_test //core/harness:backend_test //core/tools:mutation_tools_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 5/5. No open Critical or High defect.

## Phase P9 — Host data-path wiring, tool counts, e2e coverage, and docs — 2026-12-28

### P9-01
- Severity: Low
- Category: Hermetic test stability
- Status: fixed
- Evidence: Running `//core/harness:host_test` with the other lookup-heavy tests under `--jobs=1` produced intermittent failures such as `color_role_parity_maps_config_colors_and_plain_non_tty` with unexpected extra `/eventstream/clip/v2` and `/clip/v2/resource` requests. The loopback mock SSE handler sent nothing while idle; libhue's 10-second stream read timeout closed the idle connection, and the listener reconnected and reseeded, perturbing per-bridge request counts.
- Description: The host test mock bridge could trigger SSE reconnects through normal read timeouts, making otherwise deterministic request-count and streaming tests sensitive to suite timing.
- Resolution or next step: The host and e2e loopback SSE mocks now send a valid `: keepalive` comment frame after one second without events, keeping streams open without producing events; the full P9 test gate passes.

### P9-02
- Severity: Low
- Category: Test fixture clock determinism
- Status: fixed
- Evidence: The e2e loopback bridge used a fixed `Date: Mon, 28 Dec 2026 00:00:00 GMT` response header while the harness scheduler clock reads the runner's system UTC time, so a delayed scheduled job created against the fixed bridge date could appear overdue or fire early.
- Description: The new scheduled-tools e2e fixture needed a current bridge HTTP `Date` to exercise future-time creation, persistence, listing, and cancellation without firing.
- Resolution or next step: The e2e mock bridge now formats a current UTC RFC 7231 `Date` header for responses, and the scheduled-tools e2e test verifies create/list/cancel, persisted store contents, zero bridge writes after cancellation, and the unchanged lights-and-groups startup snapshot.

Checked: Phase P9 diff (`core/harness/src/host/state_path.rs`, `core/harness/src/host/mod.rs`, `core/harness/src/harness.rs`, `core/harness/BUILD.bazel`, `core/harness/tests/host_test.rs`, `core/harness/tests/host_binary_test.rs`, `core/harness/tests/e2e_test.rs`, `core/tools/README.md`, `core/harness/README.md`, `core/scheduler/README.md`, and synchronized plan copies) against the code-review layers and loaded philosophy: XDG data resolver with explicit missing-environment error, redacted startup failures, owner-lock acquisition before seed and shutdown ordering, startup cleanup on lock/recovery failure, 31-tool count and name assertions, hermetic temporary-XDG e2e coverage for scheduled tools, store persistence, future cancellation without bridge writes, and unchanged startup snapshot, README accuracy for the standalone scheduler package, dependency-injection seams, parallel bridge pool, store path/locking, validation, caps/retention, drift/off/retry/missed semantics, bridge time authority, and the three scheduled tools, with notification-delivery documentation left for Phase P12; comment-free sources; ownership/modes `999:992` with `0770` directories and `0660` files; clean `git diff --check`. `bazel build //core/... --jobs=1` passed 28 targets; `bazel test //core/scheduler:scheduler_test //core/harness:host_test //core/harness:host_binary_test //core/harness:e2e_test //core/harness:backend_test //core/harness:service_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 8/8. No open Critical or High defect.

## Phase P10 — libharness generic idle external-message hook — 2026-12-28

### P10-01
- Severity: Low
- Category: Error handling / untrusted frame echo
- Status: fixed
- Evidence: Review of `SyntheticEvent::parse_frame_json` in `/root/dev/harness/core/framework/src/types.rs` found unknown-field errors included the caller-supplied field name; the C ABI accepts host-supplied frames, so an error could echo arbitrary frame text. The message is now the stable `invalid external message frame: unknown field`, and the malformed-frame regression test in `/root/dev/harness/core/framework/tests/c_api_test.rs` asserts stderr never contains frame values.
- Description: Malformed external-message frames could echo an arbitrary unknown field name in the session error line.
- Resolution or next step: Unknown-field validation now returns a stable non-secret message without echoing key names or values; malformed-frame tests pass.

Checked: Phase P10 diff in `/root/dev/harness` (`core/framework/include/libharness.h`, `core/framework/src/c_api.rs`, `types.rs`, `history.rs`, `agent.rs`, `wire.rs`, `prompt/deepseek.rs`, `prompt/minicpm.rs`, `input.rs`, `editor.rs`, `session.rs`, `core_lib.rs`, `lib.rs`, `BUILD.bazel`, `README.md`, `libharness/README.md`, and the `tests/` files `c_api_test.rs`, `session_test.rs`, `input_test.rs`, `editor_test.rs`, `context_test.rs`) against the loaded code-review and philosophy guidance: trailing optional `external_message_next` / `external_message_ack` callback pair appended after `build_info_json` / `config_path` on `libharness_session_options` with both-or-neither setup validation, bounded required-field JSON frame parsing (ID/source/kind/text/metadata limits, control-character and unknown-field rejection, non-echoing errors, callback panic containment), ack only after a successful synthetic turn using the original stable message ID, failed/cancelled turns leaving the message pending with polling paused until a later successful user turn, idle polling before prompting and at the existing ~100 ms editor and non-TTY/injected waits without requiring a user line, no polling during an active turn, on shutdown, or in one-shot mode, one synthetic message per new model turn oldest-first, additive `ChatMessage::SyntheticEvent` / history origin metadata and explicit `[synthetic_event origin=... source=... kind=... id=... metadata=...]` prompt label with unchanged user/assistant/tool rendering, configured-secret redaction of id/source/kind/text/metadata before model/history exposure while ack keeps the original ID, README hook contract documentation, and tests for all required cases; comment-free sources; ownership/modes `999:992` with `0660` files; `git diff --check` clean. Verification: `bazel build //core/framework/... --jobs=1` passed (41 targets); `bazel test //core/framework:c_api_test //core/framework:session_test //core/framework:input_test //core/framework:editor_test //core/framework:build_info_test --jobs=1 --nocache_test_results --test_output=errors` passed 5/5; additional `bazel test //core/framework/... --jobs=1 --nocache_test_results --test_output=errors` passed 28/28. No open Critical or High defect.

## Phase P11 — libharness release and hue-lights pin update — 2026-12-28

### P11-01
- Severity: Info
- Category: Plan version expectation
- Status: fixed
- Evidence: Plan P11.1 expected the next patch tag after `v0.3.32`, but published annotated tags `v0.3.33` (`e02f2a8d59adec02403259192d6be47c905be54a`), `v0.3.34` (`877f2f8906887e396be245fe538cb82ed9eb267a`), and `v0.3.35` (`496f1103ed12e481f5e68a4f8a2d785da6f3ec48`) already exist on both remotes. `bazel run //:bump_version -- patch` reported `bumping v0.3.35 -> v0.3.36 (patch)` and created annotated tag `v0.3.36` at `7cb1f28a4b77e1127f895e9d808c3d52f51d6021`, pushing it to `origin` and `github`.
- Description: The plan's "expected next after `v0.3.32`" note was stale relative to the already-published tags.
- Resolution or next step: Followed the harness release workflow to create the next patch tag `v0.3.36` without modifying or reusing any prior tag or asset; harness README and hue-lights pin/README/AGENTS record `v0.3.36` and tag commit `7cb1f28a4b77e1127f895e9d808c3d52f51d6021`.

### P11-02
- Severity: Info
- Category: Release / environment
- Status: fixed
- Evidence: First `bazel build --config=release --jobs=1 //:harness_opencode_arm64_deployment //:libharness_linux_aarch64_musl` failed with `/bin/sh: bazel-bin/third_party/workspace-tools/workspace_status: No such file or directory`; after `bazel build --config=release --workspace_status_command=/bin/true --jobs=1 //third_party/workspace-tools:workspace_status`, the release build succeeded (2,723 actions) and `bazel run --config=release --jobs=1 //:publish` wrote `/root/Downloads/libharness-linux-aarch64-musl-v0.3.36.tar.gz` (17,060,626 bytes, SHA-256 `81b2393b2f38287e6403a7887db03be048207dc5bd47ff49c7ddcdc45148c184`).
- Description: The `workspace_status` bootstrap output was not materialized for the release invocation.
- Resolution or next step: Bootstrapped `workspace_status` for the release configuration and re-ran build and publish successfully.

### P11-03
- Severity: Info
- Category: API / plan wording
- Status: fixed
- Evidence: `git show 7cb1f28 -- core/framework/include/libharness.h` adds two callback typedefs and two trailing `libharness_session_options` fields (`external_message_next`, `external_message_ack`); the pinned archive's eight exported `libharness_*` symbols are unchanged (`libharness_agent_free`, `libharness_agent_new`, `libharness_agent_run_turn`, `libharness_build_info`, `libharness_config_load`, `libharness_config_resolve_path`, `libharness_session_run`, `libharness_string_free`). The archive header declares the hook at lines 66, 68, 103, and 104 and has zero `.debug_*` sections across 1,894 members. `tools/smoke/libharness_smoke_test.rs` asserts pinned version `0.3.36` and commit `7cb1f28a4b77e1127f895e9d808c3d52f51d6021` and links `libharness_session_run` and `libharness_config_resolve_path`.
- Description: P11.3 called for a "new link symbol", but the idle hook adds no new C ABI function symbol because the callbacks are struct fields on the existing session options.
- Resolution or next step: Updated the smoke test pinned version/commit and documented the header-declared hook fields in `third_party/README.md`; no new symbol assertion is needed.

Checked: Phase P11 release and pin diff across `/root/dev/harness` (`README.md`) and `/root/dev/hue-lights` (`third_party/libharness/pin.json`, `third_party/README.md`, `AGENTS.md`, `tools/smoke/libharness_smoke_test.rs`, and the synchronized plan copies) against the release workflow and code-review guidance: clean harness `main` synced to both remotes; no prior tag or asset modified or reused; `v0.3.36` annotated tag at `7cb1f28a4b77e1127f895e9d808c3d52f51d6021` pushed to `origin` and `github`; release build and publish succeeded; archive `/root/Downloads/libharness-linux-aarch64-musl-v0.3.36.tar.gz` is 17,060,626 bytes, SHA-256 `81b2393b2f38287e6403a7887db03be048207dc5bd47ff49c7ddcdc45148c184`, `lib/libharness.a` SHA-256 `db1e576d287dad21ae2223e8b4c482a7815aa0c6f0a74c65428cf25f195089b8`, `include/libharness.h` SHA-256 `fcdc6b5eba6cac6facc852a15c3dbe3dfc37797518fd1b393377230a16fd2cad`, `BUILD-INFO.txt` `GIT_TAG=v0.3.36`/`GIT_COMMIT=7cb1f28a4b77e1127f895e9d808c3d52f51d6021`, stripped archive, and new header hook declarations; GitHub release `v0.3.36` asset digest and size match (`sha256:81b2393b2f38287e6403a7887db03be048207dc5bd47ff49c7ddcdc45148c184`); pin version/URL/asset and archive/binary/header digests match; smoke test and comment lints pass; ownership/modes `999:992` with `0660` files; `git diff --check` clean. Verification: `bazel build --config=release --jobs=1 //:harness_opencode_arm64_deployment //:libharness_linux_aarch64_musl` passed; `bazel run --config=release --jobs=1 //:publish` passed; `bazel build --workspace_status_command=/bin/true //third_party/workspace-tools:workspace_status --jobs=1` passed; `bazel test //third_party:third_party_verification //third_party:verifier_test //third_party:pin_overlay_test //tools/smoke:libharness_smoke_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 93/93; `bazel build //core/harness:hue_harness --jobs=1` passed. No open Critical or High defect.

## Phase P12 — Scheduler notification delivery through the libharness hook — 2026-12-28

### P12-01
- Severity: Info
- Category: Test fixture coverage
- Status: fixed
- Evidence: The `core/harness/tests/host_test.rs` loopback bridge responses omit an HTTP `Date` header, so `hue_list_scheduled` in an injected-IO host test failed bridge-time reads. The e2e loopback bridge already returns a current UTC `Date` header, and the new e2e test verifies terminal detail listing there while the injected-IO test uses the built-in `build_info` tool for synthetic-turn tool execution.
- Description: The host test fixture did not support bridge-time scheduler tool calls needed by the P12.3 terminal-job listing coverage.
- Resolution or next step: Kept the host fixture unchanged and placed the `hue_list_scheduled` terminal-detail assertion in the e2e test against the real harness binary and date-bearing loopback bridge; host synthetic-turn tool coverage uses `build_info`.

Checked: Phase P12 diff (`core/scheduler/src/model.rs`, `core/scheduler/src/engine.rs`, `core/scheduler/src/control.rs`, `core/scheduler/tests/scheduler_test.rs`, `core/harness/src/notification_inbox.rs`, `core/harness/src/lib.rs`, `core/harness/src/harness.rs`, `core/harness/src/host/ffi.rs`, `core/harness/src/host/mod.rs`, `core/harness/src/host/notifications.rs`, `core/harness/BUILD.bazel`, `core/harness/tests/host_test.rs`, `core/harness/tests/e2e_test.rs`, `core/harness/README.md`, `core/scheduler/README.md`, `core/tools/README.md`, and synchronized plan copies) against the code-review layers and loaded philosophy: trailing libharness external-message callbacks are passed only after `Harness::start`; the durable scheduler inbox drains oldest pending notification per idle REPL turn, acknowledges only after successful turn completion, leaves failed/cancelled turns pending for retry, and never polls during active turns or one-shot mode; frame text and metadata are redacted for model token and Hue application key with bounded frame/metadata size; terminal notifications persist one stable ID per job with idempotent admission and bounded metadata covering job/request IDs, status, trigger/anchor, created/scheduled/completed UTC instants, bridge time zone, per-target results, skipped/drift details, diagnostics, and persisted `result_ref`; tests cover ordered drain, second-turn delivery, redaction in content/metadata/requests, failed-turn pending retry, restart non-replay, startup-failure non-acknowledgement, synthetic-turn tools, e2e terminal `hue_list_scheduled` detail, and `hue_list_scheduled` terminal visibility; docs describe the inbox path, label, REPL-idle behavior, and ack/retry semantics; comment-free sources; ownership/modes `999:992` with `0770` directories and `0660` files; clean `git diff --check`. `bazel build //core/harness/... --jobs=1` passed; `bazel test //core/harness:host_test //core/harness:host_binary_test //core/harness:e2e_test //core/scheduler:scheduler_test //core/harness:backend_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 7/7; `bazel test //tools/smoke:libharness_smoke_test --jobs=1 --nocache_test_results --test_output=errors` passed. No open Critical or High defect.

## Phase P13 — Final verification and defect audit — 2026-12-28

### P13-01
- Severity: Medium
- Category: Interactive input race / concurrency
- Status: fixed
- Evidence: The first full hue-lights gate run failed `//core/harness:host_binary_test` `pty_default_binary_editor_modes_multiline_search_history_clear_exit` with `child did not exit` after `/clear`; rerunning the target with `--runs_per_test=8` reproduced 1/8 with the same output ending at the post-clear prompt. The host `external_message_next` callback added in Phase P12 called `SchedulerInbox::oldest_pending`, which loaded the scheduler store file (open lock file, `flock`, open and decode `scheduler.json`) on every idle poll; the poll runs between the `/clear` prompt write and the editor's `TCSAFLUSH` raw-mode entry, so input written in that widened window was discarded. With the shared store hint fast path, `bazel test //core/harness:host_binary_test --jobs=1 --nocache_test_results --test_output=errors --runs_per_test=8` passed 8/8 with max 2.8 s (previously 11.6 s on the failed run), and the full hue-lights gate passed 126/126.
- Description: Idle scheduler-notification polling performed disk-backed store I/O even when no notification was pending, widening a REPL input race and making the PTY host binary test flaky.
- Resolution or next step: `SchedulerStore` now keeps a shared `Arc<AtomicBool>` pending-notification hint across clones, refreshed under the short store lock on every load and successful write; `external_message_next` returns null without reading the store when the hint is clear. Added `store_pending_notification_hint_tracks_load_and_writes` in `core/scheduler/tests/scheduler_test.rs` and documented the hint in both READMEs. The underlying libharness raw-mode entry/exit behavior is unchanged; the host no longer adds filesystem latency to the idle poll.

### P13-02
- Severity: Low
- Category: Test naming / maintainability
- Status: fixed
- Evidence: `tool_definitions_expose_twenty_seven_tools_in_resource_order` in `core/tools/tests/mutation_tools_test.rs` asserted the 30-tool table after Phase P4 added the three scheduled tools, so the test name contradicted the behavior it asserts.
- Description: Stale tool count in a test name reduced readability of the tool-table contract.
- Resolution or next step: Renamed the test to `tool_definitions_expose_thirty_tools_in_resource_order`; `//core/tools:mutation_tools_test` passes in the full gate.

### P13-03
- Severity: Info
- Category: Documentation accuracy
- Status: fixed
- Evidence: `AGENTS.md` listed package documentation in `core/libhue/README.md`, `core/tools/README.md`, and `core/harness/README.md` but omitted `core/scheduler/README.md` added by Phase P9.
- Description: The repository agent notes did not point at the standalone scheduler package README.
- Resolution or next step: Added `core/scheduler/README.md` to the AGENTS.md package documentation list.

### P13-04
- Severity: Info
- Category: Environment / build memory
- Status: fixed
- Evidence: The first harness full-gate `bazel build //... --jobs=1` failed linking `//core/harness_cli:harness_cli` with `clang++: error: unable to execute command: Killed` while host memory showed about 3.1 GiB available and three Bazel Java servers resident. After `bazel shutdown` in the idle hue-lights workspace (about 4.7 GiB available), the identical harness build passed (1,418 actions), followed by 248/248 tests and `bazel run //tools:verify --jobs=1` passing.
- Description: Serialized linking of the static libpython-linked `harness_cli` target exceeded available host memory while other Bazel servers were resident.
- Resolution or next step: Freed the idle hue-lights Bazel server memory and reran the canonical harness gate successfully; no source change was needed.

Checked: Complete plan diff across `/root/dev/hue-lights` (`401c5bd..HEAD` plus the P13 fixes: `AGENTS.md`, `BUILD.bazel`, `core/harness/...`, `core/libhue/...`, `core/scheduler/...`, `core/tools/...`, `docs/...`, `third_party/...`, `tools/smoke/...`) and `/root/dev/harness` (`496f110..HEAD`: `core/framework/...`, READMEs, defect log) against the code-review layers and loaded philosophy: acceptance tests 1-12 covered by scheduler fake-host, harness backend, service, host, binary, and e2e tests; standalone `core/scheduler` depends only on `libhue`, serde, serde_json, and libc with source/BUILD boundary tests, injected host seams, no scheduler logic in tools, no harness/tools dependency; bounded parallel `HueService` pool overlap, ordering, queue backpressure, panic isolation, shutdown/join, and closed-service tests; 31 model tools and tool names asserted across host/binary/e2e; synthetic notification drain, redaction, retry, restart, and terminal listing coverage; ownership/modes `999:992` with `0770` directories and `0660` files; comment-free Starlark/Rust/Go/C/header sources; no host tools in Bazel actions; README/AGENTS accuracy updated for scheduler package, parallel pool, store path/locks, notification contract, and pending hint; synchronized run-local and repository plan copies (`status: complete`, `phase: 13`) and defect logs; clean `git diff --check`; libharness `v0.3.36` pin and archive provenance matching; no open Critical or High defect. Hue-lights verification: `bazel build //... --jobs=1` passed; `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors` passed 126/126; `bazel run //tools:verify --jobs=1` passed. Harness verification: `bazel build //... --jobs=1` passed; `bazel test //third_party/... //core/... //tools/... //deploy/... //plugins/... --jobs=1 --nocache_test_results --test_output=errors` passed 248/248; `bazel run //tools:verify --jobs=1` passed.

## Post-plan — Scheduler anchored drift and Hue quantization — 2026-12-28

### POST-01
- Severity: Medium
- Category: Scheduler drift / Hue state precision
- Status: fixed
- Evidence: An `after_transition_of` job recorded the commanded transition target as `anchor_expected_state` (for example brightness 51.8) while the bridge reported the quantized observed value (51.78); the fire-time drift diff used exact numeric equality when no `drift_tolerance` was supplied and aborted the job with zero writes.
- Description: Default drift tolerance was incompatible with Hue's brightness, xy, and mirek quantization, so ordinary in-flight or settled values could look like drift.
- Resolution or next step: Added Hue quantization defaults for drift comparison: brightness 0.5, mirek 1, and xy 0.005. Omitted `drift_tolerance` fields and an absent tolerance object use those defaults, while explicit values still override them. Updated scheduler/tools documentation and schema description, and added `engine_default_drift_tolerance_accepts_hue_quantized_values` in `core/scheduler/tests/scheduler_test.rs`.

### POST-02
- Severity: Medium
- Category: Scheduled anchor timing
- Status: fixed
- Evidence: A transition-anchored job created about 250 ms after leg 1 was written completed 261 ms after creation with `attempts: 0`, while the anchor transition was still running; the transition-end gate checked only the cached observed `dynamics.status` and ignored the recorded `anchor_expected_end_at_ms`.
- Description: Transition-anchored jobs could be evaluated before the anchor transition ended, causing false drift checks and early terminal outcomes.
- Resolution or next step: `evaluate_transition_anchor` now waits until the job's recorded expected end time before reading observed state, and readiness waits for that end time before polling. The scheduler test now verifies an anchor waits through its expected end and all anchored lights stop transitioning, and the harness transition-anchor test advances its manual clock past the transition duration. Updated scheduler README.

### POST-03
- Severity: Low
- Category: Write verification / Hue state precision
- Status: fixed
- Evidence: A leg-1 write commanded brightness 51.8 returned `applied_unverified` with `reason: "no_state_echo"` while the bridge reported quantized 51.78, even though the write landed.
- Description: Write confirmation compared requested and observed Hue numeric state with exact equality, producing false `applied_unverified` results for quantized brightness, xy, and mirek values.
- Resolution or next step: Added quantization-aware requested-state matching for `dimming.brightness` (0.5), `color_temperature.mirek` (1), and `color.xy.x`/`color.xy.y` (0.005) in `core/harness/src/backend.rs`; added `disconnected_listener_verifies_hue_quantized_brightness` in `core/harness/tests/backend_test.rs`.

Checked: Verified `//core/scheduler:scheduler_test`, `//core/harness:backend_test`, `//core/harness:host_test`, `//core/harness:host_binary_test`, `//core/harness:e2e_test`, `//core/tools:mutation_tools_test`, `//core/tools:read_tools_test`, and both comment lints; `bazel run //tools:verify --jobs=1` then passed the full build and 126/126 tests.

### POST-04
- Severity: High
- Category: Scheduler worker / idle CPU
- Status: fixed
- Evidence: A running `hue_harness` process used about 50% average CPU with no scheduled work; `/proc/<pid>/task/*/stat` sampling put `hue-scheduler` (TID 1143343) at 32.4% of one core with 2,663,692 voluntary context switches, while `hue-sse-listener` and the four `hue-service-*` workers were near zero. `scheduler.json` was 1.8 MB.
- Description: The scheduler worker slept at most 100 ms per iteration and called `engine.readiness()` on every wake, which re-read, JSON-decoded, and validated the full up-to-1.8 MB `scheduler.json` from disk under an `flock` roughly 10 times per second even with nothing due. When `run_due_jobs` returned no reports the worker also slept 1 ms, an uncovered 1000-reloads-per-second spin path.
- Resolution or next step: `SchedulerStore` now caches the decoded `SchedulerData` (keyed by device, inode, size, and modification time under the short store lock) and exposes `load_shared`; engine readiness polls use it. The store also shares a wake generation and `Condvar` across clones; every successful write notifies it. `SchedulerWorker` now blocks in `wait_for_wake` until the next readiness deadline, any store write, or shutdown, and the 1 ms retry branch is replaced by a 200 ms wake-visible retry wait. Added store wake/cache tests in `core/scheduler/tests/scheduler_test.rs` and `core/harness:scheduler_worker_test` (firing, wake-from-idle on job creation, prompt shutdown while waiting for a far-future job). Updated scheduler and harness READMEs.

## Phase P5 — Hue-lights pin update to libharness v0.3.38 and ABI/smoke adaptation — 2026-12-29

### P5-01
- Severity: Info
- Category: Build environment
- Status: fixed
- Evidence: First `bazel build //core/harness/... //tools/smoke:libharness_smoke_test --jobs=1` after starting a fresh Bazel server failed with `BazelWorkspaceStatusAction stable-status.txt failed: Failed to determine workspace status: Process exited with status 127` and `/bin/sh: line 1: bazel-bin/third_party/workspace-tools/workspace_status: No such file or directory`. After `bazel build --workspace_status_command=/bin/true //third_party/workspace-tools:workspace_status --jobs=1`, the build passed (14 targets).
- Description: The documented fresh-checkout `workspace_status` tool had not been materialized in the new Bazel server before building.
- Resolution or next step: Ran the documented bootstrap command and reran the build successfully; no source change required.

Checked: Phase P5 diff in `/root/dev/hue-lights` (`third_party/libharness/pin.json`, `AGENTS.md`, `third_party/README.md`, `tools/smoke/libharness_smoke_test.rs`) against the loaded philosophy and code-review guidance: pin version `0.3.38`, release asset URL, archive SHA-256 `df979c35f8aa4b1d8e6ea37a2e29f44d48e4d3146a53500787417ad919c1b70b`, `lib/libharness.a` SHA-256 `fe95bd729101160e6e6eac793adc8a4e7ed1351950acb9d590c836071727cf46`, and `include/libharness.h` SHA-256 `fac35b233c72734408fcb003c54a709b5445b0817e1de6a149e4a7e3c872c06c` match the P4 release and extracted archive; header is byte-identical to v0.3.37 so `core/harness/src/host/ffi.rs` layout and callback signatures required no adaptation and existing callback registration/wake behavior is unchanged; smoke test updates pinned version/commit and adds deterministic temp-dir config-load coverage for accepted `notificationColor` and rejected `#12345` with cleanup; comment-free Rust sources, ownership `999:992` with directories `0770` and files `0660`, synchronized plan copies (`phase: 5`), clean `git diff --check`, and no unrelated files changed. Verification: `bazel build //core/harness/... //tools/smoke:libharness_smoke_test --jobs=1` passed (14 targets); `bazel test //tools/smoke:libharness_smoke_test --jobs=1 --nocache_test_results --test_output=errors` passed 1/1; `bazel test //third_party:third_party_verification //third_party:verifier_test --jobs=1 --nocache_test_results --test_output=errors` passed 89/89. No open Critical or High defect.

## Phase P6 — Hue-lights host notification inbox batching, display data, and ack lifecycle — 2026-12-29

No defects found. Checked the Phase P6 diff in `/root/dev/hue-lights` (`core/harness/src/notification_inbox.rs`, `core/harness/src/host/mod.rs`, `core/harness/src/host/notifications.rs`, `core/harness/tests/host_test.rs`, `core/harness/BUILD.bazel`, and `core/harness/README.md`) against the loaded philosophy and code-review guidance: `SchedulerInbox` returns pending notifications oldest-first with shared in-memory injected tracking so each pending notification is returned by the external-message callback at most once per process until acknowledged, clears tracking on successful acknowledgement and notification-state teardown, keeps the pending-notification hint and wake descriptor refreshed for newly admitted notifications and acknowledgements, and retains existing durable store delivery semantics; the host acknowledgement callback accepts each batch ID independently, marks only that ID delivered, returns callback errors through libharness, and leaves failed acknowledgements pending without removing injected tracking; synthetic frames keep redacted top-level `text` and metadata including `completed_at` available for the libharness banner, with compact/full-frame JSON validity, metadata compaction, and oversized/special-character truncation tests; host fixtures cover `notificationColor` ANSI and plain output, oldest-first batching, single-request multiple synthetic messages, redaction, banner format, ack failure surfacing, and per-ID acknowledgement; comment-free sources, ownership `999:992` with directories `0770` and files `0660`, synchronized plan copies (`phase: 6`), and clean `git diff --check`. Verification: `bazel build //core/harness/... //core/scheduler:scheduler --jobs=1` passed (15 targets); `bazel test //core/harness:host_test //core/harness:host_binary_test //core/harness:scheduler_worker_test //core/harness:startup_test //core/scheduler:scheduler_test --jobs=1 --nocache_test_results --test_output=errors` passed 5/5; `bazel test //core/harness:notifications_test --jobs=1 --nocache_test_results --test_output=errors` passed 1/1. No open Critical or High defect.


## Phase P7 — Hue-lights end-to-end coverage and documentation — 2026-12-29

No defects found. Checked the Phase P7 diff in `/root/dev/hue-lights` (`core/harness/tests/e2e_test.rs`, `core/harness/BUILD.bazel`, `core/harness/README.md`, `core/scheduler/README.md`, and the synchronized plan copies) against the loaded code-review and philosophy guidance: loopback-mocked e2e tests cover three-notification oldest-first banner+frame display and separate synthetic messages in one plain non-TTY step with redaction, mid-turn notification admission displayed and injected at the next safe step without corrupting completed step output, a pending user prompt sharing one model step with notifications, failed-step retention with no duplicate injection and acknowledgement on the next successful step, one-shot no-display/no-ack behavior, and `notificationColor` ANSI block rendering through shared config JSON on a PTY with terminal restoration; existing notification e2e fixture uses EOF so interactive polling runs before exit; `libc` dependency added to the e2e test target; test helpers use deterministic timestamps, loopback servers, and cleanup; documentation updates match actual behavior; comment-free sources, ownership `999:992` with directories `0770` and files `0660`, synchronized plan copies (`phase: 7`), and clean `git diff --check`. Verification: `bazel build //core/harness/... //core/scheduler:scheduler --jobs=1` passed (15 targets); `bazel test //core/harness:e2e_test //core/harness:host_binary_test //core/harness:host_test //core/harness:scheduler_worker_test //core/scheduler:scheduler_test --jobs=1 --nocache_test_results --test_output=errors` passed 5/5. No open Critical or High defect.

## Phase P8 — Hue-lights full verification and defect audit — 2026-12-29

No defects found. Checked the final hue-lights P5-P7 diff and repository state in `/root/dev/hue-lights` (`AGENTS.md`, `third_party/libharness/pin.json`, `third_party/README.md`, `tools/smoke/libharness_smoke_test.rs`, `core/harness/BUILD.bazel`, `core/harness/README.md`, `core/scheduler/README.md`, `core/harness/src/notification_inbox.rs`, `core/harness/src/host/mod.rs`, `core/harness/src/host/notifications.rs`, `core/harness/tests/host_test.rs`, `core/harness/tests/e2e_test.rs`, `docs/plans/2026-12-29-notification-steer-display-and-color.md`, `docs/defects/2026-12-26-hue-lights.md`, and the `.ralph` plan/defect records) against the loaded code-review and philosophy guidance: `notificationColor` shared config, theme role, renderer block, and ANSI/plain behavior match the settled decisions; `SchedulerInbox` returns each pending notification once per process oldest-first, clears injected tracking on acknowledgement and teardown, and keeps the pending hint and wake fd correct; host acknowledgement is per-ID with redacted frames and `completed_at` metadata; e2e tests cover all acceptance scenarios with loopback mocks and deterministic fixtures; docs describe actual batch, ack, failure-retention, wake, and color behavior; all P5-P7 changed files and phase records have owner:group `999:992`, directories `0770`, files `0660`, comment-free sources (`//tools/lint/c:no_comments` and `//tools/lint/starlark:no_comments` pass), synchronized plan copies, complete defect-log history P1-P8, and clean `git diff --check`; no new hue-lights tag exists at HEAD (`git describe` `v0.1.9-3-g6fd4f4e`), `origin/main` and `github/main` remain at `e287044`, and no hue-lights push, tag, publish, or release occurred. Verification: `bazel build --remote_download_outputs=all --workspace_status_command=/bin/true //third_party/workspace-tools:workspace_status --jobs=1` passed (target up-to-date); `bazel build //... --jobs=1` passed (257 targets, 5,159 actions); `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors` passed 128/128; `bazel run //tools:verify --jobs=1` passed 128/128. Plan marked `status: complete` (`phase: 8`); committed locally in `/root/dev/hue-lights`. No open Critical or High defect.

## Phase P1 — libhue light read completeness and zigbee discovery diagnostic read — 2026-12-30

No defects found. Checked the Phase P1 diff in `/root/dev/hue-lights` (`core/libhue/src/models.rs`, `core/libhue/src/lib.rs`, `core/libhue/src/resources.rs`, `core/libhue/tests/models_test.rs`, `core/libhue/tests/resource_test.rs`, `core/tools/src/schema.rs`, `core/tools/tests/read_tools_test.rs`, `core/libhue/README.md`, `core/tools/README.md`, and the three harness test description expectations updated for the expanded allowlist) against the loaded philosophy and code-review guidance: all observed light fields decode through typed optional read models with accessors, missing and empty optional objects normalize to absent, malformed non-empty objects still fail, existing optional state normalization and compact light rows are unchanged, no writable light fields were added, `ZigbeeDeviceDiscoveryResource` decodes typed list/get and raw diagnostic reads with optional action support for older firmware, `DiagnosticResourceType::ALL`/parse/display include `zigbee_device_discovery` and the tool allowlist errors stay bounded without echoing rejected values, no new tool names were added, comment-free Rust sources, owner:group `999:992` with directories `0770` and files `0660`, synchronized plan copies (`phase: 1`), and clean `git diff --check`. Verification: `bazel build //core/libhue/... //core/tools/... --jobs=1` passed; `bazel test //core/libhue:models_test //core/libhue:resource_test //core/libhue:state_test //core/tools:read_tools_test --jobs=1 --nocache_test_results --test_output=errors` passed 4/4. No open Critical or High defect.

## Phase P2 — libhue room/zone lifecycle and group write models — 2026-12-30

No defects found. Checked the Phase P2 diff in `/root/dev/hue-lights` (`core/libhue/src/groups.rs`, `core/libhue/src/lib.rs`, `core/libhue/src/resources.rs`, `core/libhue/src/mutations.rs`, `core/libhue/src/scheduling.rs`, `core/libhue/BUILD.bazel`, `core/libhue/tests/state_test.rs`, `core/libhue/tests/mutation_test.rs`, `core/libhue/tests/resource_test.rs`, `core/libhue/tests/live_test.rs`, `core/libhue/README.md`, and the synchronized plan copies) against the loaded philosophy and code-review guidance: `RoomArchetype` exposes all 40 CLIP room archetypes with consistent snake_case serde, parse, display, and bounded validation errors; `GroupMetadataInput` validates name and appdata bounds, skips unset fields on serialization, and rejects unknown fields; `GroupCreate` requires metadata name and archetype, always serializes `children` (empty allowed), and rejects wrong child rtypes and duplicates per target kind; `GroupUpdate` requires at least one non-empty field and serializes only set fields; room children accept `device` only and zone children accept `light` only; new resource-specific reads and writes reuse `fetch_single` and shared mutation helpers with POST/PUT/DELETE target confirmation, not-found/error-envelope mapping, and application-key redaction; hermetic tests cover create/update/delete/get for both kinds, metadata validation, archetype rejection, child-type rejection, duplicate rejection, empty children, validation before any request, unconfirmed responses, and bridge error propagation; opt-in live mutation coverage restores the first room's original metadata and children and deletes temporary room/zone groups; documentation matches actual read/write methods and validation; all changed files are comment-free with owner:group `999:992`, directories `0770`, files `0660`, synchronized plan copies (`phase: 2`), and clean `git diff --check`. Verification: `bazel build //core/libhue/... --jobs=1` passed (11 targets); `bazel test //core/libhue:models_test //core/libhue:resource_test //core/libhue:mutation_test //core/libhue:state_test --jobs=1 --nocache_test_results --test_output=errors` passed 4/4. No open Critical or High defect.

## Phase P3 — core/tools group lifecycle tools — 2026-12-30

No defects found. Checked the Phase P3 diff in `/root/dev/hue-lights` (`core/tools/src/schema.rs`, `core/tools/src/backend.rs`, `core/tools/src/mutation_tools.rs`, `core/tools/src/lib.rs`, `core/tools/tests/mutation_tools_test.rs`, `core/tools/tests/read_tools_test.rs`, `core/tools/README.md`, and the synchronized plan copies) against the loaded philosophy and code-review guidance: `hue_create_group`, `hue_update_group`, and `hue_delete_group` schemas are strict with `additionalProperties: false`, create requires `kind` (`room`/`zone`) and metadata `name` with the 40-value local archetype enum, update requires non-empty metadata only, nested `group` selectors require exactly one of `id` or `name` plus optional `room`/`zone` kind, optional create `add` accepts up to 64 member selectors with required `light`/`device` kind and rejects zone device selectors and duplicate selectors, `allow_room_reassign` and `force` default false, and `request_id`/`verify` follow the shared write controls; handlers validate arguments before backend calls, reuse libhue `RoomArchetype`, `GroupMetadataInput`, `GroupCreate`, and `GroupUpdate` validation, avoid echoing rejected values, and emit the existing write/error envelopes with request-id echo; `HueBackend` exposes create/update/delete group lifecycle methods and verification variants with typed `GroupSelector`, `GroupMemberSelector`, `GroupMemberKind`, `GroupCreateRequest`, `GroupWriteState`/`GroupWriteResult`, and `group_delete_dependents_error` for dependent counts/IDs; result state carries optional metadata, children, detached children, and grouped-light ID while using existing write statuses; lifecycle tools use the existing write status and reason values with unchanged/no-change reserved for P4; fake-backend and schema tests cover tool order/count, metadata fields, selector parsing, create optional members, delete force, verification forwarding, request-id echo, detached-children/grouped-light state, validation failures without backend calls, and error envelopes; README tool table and API list match the implementation; comment-free Rust sources, owner:group `999:992` with directories `0770` and files `0660`, synchronized plan copies (`phase: 3`), and clean `git diff --check`. Verification: `bazel build //core/tools/... --jobs=1` passed (3 targets); `bazel test //core/tools:read_tools_test //core/tools:mutation_tools_test --jobs=1 --nocache_test_results --test_output=errors` passed 2/2. No open Critical or High defect.

## Phase P4 — core/tools membership tool and no-op result contract — 2026-12-30

No defects found. Checked the Phase P4 diff in `/root/dev/hue-lights` (`core/tools/src/backend.rs`, `core/tools/src/schema.rs`, `core/tools/src/mutation_tools.rs`, `core/tools/src/lib.rs`, `core/tools/tests/mutation_tools_test.rs`, `core/tools/README.md`, `core/harness/src/backend.rs`, and the synchronized plan copies) against the loaded philosophy and code-review guidance: `WriteStatus::Unchanged` serializes `unchanged`, stays non-failure with no failure category, and `WriteReason::NoChange` serializes `no_change` without changing existing write meanings; the harness scheduler status mapping handles the new variant; `hue_set_group_members` has a strict additional-properties-false schema with 1-32 targets, nested `group` selectors, optional `add`/`remove` arrays capped at 64, required member `kind` of `light`/`device`, per-target `allow_empty`/`allow_room_reassign` defaulting false, and shared `request_id`/`verify`; handler validation rejects non-objects, unknown fields, malformed selectors, empty target changes, duplicate members, add/remove overlap, duplicate targets, explicit-zone device selectors, invalid flags, invalid request IDs, and target/member bounds before any backend call without echoing rejected values; resolution-dependent checks and ordering stay with P6; the membership request/result model covers per-target deltas, flags, changed flag, added/removed/affected light IDs, device IDs, prior room IDs, affected scene/smart-scene/behavior-instance IDs, and grouped-light ID/presence, with no-op `unchanged`/`no_change` serialization and empty verification attempts; the backend trait exposes membership methods with verification forwarding and a non-leaking default unsupported error until P6; the handler emits per-target `results` with top-level `verified`/`status`/diagnostics/request-id echo and existing failure envelopes; fake-backend tests cover schema validation, multiple targets, member kinds, per-target flags, no-op serialization, request-id echo, result state builders, error envelopes, and validation without backend calls; README tool count (34), tool table, API list, schema constants, and membership/status documentation match the implementation; comment-free Rust sources, owner:group `999:992` with directories `0770` and files `0660`, synchronized plan copies (`phase: 4`), and clean `git diff --check`. Verification: `bazel build //core/tools/... --jobs=1` passed (3 targets); `bazel test //core/tools:read_tools_test //core/tools:mutation_tools_test --jobs=1 --nocache_test_results --test_output=errors` passed 2/2. No open Critical or High defect.

## Phase P5 — harness backend group lifecycle execution — 2026-12-30

### P5-01
- Severity: Low
- Category: Harness test expectations / model tool count
- Status: fixed
- Evidence: `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors` failed in `//core/harness:e2e_test`, `//core/harness:host_binary_test`, and `//core/harness:host_test` at their shared `assert_model_tool_definitions` helper with `left: 35, right: 31`; the harness now exposes 35 model tools (34 Hue tools plus build info) after the group tools were added in P3/P4.
- Description: Three harness test helpers still asserted the pre-group-tool model tool count, so the full repository gate failed even though the model tools were correctly exposed and the Phase P5 backend behavior was unaffected.
- Resolution or next step: Updated the three assertions from 31 to 35; reran the targeted harness suites (5/5), the full repository test gate (128/128), and `bazel run //tools:verify --jobs=1` (128/128), all passing.

Checked: Phase P5 diff in `/root/dev/hue-lights` (`core/harness/src/backend.rs`, `core/harness/src/service.rs`, `core/harness/tests/backend_test.rs`, `core/harness/tests/service_test.rs`, `core/harness/tests/host_test.rs`, `core/harness/tests/e2e_test.rs`, `core/harness/tests/host_binary_test.rs`, `core/harness/README.md`, both plan copies, and both defect logs) against the loaded philosophy and code-review guidance: group selectors resolve by ID or case-insensitive exact name/kind from the store with bounded candidate errors that never echo rejected selector values; create/update/delete call libhue group helpers through `HueService`; create always sends metadata and children, maps room lights to owning devices with deduplication, rejects zone devices and room reassignment without `allow_room_reassign`; update sends metadata only and rejects children; delete refreshes all resources before preflight, checks scenes, smart scenes, and behavior instances for group references, refuses unless `force` is true with dependent counts and IDs, allows non-empty deletes, and reports detached children and grouped-light ID; all three use the shared SSE-primary/live-GET-fallback `execute_resource_write` pipeline with verification controls and request-id echo at the tool boundary; hermetic tests cover success, mapping, empty creates, selector/name ambiguity, validation without writes, dependent refusal and forced delete, SSE confirmation, and disconnected fallback; `core/harness/README.md` documents the lifecycle behavior; comment-free Rust sources, owner:group `999:992` with directories `0770` and files `0660`, synchronized plan copies (`phase: 5`), and clean `git diff --check`. Verification: `bazel build //core/harness/... --jobs=1` passed (14 targets); `bazel test //core/harness:backend_test //core/harness:service_test //core/harness:host_test //core/harness:e2e_test //core/harness:host_binary_test --jobs=1 --nocache_test_results --test_output=errors` passed 5/5; `bazel build //... --jobs=1` passed (257 targets); `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors` passed 128/128; `bazel run //tools:verify --jobs=1` passed 128/128. No open Critical or High defect.

## Phase P6 — harness backend membership execution — 2026-12-30

No defects found. Checked the Phase P6 diff in `/root/dev/hue-lights` (`core/harness/src/backend.rs`, `core/harness/tests/backend_test.rs`, `core/harness/tests/live_test.rs`, `core/harness/README.md`, both plan copies, and both defect logs) against the loaded philosophy and code-review guidance: `set_group_members` resolves each target against live room/zone data before any write, resolves member selectors by ID or case-insensitive exact name and kind with bounded candidate errors that never echo rejected values, maps room lights to owner devices and collapses duplicate devices while reporting every affected light ID, rejects zone device selectors, non-member removals, and resolved add/remove overlaps, preserves existing children order and appends adds, and enforces per-target `allow_empty` and `allow_room_reassign` (reporting the prior room in the refusal and result state); no-op targets return `unchanged`/`no_change` with empty verification attempts and no PUT; accepted targets send the full replacement `children` list through libhue room/zone update methods sequentially under one shared confirmation deadline; confirmation compares `children` as a set and checks grouped-light presence through SSE events with disconnected live-list fallback, reporting pre/expected/post state, light, device, prior-room, affected scene/smart-scene/behavior-instance IDs, and grouped-light ID/presence; post-write mismatch or concurrent clobber returns an unverified result with diagnostics and no automatic rollback; hermetic tests cover room light-to-device mapping, zone device rejection, name resolution and ambiguity, live pre-read versus stale cache, batch sequential writes, no-op no-PUT, both safety gates and flags, clobber detection, grouped-light presence failure, affected IDs, SSE confirmation, and disconnected fallback; opt-in live mutation coverage restores the room's original membership; README documents the membership behavior; comment-free Rust sources, owner:group `999:992` with directories `0770` and files `0660`, synchronized plan copies (`phase: 6`), and clean `git diff --check`. Verification: `bazel build //core/harness/... --jobs=1` passed (14 targets); `bazel test //core/harness:backend_test //core/harness:store_test //core/harness:host_test --jobs=1 --nocache_test_results --test_output=errors` passed 3/3. No open Critical or High defect.

## Phase P7 — end-to-end coverage, documentation, full verification, and plan close — 2026-12-30

No defects found. Checked the Phase P7 diff in `/root/dev/hue-lights` (`core/harness/tests/e2e_test.rs`, `core/harness/tests/host_test.rs`, `core/harness/tests/host_binary_test.rs`, `core/harness/README.md`, `core/tools/README.md`, both plan copies, and both defect logs) against the loaded code-review and philosophy guidance: all four group tools are exposed with strict schema assertions in the e2e, host, and host-binary harness tests; the host validation test proves malformed group arguments return validation envelopes without bridge POST/PUT/DELETE requests; the e2e mock bridge supports room/zone POST/PUT/DELETE with synthetic add/update/delete events and `zigbee_device_discovery` reads, and the e2e lifecycle test covers create with room light-to-device mapping, metadata-only update, membership replacement with affected IDs and grouped-light presence, no-op `unchanged`/`no_change` without a PUT, `allow_empty` rejection, dependent-delete refusal with scene/smart-scene IDs, forced non-empty delete with detached children and grouped-light ID, request-id echo, and secret redaction in output and state logs; the diagnostic e2e test covers typed get/list and allowlist rejection without adding tools; harness tool counts (34 Hue tools, 35 model tools) and capability-limit text match the implementation; test-only `maxToolRounds` widening applies solely to the two long multi-round e2e tests; comment-free Rust sources, ownership `999:992` with directories `0770` and files `0660`, synchronized plan copies (`status: complete`, `phase: 7`), and clean `git diff --check`. Verification: `bazel build //... --jobs=1` passed (257 targets); `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors` passed 128/128; `bazel run //tools:verify --jobs=1` passed 128/128. No open Critical or High defect.

## Phase P1 — pin mdns-sd and its dependency closure — 2026-12-31

No defects found. Checked the Phase P1 diff in `/root/dev/hue-lights` (`third_party/{mdns_sd,fastrand,flume,if_addrs,socket_pktinfo,spin}/`, `MODULE.bazel`, `third_party/README.md`, synchronized plan copies) against the pinned-crate contract: all six crates are source-only pins with `pin.json` matching upstream archive basename, SHA-256, strip prefix, and license; module extensions use Bazel-native `ctx.download_and_extract` only, no Cargo/build scripts or host tools; rendered BUILD files explicitly declare required features and dependencies (`fastrand`, `flume` with `spin`, `if_addrs`, `socket_pktinfo`, `mdns_sd` with `async`); existing `mio`, `socket2`, and `log` pins remain compatible; module extensions are wired in `MODULE.bazel`; new files are comment-free and ownership/modes are `999:992` with `0770` directories and `0660` files. Verification: `bazel build @mdns_sd//:mdns_sd @fastrand//:fastrand @flume//:flume @if_addrs//:if_addrs @socket_pktinfo//:socket_pktinfo @spin//:spin --jobs=1` passed (6 targets); `bazel test //third_party:third_party_verification //third_party:verifier_test //third_party:pin_overlay_test --jobs=1 --nocache_test_results --test_output=errors` passed 96/96. No open Critical or High defect.

## Phase P2 — pin rmcp protocol and schema support closure — 2026-12-31

### P2-01
- Severity: Low
- Category: Third-party verifier inputs / pinned overlay declaration
- Status: fixed
- Evidence: the initial `bazel test //third_party:third_party_verification //third_party:verifier_test //third_party:pin_overlay_test --jobs=1 --nocache_test_results --test_output=errors` run failed in `//third_party:verify_unicode_general_category` with `exports_files entry "overlays/category.rs" does not exist next to the BUILD file`.
- Description: the new `unicode_general_category` pin renders and exports a committed overlay, but the verifier `overrides` map in `third_party/BUILD.bazel` did not declare that overlay in the test inputs, so it was absent from the test runfiles.
- Resolution or next step: added the `unicode_general_category` override with the overlay path; the final third-party suite passed 113/113.

Checked: Phase P2 diff in `/root/dev/hue-lights` (`third_party/{rmcp,rmcp_macros,pastey,schemars,schemars_derive,dyn_clone,ref_cast,ref_cast_impl,serde_derive_internals,thiserror,thiserror_impl,unicode_general_category,darling,darling_core,darling_macro,ident_case,strsim}/`, `third_party/{base64,syn}/`, `MODULE.bazel`, `third_party/BUILD.bazel`, `third_party/README.md`, both plan copies, and both defect logs) against the pinned-crate contract and code-review guidance: every new pin is source-only with `pin.json` matching upstream archive basename, SHA-256, strip prefix, and license; module extensions use Bazel-native `ctx.download_and_extract` only with no Cargo, build scripts, or host tools; `ref_cast`, `thiserror`, and `unicode_general_category` replace build-script source generation with committed patches/overlays rendered through `//third_party:pin_overlay.bzl`; the `rmcp` generated BUILD declares the minimal server feature set plus the implicit `base64` and `uuid` features with full feature check-cfg values and does not enable client, auth, reqwest, chrono, or skill-digest; `rmcp_macros`, `schemars`, and `thiserror` build against the pinned proc-macro stack; the shared `base64` pin moves to the version required by the server-side-http feature and the shared `syn` pin enables the features required by the macro crates; existing `reqwest` and `hyper_util` targets still build; module extensions are wired in `MODULE.bazel`; new files are comment-free with owner:group `999:992`, directories `0770`, and files `0660`; no version numbers were added to documentation. Verification: `bazel build @rmcp_macros//:rmcp_macros @schemars//:schemars @thiserror//:thiserror @pastey//:pastey @schemars_derive//:schemars_derive @dyn_clone//:dyn_clone @ref_cast//:ref_cast @ref_cast_impl//:ref_cast_impl @serde_derive_internals//:serde_derive_internals @thiserror_impl//:thiserror_impl @unicode_general_category//:unicode_general_category @darling//:darling @darling_core//:darling_core @darling_macro//:darling_macro @ident_case//:ident_case @strsim//:strsim @base64//:base64 --jobs=1` passed (17 targets); `bazel query @rmcp//:rmcp` passed; `bazel build @reqwest//:reqwest @hyper_util//:hyper_util --jobs=1` passed; `bazel test //third_party:third_party_verification //third_party:verifier_test //third_party:pin_overlay_test --jobs=1 --nocache_test_results --test_output=errors` passed 113/113. No open Critical or High defect.

## Phase P3 — complete rmcp runtime closure and verify pinned builds — 2026-12-31

### P3-01
- Severity: Low
- Category: Test environment / verification tool concurrency
- Status: deferred
- Evidence: The first `bazel run //tools:verify --jobs=1` run passed the `bazel build //...` step but its inner `bazel test //third_party/... //core/... //tools/...` failed `//core/harness:backend_test` (three read-source/timing assertions) and `//core/harness:host_binary_test` (four PTY/tool-count assertions) while Bazel executed actions concurrently. `bazel test //core/harness:backend_test //core/harness:host_binary_test --jobs=1 --nocache_test_results --test_output=errors` passed 2/2, and a rerun of `bazel run //tools:verify --jobs=1` reported 167 tests pass.
- Description: `tools/verify.go` invokes its inner `bazel build` and `bazel test` commands without forwarding `--jobs=1`, so the full verification gate can run heavy timing-sensitive harness tests concurrently and produce transient failures; the Phase P3 pin changes do not alter the failing assertions.
- Resolution or next step: Reran the failing harness tests serially with `--jobs=1` and reran the verification gate, which passed. A later tooling change could forward `--jobs=1` or accept Bazel flags in `tools/verify.go`; it was left unchanged in Phase P3 to preserve unrelated behavior.

Checked: Phase P3 diff in `/root/dev/hue-lights` (`third_party/{async_trait,chacha20,futures,futures_executor,futures_io,futures_macro,getrandom_04,jiff,jiff_core,rand,rand_core,sse_stream,tokio_macros,tokio_stream,tracing_attributes,uuid}/`, `third_party/{futures_channel,futures_task,futures_util,indexmap,rmcp,serde,serde_core,syn,tokio,tracing}/`, `MODULE.bazel`, `MODULE.bazel.lock`, `third_party/README.md`, both plan copies, and both defect logs) against the pinned-crate contract and code-review guidance: every new pin is source-only with `pin.json` matching upstream archive basename, SHA-256, strip prefix, and license; module extensions use Bazel-native `ctx.download_and_extract` only with no Cargo, build scripts, or host tools; `rmcp` builds against the complete runtime/transport dependency closure and its `BUILD` declares the server feature set with Cargo-aligned features and check-cfg values; `jiff` aliases `jiff_core` as `jcore` and includes its committed documentation compile data, `getrandom_04` enables only the `sys_rng` backend without running its build script, and `tracing` enables `attributes` with the new `tracing_attributes` pin; shared pin changes preserve existing consumers, including `serde`/`serde_core` `rc`, `indexmap` serde support, `tokio` macros, `syn` `visit-mut`, and the `futures` stack features; `third_party/README.md` documents the closure without dependency versions; sources are comment-free, new files use owner:group `999:992` with directories `0770` and files `0660`, and the plan copies are synchronized (`phase: 3`). Verification: `bazel build @rmcp//:rmcp @mdns_sd//:mdns_sd --jobs=1` passed; `bazel test //third_party:third_party_verification //third_party:verifier_test //third_party:pin_overlay_test --jobs=1 --nocache_test_results --test_output=errors` passed 129/129; `bazel test //core/harness:backend_test //core/harness:host_binary_test --jobs=1 --nocache_test_results --test_output=errors` passed 2/2; `bazel run //tools:verify --jobs=1` passed 167/167 on rerun. No open Critical or High defect.

## Phase P4 — scheduler origin metadata and notification provenance — 2026-12-31

No defects found. Checked the Phase P4 diff in `/root/dev/hue-lights` (`core/scheduler/src/{model,control,engine}.rs`, `core/scheduler/tests/scheduler_test.rs`, `core/scheduler/README.md`, `core/tools/tests/mutation_tools_test.rs`, `core/harness/tests/backend_test.rs`, both plan copies, and both defect logs) against the scheduler origin contract, code-review guidance, and repository rules: `ScheduledJobOrigin` is optional and serde-defaulted with absent values omitted so old stores load and harness jobs stay origin-free; session IDs are bounded non-empty strings with control-character rejection that never echoes rejected values; origin validation runs before host work on create and during store validation; creation exposes `with_origin` and `with_origin_session_id` seams without changing tool schemas; terminal notification metadata includes optional bounded `origin_session_id` and preserves the existing metadata cap, retention, and ordering; compact and detail job views and `hue_list_scheduled` output omit origin; tests cover old-store loading, round-trip, rejection bounds, notification metadata presence and absence, harness compatibility, and unchanged tool output; sources are comment-free, changed files keep owner:group `999:992` and mode `0660`, and documentation adds no dependency, crate, or tool version numbers. Verification: `bazel build //core/scheduler/... //core/harness/... //core/tools/... --jobs=1` passed; `bazel test //core/scheduler/... //core/tools:read_tools_test //core/tools:mutation_tools_test //core/harness:backend_test //core/harness:store_test --jobs=1 --nocache_test_results --test_output=errors` passed 5/5; `bazel test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 2/2. No open Critical or High defect.

## Phase P5 — core/mcp crate and MCP server runtime — 2026-12-31

### P5-01
- Severity: Low
- Category: Third-party pin closure / HTTP server dependency
- Status: fixed
- Evidence: Enabling the `hyper` `server` feature for `core/mcp` failed compilation with `error[E0432]: unresolved import httpdate` in `src/common/date.rs`.
- Description: The pinned `hyper` server feature requires the optional `httpdate` crate, which had no source-only pin in the repository.
- Resolution or next step: Added `third_party/httpdate/` with a source-only pin and module extension, wired it into `MODULE.bazel`, added `@httpdate//:httpdate` to the generated `hyper` BUILD dependencies, and documented it in `third_party/README.md`. The third-party verification suite passed 130/130.

### P5-02
- Severity: Low
- Category: Server runtime / request progress
- Status: fixed
- Evidence: Initial `core/mcp:mcp_test` runs timed out reading HTTP responses because the accept loop never progressed under the single-thread current-thread runtime once `Server::start` returned from `block_on`.
- Description: The MCP HTTP accept loop must run on a runtime with active worker threads while the harness and signal wait loop run on the startup thread.
- Resolution or next step: Switched `Server::start` to a multi-thread Tokio runtime with two worker threads, enabled the shared `tokio` pin's `rt-multi-thread` feature, and retained bounded runtime shutdown. The MCP tests pass.

### P5-03
- Severity: Low
- Category: MCP test client / required protocol headers
- Status: fixed
- Evidence: The raw JSON-RPC test client received HTTP 400 `{"code":-32020,"message":"missing required Mcp-Method header"}`.
- Description: Protocol 2026-07-28 stateless requests require the SEP-2243 `Mcp-Method` header and `tools/call` requests also require `Mcp-Name`; the test client omitted them.
- Resolution or next step: Updated the raw test client to send matching headers derived from the JSON-RPC body. The MCP tests pass.

### P5-04
- Severity: Low
- Category: Harness execution path / metrics and origin decoration
- Status: fixed
- Evidence: The first redaction/tool-metrics test found no `hue_list_lights` record in `tool-metrics.jsonl` because `core/mcp` called `hue_tools::execute_tool` directly instead of the harness `ToolExecutor`.
- Description: Direct tool execution bypassed the harness metrics logger, and origin-decorating the backend only inside `core/mcp` duplicated backend forwarding outside the shared harness path.
- Resolution or next step: Moved the origin-decorating `HueBackend` wrapper into `core/harness` and added `ToolExecutor::execute_json_with_job_origin`, which logs metrics through the existing executor path; `core/mcp` now calls the harness tool executor and serializes tool execution with a bounded single-permit gate to protect shared metrics state. The MCP tests cover metrics logging, redaction, and origin stamping.

Checked: Phase P5 diff in `/root/dev/hue-lights` (`core/mcp/`, `core/harness/src/origin_backend.rs`, `core/harness/src/tool_metrics.rs`, `core/harness/src/lib.rs`, `core/harness/BUILD.bazel`, `third_party/httpdate/`, `third_party/hyper/hyper-module-extension.bzl`, `third_party/tokio/tokio-module-extension.bzl`, `third_party/README.md`, `MODULE.bazel`, both plan copies, and both defect logs) against the loaded code-philosophy, concurrency-philosophy, api-contracts-philosophy, code-review, and repository rules: the standalone binary depends on `hue_harness_core` without `libharness`; CLI/env parsing resolves `--bridge`, `HUE_BRIDGE_HOST`, then SSDP and fails fast nonzero on invalid arguments, missing/invalid trust values, path resolution errors, and loopback bind failures; the server binds `127.0.0.1` ephemeral port, serves only `/mcp`, advertises MCP 2026-07-28 tools capability, returns unchanged `hue_tools` definitions, runs tool calls through `ToolExecutor`, emits one harness JSON text block with `isError` and no `structuredContent`, redacts the application key in tool results and state logs, and keeps session IDs out of tool results and logs while stamping valid `_meta["ai.opencode/sessionID"]` origins on `hue_set_at` jobs; tool execution is serialized and shutdown bounds connection draining, accept joining, harness shutdown, and runtime shutdown; tests use committed TLS fixtures, loopback mocks, raw HTTP, and cleanup temp directories; new `httpdate` is a source-only pin with matching archive SHA-256 and Bazel-native download, hyper/tokio feature changes keep existing closures building, all changed files are comment-free with owner:group `999:992`, directories `0770`, files `0660`, synchronized plan copies (`phase: 5`), and clean `git diff --check`. Verification: `bazel build //core/mcp/... --jobs=1` passed (5 targets); `bazel test //core/mcp/... --jobs=1 --nocache_test_results --test_output=errors` passed 2/2; `bazel test //third_party:third_party_verification //third_party:verifier_test //third_party:pin_overlay_test --jobs=1 --nocache_test_results --test_output=errors` passed 130/130; `bazel test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 2/2. No open Critical or High defect.

## Phase P6 — mDNS service advertisement — 2026-12-31

No defects found. Checked the Phase P6 diff in `/root/dev/hue-lights` (`core/mcp/src/advertisement.rs`, `core/mcp/src/lib.rs`, `core/mcp/src/server.rs`, `core/mcp/tests/mcp_test.rs`, `core/mcp/tests/advertisement_test.rs`, `core/mcp/BUILD.bazel`, `core/mcp/README.md`, both plan copies, and both defect logs) against the loaded code-philosophy, api-contracts-philosophy, internal-logic-philosophy, concurrency-philosophy, testing-philosophy, code-review, and repository rules: the advertiser abstraction registers the settled identity (`_hue-lights-mcp._tcp.local.`, instance `Hue Lights MCP`, TXT `path=/mcp` and `v=1`) with the bound loopback port and no bridge address, application key, or certificate fingerprint; registration runs only after owner lock, bridge seed, SSE listener, scheduler worker, and loopback HTTP bind succeed, and registration failure aborts startup with cleanup of the listener, harness, scheduler owner lock, and runtime; graceful shutdown and drop unregister the advertisement, with bounded waits on daemon unregister and shutdown and idempotent stop; `MdnsAdvertiser` uses the pinned `mdns_sd` crate with the converted service record; hermetic fake-advertiser tests cover the exact record, seed/bind success before advertisement, shutdown and drop unregistration, registration-failure cleanup, and skipped registration on HTTP bind, bridge seed, scheduler lock, and scheduler recovery failures; the opt-in `HUE_MCP_LIVE_MDNS=1` integration test is excluded from the default gate and bounded by timeouts; no comments were added; new files use owner:group `999:992` with mode `0660`; documentation adds no dependency, crate, or tool version numbers; and `git diff --check` is clean. Verification: `bazel build //core/mcp/... --jobs=1` passed (6 targets); `bazel test //core/mcp/... --jobs=1 --nocache_test_results --test_output=errors` passed 3/3; `bazel test //core/mcp:advertisement_test --jobs=1 --nocache_test_results --test_output=errors --test_env=HUE_MCP_LIVE_MDNS=1 --test_timeout=60` passed 1/1; `bazel test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 2/2. No open Critical or High defect.

## Phase P7 — MCP Events protocol surface and stream contract — 2026-12-31

### P7-01
- Severity: Medium
- Category: API contract / event payload schema
- Status: fixed
- Evidence: Self-review of `core/mcp/src/events.rs` compared the initial payload schema with the settled plan contract in the Phase P7 prompt (`hue.scheduled_job.finished` payload reuses the harness notification frame fields plus top-level `session_id` and `description`). The first implementation nested the frame under `frame` and added an unrequested `created_at_ms` field.
- Description: Event consumers must see the agreed payload shape; a nested frame and extra field would make the published event schema diverge from the settled contract and the OpenCode fixture.
- Resolution or next step: Changed `EventRecord::scheduled_job_finished` and `payloadSchema` to emit top-level `session_id`, `description`, `id`, `source`, `kind`, `text`, and `metadata`; updated the OpenCode fixture, tests, and README accordingly. `bazel test //core/mcp:events_test --jobs=1 --nocache_test_results --test_output=errors` passed.

### P7-02
- Severity: Medium
- Category: Stream cancellation / request identifier handling
- Status: fixed
- Evidence: Self-review of `request_key_from_request_id` showed string and numeric JSON-RPC request ids mapped to the same key (`"11"` and `11` both became `"11"`), so a cancellation notification for one id could cancel the other subscription.
- Description: JSON-RPC distinguishes numeric and string request ids; stream cancellation lookup must preserve that distinction and reject malformed cancellation notifications that are not JSON-RPC 2.0 notifications.
- Resolution or next step: Prefixed request keys with type tags (`s:`, `n:`, `j:`) and required `jsonrpc == "2.0"` before intercepting `notifications/cancelled`; added a regression assertion distinguishing numeric and string ids. `bazel test //core/mcp:events_test --jobs=1 --nocache_test_results --test_output=errors` passed.

Checked: Phase P7 diff in `/root/dev/hue-lights` (`core/mcp/src/events.rs`, `core/mcp/src/lib.rs`, `core/mcp/src/server.rs`, `core/mcp/tests/events_test.rs`, `core/mcp/tests/fixtures/events_opencode_2_6_7.json`, `core/mcp/BUILD.bazel`, `core/mcp/README.md`, both plan copies, and both defect logs) against the loaded code-philosophy, api-contracts-philosophy, internal-logic-philosophy, data-schema-philosophy, concurrency-philosophy, testing-philosophy, code-review, and repository rules: `server/discover` advertises `capabilities.extensions["io.modelcontextprotocol/events"] = {"events":{"types":["hue.scheduled_job.finished"]}}` on protocol 2026-07-28; `events/list` returns one stable event type with strict bounded `session_id` input schema and top-level payload schema, compatible with OpenCode's pagination shape; `events/stream` validates event name and arguments, filters by session id, sends active/event/heartbeat/terminated notifications matching the committed OpenCode fixture shapes and subscription metadata, intercepts `notifications/cancelled` with typed request keys, and cleans subscriptions on cancellation, disconnect, overflow, and hub shutdown; per-stream channel capacity and subscriber count are bounded, notification and metadata sizes are bounded and validated without echoing rejected values, heartbeat timing is configurable for tests with a fixed production grant, and no replay is faked; sources are comment-free, new files use owner:group `999:992` with directories `0770` and files `0660`, documentation adds no dependency, crate, or tool version numbers, and `git diff --check` is clean. Verification: `bazel build //core/mcp/... --jobs=1` passed (7 targets); `bazel test //core/mcp/... --jobs=1 --nocache_test_results --test_output=errors` passed 4/4; `bazel test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 2/2. No open Critical or High defect.

## Phase P8 — scheduler notifier, event replay, and origin routing — 2026-12-31

### P8-01
- Severity: Medium
- Category: Event stream state / gap truncation versus termination
- Status: fixed
- Evidence: Self-review of `core/mcp/src/events.rs` found the P7 `EventsHub::publish`, `cancel_request`, `shutdown`, and termination checks treated the `truncated` flag as terminal because queue overflow set it together with `terminated`, so an `active` notification with `truncated: true` for a pruned requested cursor would have stopped live event delivery and misreported the stream as terminated.
- Description: P8 uses `active` `truncated: true` to report a pruned requested cursor while keeping the stream live; gap truncation must not terminate the subscription or block later matching events.
- Resolution or next step: Separated the informational gap flag from terminal overflow/cancellation, kept `publish` and `replay` live while the gap flag is set, and added the `events_hub_replay_truncation_keeps_stream_live` regression test. `bazel test //core/mcp:events_test --jobs=1 --nocache_test_results --test_output=errors` passed.

### P8-02
- Severity: Medium
- Category: Event frame bounds / shared notification frame builder
- Status: fixed
- Evidence: Self-review of the Phase P8 frame path found the harness frame builder defaults (`65_536` byte frame, `32_768` byte text, `16_384` byte metadata) differ from the `hue.scheduled_job.finished` event record limits (`32_768` byte data, `16_384` byte text, `16_384` byte metadata), so reusing the defaults would make `EventRecord::scheduled_job_finished` reject large valid scheduler notifications and drop their events.
- Description: The notifier must build bounded harness-compatible frames that always fit the event data, text, and metadata limits without duplicating the redaction and compaction logic.
- Resolution or next step: Moved the frame builder into `hue_harness_core` as `notification_frame` with configurable `NotificationFrameLimits`, kept the harness default unchanged, and made `core/mcp` build event frames with event limits that leave headroom for description and session_id; updated the harness `notifications_test` target and added `notifier_redacts_text_and_bounds_event_frame` coverage. `bazel test //core/harness:notifications_test //core/mcp:notifier_test --jobs=1 --nocache_test_results --test_output=errors` passed.

Checked: Phase P8 diff in `/root/dev/hue-lights` (`core/harness/src/notification_frame.rs`, `core/harness/src/host/mod.rs`, `core/harness/src/host/notifications.rs`, `core/harness/src/lib.rs`, `core/harness/BUILD.bazel`, `core/mcp/src/notifier.rs`, `core/mcp/src/events.rs`, `core/mcp/src/lib.rs`, `core/mcp/src/server.rs`, `core/mcp/tests/notifier_test.rs`, `core/mcp/tests/events_test.rs`, `core/mcp/tests/fixtures/events_opencode_2_6_7.json`, `core/mcp/BUILD.bazel`, `core/mcp/README.md`, both plan copies, and both defect logs) against the loaded code-philosophy, api-contracts-philosophy, internal-logic-philosophy, data-schema-philosophy, concurrency-philosophy, testing-philosophy, code-review, and repository rules: scheduler notifications remain the durable event source and replay store with notification IDs as event IDs and cursors, no new state file, existing scheduler retention bounds enforced, retained pending and delivered notifications replayed in stable order, duplicate event IDs safe, and pruned requested cursors reported as `active` `truncated: true` while the stream stays live; the notifier waits on the store wake generation with a bounded poll fallback, processes pending notifications oldest-first, acknowledges no-origin and malformed-origin jobs without events, publishes matching-session events only to active streams before acknowledging, leaves origin notifications pending without subscribers for later replay, bounds queues/subscribers/frames, redacts the application key in text and metadata, and shuts down cleanly before harness shutdown without racing scheduler store updates; stream replay loads and acknowledges through blocking tasks, enqueues replay before acknowledging pending notifications, and skips acknowledgement when the subscription is no longer live; event frames reuse the shared harness frame builder with configurable event limits and sanitize control characters; sources are comment-free, new files use owner:group `999:992` with files `0660`, documentation adds no dependency, crate, or tool version numbers, and `git diff --check` is clean. Verification: `bazel build //core/mcp/... --jobs=1` passed (8 targets); `bazel test //core/mcp/... --jobs=1 --nocache_test_results --test_output=errors` passed 5/5; `bazel test //core/mcp:events_test //core/mcp:notifier_test --jobs=1 --nocache_test_results --test_output=errors` passed 2/2; `bazel test //core/harness:notifications_test //core/harness:host_test //core/harness:host_binary_test //core/harness:e2e_test --jobs=1 --nocache_test_results --test_output=errors` passed 4/4; `bazel test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 2/2. No open Critical or High defect.

## Phase P9 — OpenCode plugin mDNS resolver and server registration — 2026-12-31

No defects found. Checked the Phase P9 diff in `/root/dev/hue-lights` (`tools/dot-opencode/plugins/hue-lights-mcp/`, `tools/dot-opencode/BUILD.bazel`, `tools/dot-opencode/README.md`, both plan copies, and both defect logs) against the loaded code-philosophy, api-contracts-philosophy, internal-logic-philosophy, concurrency-philosophy, testing-philosophy, code-review, and repository rules: the plugin adds no npm dependency or helper binary and bundles through `opencode_bundle` like the release plugin; `resolver.ts` uses `node:dgram` with bounded per-query timeout, attempts, retry delay, packet/name/record/pointer limits, queries PTR/SRV/TXT/A for the advertised service, validates instance `Hue Lights MCP` and TXT `path=/mcp`/`v=1` without echoing malformed values, and builds `http://127.0.0.1:<SRV-port>/mcp` from the SRV port while ignoring the resolved A address; `discovery.ts` performs non-blocking retry-until-found, periodic re-resolution, URL-change notifications only, abortable waits, and generation-guarded timer cleanup; `index.ts` registers a synchronous `ctx.mcp.transform` for remote server `hue-lights` with protocol `2026-07-28`, removes it when no URL is discovered, calls `ctx.mcp.reload()` only when the URL changes, and returns a scope cleanup that stops discovery and disposes the transform registration; tests use mocked sockets, scheduler, and plugin context with deterministic scheduling and cover parsing, retry/cancellation bounds, TXT and instance rejection, retry/refresh/reload behavior, unchanged URL no reload, and disposal; new files are comment-free with owner:group `999:992`, directories `0770`, files `0660`, docs add no dependency/crate/tool version numbers, and `git diff --check` is clean. Verification: `bazel build //tools/dot-opencode/plugins/hue-lights-mcp/... --jobs=1` passed (4 targets); `bazel test //tools/dot-opencode/plugins/hue-lights-mcp/... //tools/dot-opencode/... --jobs=1 --nocache_test_results --test_output=errors` passed 5/5; `bazel test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 2/2. No open Critical or High defect.

## Phase P10 — per-session automation instruction and cleanup — 2026-12-31

No defects found. Checked the Phase P10 diff in `/root/dev/hue-lights` (`core/opencode-plugin/hue-lights-mcp/automation.ts`, `core/opencode-plugin/hue-lights-mcp/index.ts`, `core/opencode-plugin/hue-lights-mcp/automation.test.ts`, `core/opencode-plugin/hue-lights-mcp/test_support.ts`, `core/opencode-plugin/hue-lights-mcp/BUILD.bazel`, `core/opencode-plugin/hue-lights-mcp/bundle_test.go`, `core/opencode-plugin/hue-lights-mcp/README.md`, both plan copies, and both defect logs) against the loaded code-philosophy, api-contracts-philosophy, internal-logic-philosophy, concurrency-philosophy, testing-philosophy, code-review, and repository rules: the confirmed OpenCode model-facing tool is `automation_create` (`tools.automation.create` in Code Mode) and its request uses `name`, event `trigger`, and prompt `action`; the context hook injects one system part containing only the exact session ID and exact request while `automation.list({ sessionID })` has no matching Hue watch, does not inject when one exists, and tolerates list failures and malformed listings; the request name is `hue-lights scheduled jobs <sessionID>`, the event trigger is server `hue-lights`, event `hue.scheduled_job.finished`, args `{ session_id }`, and the prompt action uses the agreed prompt text with the default owning-session target; `session.deleted` cleanup lists by the deleted session's directory and removes only Hue-named watches with the matching trigger for that session, leaving unrelated automations intact and isolating list/delete failures; the hook registration, event subscription, discovery timers, and transform registration are scope-owned and disposed on plugin reload; tests use mocked plugin context, session, automation service, and event stream with deterministic scheduling and cover injection, request shape, existing-watch suppression, idempotence, failures, naming, cleanup scope, and disposal; sources are comment-free, new files use owner:group `999:992` with files `0660`, documentation adds no dependency, crate, or tool version numbers, and `git diff --check` is clean. Verification: `bazel build //core/opencode-plugin/hue-lights-mcp/... --jobs=1` passed (13 targets); `bazel test //core/opencode-plugin/hue-lights-mcp/... //tools/dot-opencode/... --jobs=1 --nocache_test_results --test_output=errors` passed 5/5; `bazel test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 2/2. No open Critical or High defect.

## Phase P11 — container image and release binary — 2026-12-31

### P11-01
- Severity: Low
- Category: Verification / release stamping gate
- Status: blocked
- Evidence: `bazel build --config=release --jobs=1 //core/mcp:hue-lights-mcp-container.tar` failed in `BazelWorkspaceStatusAction stable-status.txt` with `workspace_status: current branch is 'hue-mcp/p11-container-image-release-binary'; expected 'main'`, `no tag points at HEAD; expected exactly one annotated tag`, `working tree is not clean: 3 tracked change(s), 1 untracked file(s)`, and differing `refs/heads/main` on `github` and `origin`. Re-running with `--workspace_status_command=./bazel-bin/third_party/workspace-tools/workspace_status` passed and built `bazel-bin/core/mcp/hue_lights_mcp_tarball/tarball.tar`.
- Description: The repository's release configuration intentionally requires a clean tagged `main` commit synced to both remotes. Phase P11 runs on a dirty feature branch before the stacked PRs merge, so the literal stamped release-config command cannot succeed during this phase.
- Resolution or next step: Verified the release-config target with the unstamped pinned workspace-status command; rerun the literal stamped command during the release workflow on `main` after the MCP stack merges. This is environment-blocked, not an implementation defect; no open Critical or High defect.

Checked: Phase P11 diff in `/root/dev/hue-lights` (`MODULE.bazel`, `MODULE.bazel.lock`, `core/mcp/BUILD.bazel`, `core/mcp/tests/image_test.go`, `core/mcp/README.md`, both plan copies, and both defect logs) against the loaded code-philosophy, api-contracts-philosophy, internal-logic-philosophy, testing-philosophy, code-review, and repository rules: the `rules_oci` BCR module is declared as a normal `bazel_dep` with lockfile resolution and no vendored pin or build-script/host-tool action; the scratch `oci_image` takes only the `pkg_tar` layer with `/bin/hue-lights-mcp` mode `0755`, empty `/state` and `/data` directories, Linux/arm64 metadata, `/bin/hue-lights-mcp` entrypoint, and `XDG_STATE_HOME=/state`/`XDG_DATA_HOME=/data` defaults; `oci_load` tags the Docker archive `hue-lights-mcp:latest` and exposes the tarball through `//core/mcp:hue-lights-mcp-container.tar`; the Go image test decodes the archive with standard-library tar/gzip/JSON/ELF readers and asserts tag, architecture, OS, entrypoint, environment, exact regular-file set, binary mode, AArch64 machine, and static linkage; no host tooling runs in Bazel actions; README adds no dependency or tool version numbers; new files are comment-free with owner:group `999:992` and mode `0660`; `git diff --check` is clean. Verification: `bazel build //core/mcp/... --jobs=1` passed (14 targets); `bazel test //core/mcp/... --jobs=1 --nocache_test_results --test_output=errors` passed 6/6; `bazel build --config=release --workspace_status_command=./bazel-bin/third_party/workspace-tools/workspace_status --jobs=1 //core/mcp:hue-lights-mcp-container.tar` passed; the literal `--config=release` build is environment-blocked as recorded in `P11-01`; `bazel test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 2/2. No open Critical or High defect.

## Phase P12 — deploy tool, systemd unit, credential flow, deployment archive, and publish — 2026-12-31

### P12-01
- Severity: Low
- Category: Verification / release stamping gate
- Status: blocked
- Evidence: `bazel build --config=release --jobs=1 //:hue_lights_mcp_linux_aarch64_musl_deployment //:publish` failed in `BazelWorkspaceStatusAction stable-status.txt` with `workspace_status: current branch is 'hue-mcp/p12-deploy-tool'; expected 'main'`, `no tag points at HEAD; expected exactly one annotated tag`, `working tree is not clean: 2 tracked change(s), 3 untracked file(s)`, and differing `refs/heads/main` on `github` and `origin`. Re-running with `--workspace_status_command=./bazel-bin/third_party/workspace-tools/workspace_status` passed for the deployment archive, alias target, and `//:publish`.
- Description: The repository's release configuration requires a clean tagged `main` commit synced to both remotes. Phase P12 runs on a dirty feature branch before the stacked PRs merge, so the literal stamped release-config command cannot succeed during this phase.
- Resolution or next step: Verified the release-config targets with the unstamped pinned workspace-status command; rerun the literal stamped command during the release workflow on `main` after the MCP stack merges. This is environment-blocked, not an implementation defect; no open Critical or High defect.

Checked: Phase P12 diff in `/root/dev/hue-lights` (`BUILD.bazel`, `deploy/`, `systemd/`, `tools/release/BUILD.bazel`, `tools/release/deployment_archive_test.go`, both plan copies, and both defect logs) against the loaded code-philosophy, api-contracts-philosophy, internal-logic-philosophy, concurrency-philosophy, testing-philosophy, code-review, and repository rules: the deploy binary validates archive sources before any mutation, stages `plugins/hue-lights-mcp/index.js` from the archive (built from `//core/opencode-plugin/hue-lights-mcp:index`, not `tools/dot-opencode` staging) to `/var/lib/opencode/plugins/hue-lights-mcp/index.js` mode `0644`, installs the unit to `/etc/systemd/system/hue-lights-mcp.service` mode `0644`, creates `/var/lib/hue-lights-mcp/state` and `/var/lib/hue-lights-mcp/data` with mode `0700` and root ownership when root, imports and tags `hue-lights-mcp-container.tar` as `hue-lights-mcp:latest` with bounded command timeouts and local/fallback tag handling, writes credentials only when both trust variables are supplied using `systemd-creds encrypt --with-key=host --name=hue-lights-mcp-env` with a `0600` plaintext temp removed on all paths and redacted errors, preserves existing regular non-empty credentials when both are absent with permission normalization, and fails closed before staging/import for missing, partial, empty, directory, or symlinked credentials; the deploy tool never invokes `systemctl`, prints exact guidance naming only `hue-lights-mcp.service`, and prints no OpenCode restart guidance; the comment-free unit uses `LoadCredentialEncrypted`, `ctr run --rm --net-host --env-file ${CREDENTIALS_DIRECTORY}/hue-lights-mcp-env`, `hue-lights-mcp:latest`, and the state/data bind mounts; the `pkg_tar` deployment archive contains the deploy binary mode `0755`, README, bundled plugin, unit, container tar, and stamped `BUILD-INFO.txt`, and is included in `//:publish` without changing the publish tool; hermetic Rust and Go tests use temporary roots and fake command runners and assert archive layout, modes, ELF, plugin bundle, unit metadata, publish targets, and release symlink; sources are comment-free, new files use owner:group `999:992` with directories `0770` and files `0660`, documentation adds no dependency, crate, or tool version numbers, both plan copies are synchronized (`phase: 12`), and `git diff --check` is clean. Verification: `bazel build //deploy/... //core/mcp/... --jobs=1` passed (17 targets); `bazel test //deploy/... //tools/dot-opencode/... --jobs=1 --nocache_test_results --test_output=errors` passed 4/4; `bazel test //deploy/... //tools/release/... --jobs=1 --nocache_test_results --test_output=errors` passed 3/3; `bazel build --config=release --workspace_status_command=./bazel-bin/third_party/workspace-tools/workspace_status --jobs=1 //:hue_lights_mcp_linux_aarch64_musl_deployment //:publish //:hue-lights-mcp-linux-aarch64-musl-deployment.tar.gz` passed; the literal stamped release-config build is environment-blocked as recorded in `P12-01`; `bazel run //tools:verify --jobs=1` passed 177/177. No open Critical or High defect.

### P12-02
- Severity: Low
- Category: Deployment archive contents / packaging
- Status: fixed
- Evidence: `BUILD.bazel` mapped `//deploy:README.md` to the archive path `README.md`, and `tools/release/deployment_archive_test.go` required and mode-checked `README.md`; `tar -tzvf bazel-bin/hue_lights_mcp_linux_aarch64_musl_deployment.tar.gz` listed `README.md`.
- Description: Deployment archives should carry only deployment payloads; repository documentation belongs in the repository, not in the published deployment archive.
- Resolution or next step: Removed the `//deploy:README.md` archive entry from `BUILD.bazel`, removed `README.md` from the deployment archive test's required and mode lists, added exact file-membership and no-`README.md` assertions, and removed the `README.md` bullet from `deploy/README.md` while keeping `deploy/README.md` as repository documentation. Verified `bazel build --remote_download_outputs=all --jobs=1 //:hue_lights_mcp_linux_aarch64_musl_deployment` and `bazel test --remote_download_outputs=all --jobs=1 --nocache_test_results --test_output=errors //tools/release:deployment_archive_test //tools/release:archive_test //deploy:deploy_test` (3/3 passed); archive members are exactly `BUILD-INFO.txt`, `deploy`, `hue-lights-mcp-container.tar`, `plugins/hue-lights-mcp/index.js`, and `systemd/hue-lights-mcp.service` plus the `plugins/`, `plugins/hue-lights-mcp/`, and `systemd/` directory entries.

Checked: Phase P12 rework diff in `/root/dev/hue-lights` (`BUILD.bazel`, `deploy/README.md`, `tools/release/deployment_archive_test.go`, both plan copies, and both defect logs) against the repository rules: the deployment archive contains exactly the five expected files with `deploy` mode `0755` and the remaining files mode `0644`, `deploy/README.md` remains repository documentation and is not an archive member, the Go and Starlark sources remain comment-free, changed files keep owner:group `999:992` and mode `0660`, documentation adds no dependency, crate, or tool version numbers, both plan copies are synchronized, and `git diff --check` is clean. Verification: `bazel build --remote_download_outputs=all --jobs=1 //:hue_lights_mcp_linux_aarch64_musl_deployment` passed; `bazel test --remote_download_outputs=all --jobs=1 --nocache_test_results --test_output=errors //tools/release:deployment_archive_test //tools/release:archive_test //deploy:deploy_test` passed 3/3. No open Critical or High defect.

## Phase P13 — end-to-end coverage, documentation, full verification, and plan close — 2026-12-31

No defects found. Checked the Phase P13 diff in `/root/dev/hue-lights` (`core/mcp/tests/e2e_test.rs`, `core/mcp/BUILD.bazel`, `core/opencode-plugin/hue-lights-mcp/contract.test.ts`, `core/opencode-plugin/hue-lights-mcp/BUILD.bazel`, `core/mcp/README.md`, `core/harness/README.md`, `core/scheduler/README.md`, `core/tools/README.md`, `third_party/README.md`, `deploy/README.md`, `core/opencode-plugin/hue-lights-mcp/README.md`, both plan copies, and both defect logs) against the loaded code-philosophy, api-contracts-philosophy, internal-logic-philosophy, data-schema-philosophy, concurrency-philosophy, testing-philosophy, code-review, and repository rules: `//core/mcp:e2e_test` is hermetic and loopback-only with committed TLS fixtures, committed OpenCode event fixture, and a raw MCP client, covering tool-surface equality with the 34 `core/tools` definitions, exact mDNS service/instance/TXT/port identity and shutdown unregistration, no application-key or certificate-fingerprint leaks in tool output, state log, or advertisement, session origin stamping on `hue_set_at` with no session id echoed in tool output, persisted job origin, real delayed job firing and `hue.scheduled_job.finished` delivery only to the matching session stream, no-origin acknowledgement without an event, replay from retained notifications, and pruned-cursor `active` truncation; the plugin contract test reads the same committed server event fixture through Bazel runfiles and checks the capability, event name, trigger shape, payload fields, protocol, and discovery identity; documentation synchronizes state paths, shared harness reuse, optional origin and event replay routing, unchanged tool surface, container/deployment inputs, exact five-file deployment archive contents, credential behavior, release publish naming, operator prerequisites, opt-in live OpenCode prerequisites, and known limitations without adding dependency, crate, or tool version numbers; sources are comment-free, new files use owner:group `999:992` with files `0660`, the deployment archive still contains no README, both plan copies are synchronized (`status: complete`, `phase: 13`), historical notes are preserved, and `git diff --check` is clean. Verification: `bazel build --workspace_status_command=/bin/true //third_party/workspace-tools:workspace_status` passed; `bazel build //... --jobs=1` passed (362 targets); `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors` passed 178/178; `bazel run //tools:verify --jobs=1` passed 178/178. No open Critical or High defect.
