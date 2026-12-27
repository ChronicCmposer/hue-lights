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
