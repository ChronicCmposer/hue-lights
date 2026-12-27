---
status: pending
phase: 4
updated: 2026-12-27
---

# Implementation Plan — hue-lights: Hue CLIP v2 library, Harness tools, and host

## Goal

Build a Rust library and host application for controlling local Philips Hue lights through the bridge's CLIP v2 HTTPS API, plus the Harness changes needed to expose that control to a language model:

- `core/libhue`: async Hue CLIP v2 library with TLS certificate-fingerprint pinning, injected app key, SSDP discovery, typed resources, full writable state, scenes, groups, and the SSE event-stream API.
- `core/tools`: the nine Hue model tools and a `HueBackend` trait, with no direct dependency on the host's state store.
- `core/harness`: a line-based REPL and one-shot host with an NgRx-style state store, background SSE listener, cache-first reads with live fallback, and the C ABI client for `libharness`.
- Harness changes: shared framework config and bootstrap, a `libharness` static archive with an extern "C" agent/config/build-info facade, and a pinned release consumed by hue-lights as a third-party distributable.

## Phase protocol

Every phase completes in one context window, runs in sequence, and ends only after all four responsibilities are complete:

1. **Implement** the phase tasks and focused tests.
2. **Verify** using the phase's exact Bazel commands and any stated manual or query checks. Fix failures before proceeding, or record an environment-blocked result with evidence.
3. **Review** the phase diff against the loaded philosophy skills and repository rules, including contract compatibility, error and secret handling, bounded waits and buffers, comment-free sources, ownership/modes (`999:992`, directories `0770`, files `0660`), and no host tools in Bazel actions.
4. **Classify and log defects** in the phase's defect log. Use IDs `H<phase>-NN` for harness phases and `L<phase>-NN` for hue-lights phases. Record an entry for every defect and write `No defects found.` when none are found. Each entry states severity (`Critical`, `High`, `Medium`, `Low`, or `Info`), category, status (`open`, `fixed`, `deferred`, or `blocked`), evidence, description, and resolution or next step. Open `Critical` or `High` defects block the next phase. Fixed defects with testable behavior get a regression test.

Defect logs:

- Harness phases: `/root/dev/harness/docs/defects/2026-12-26-libharness.md`, created in Phase H1.
- Hue-lights phases: `/root/dev/hue-lights/docs/defects/2026-12-26-hue-lights.md`, created in Phase L1.

Git and release rules:

- Commit locally in each changed repository at the end of each phase after review and defect logging.
- Do not push, tag, publish, or deploy during any phase except Phase H5, and only after the user explicitly approves the release step.
- Never force-push and never rewrite existing history.
- Do not add a `WORKSPACE` file. Run no host `tar`, `unzip`, `patch`, `curl`, compiler, or package manager from Bazel actions.
- Keep all Starlark, Rust, Go, C, and header source files comment-free.
- Hermetic tests use committed fixtures and loopback mocks. Live-bridge tests are opt-in through environment variables and are not part of the default verify gate.

## Context and Decisions

| Decision | Rationale | Source |
|----------|-----------|--------|
| Harness adds the C ABI inside `core/framework` as `//core/framework:libharness`, with `src/c_api.rs` and `include/libharness.h` | Keeps one framework package and gives the compiled static archive access to the existing agent loop and config module | Design grilling Q130 |
| Shared config schema, defaults, validation, XDG path resolution, atomic `0600` write, and interactive TTY bootstrap move into `core/framework`; `harness_cli` and `//core/harness:harness` consume the same behavior | The user wants bootstrap defined once in `libharness`, not repeated per harness variant | Design grilling Q83, Q101, Q111, Q113 |
| `//core/harness:harness` reads `$XDG_CONFIG_HOME/hue-lights/config.json` (fallback `~/.config/hue-lights/config.json`) with the common agent field subset: `baseUrl`, `apiToken`, `model`, `systemPrompt`, `contextWindowTokens`, `reservedOutputTokens`, `safetyMarginTokens`, `maxToolOutputBytes`, `maxToolRounds` | Keeps Hue settings separate while sharing validation and bootstrap; harness_cli keeps its existing path and full schema | Design grilling Q102 |
| `libharness` artifact is a static archive produced for `linux/aarch64` musl by hermetic LLVM, packaged as `libharness-linux-aarch64-musl-vX.Y.Z.tar.gz` with `lib/libharness.a`, `include/libharness.h`, `BUILD-INFO.txt`, and `README.md` | User chose a compiled extern "C" statically linkable archive, not rendered source, target aarch64 musl only | Design grilling Q78, Q89, Q90, Q122 |
| Bazel target `//:libharness_linux_aarch64_musl` joins existing `//:publish` archives; GitHub release upload is a separate step after approval | Matches the harness release workflow while keeping upload explicit | Design grilling Q92, Q126 |
| C ABI exports an agent facade with a creation options struct containing config JSON, tool definitions JSON, tool executor, observer, optional policy, `user_data`; config/bootstrap and build-info functions are also exported; memory ownership is defined in the header | Rust trait APIs cannot cross the C ABI; host callbacks let host-owned Hue tools stay in hue-lights | Design grilling Q79, Q110, Q101 |
| Model config is consumed as the shared config JSON; agent config contains a Hue-specific model prompt only when set in config, with no built-in prompt | User chose config prompt only | Design grilling Q128 |
| Tool calls are always allowed; null policy means allow-all and hue-lights passes no policy callback | Low-stakes light control and a smaller host surface | Design grilling Q121 |
| Hue tools are resource-oriented actions: `hue_bridge_info`, `hue_list_lights`, `hue_get_light`, `hue_set_light`, `hue_list_groups`, `hue_get_group`, `hue_set_group`, `hue_list_scenes`, `hue_recall_scene`; results are JSON | Named surface chosen in design grilling | Design grilling Q84, Q96, Q97, Q98 |
| `core/tools` defines schemas and handlers against a `HueBackend` trait; `core/harness` implements it | Keeps the store in the binary while keeping tools reusable and independent of the host implementation | Design grilling Q118, Q119 |
| The state store lives in `core/harness` with explicit actions, immutable state, a pure reducer, selectors, and effects; background SSE listener seeds with one `GET /clip/v2/resource`, caches all resources, applies add/update/delete events, and retries on failure | User requested an NgRx/RxJS-style state pattern and chose cache-all-resources; store belongs in the binary to preserve reuse options | Design grilling Q116, Q118 |
| All read tools are cache-first when the listener is connected and the resource is present; otherwise they fetch live and update the store. Successful set operations apply the requested state to the store immediately; SSE reconciles later; failed sets leave the cache unchanged | Keeps reads responsive and authoritative while avoiding extra GETs | Design grilling Q87, Q116, Q129 |
| Hue HTTP stack is async `tokio` + `reqwest` + `rustls`/`ring` with rustls TLS, HTTP/2, gzip, brotli, and deflate compression; no cookies/charset extras; tokio uses runtime, net, time, sync, and io-util without proc macros where possible | Chosen stack and feature cut; HTTP/2 and compression added by user | Design grilling Q45, Q46, Q133, Q136 |
| All new Rust crates are pinned per crate under `third_party/<crate>/` with `pin.json`, module extension, `BUILD.bazel`, and committed overlays; no `build.rs` runs; proc-macro crates use `rust_proc_macro`; native pieces such as ring compile through Bazel/LLVM | User requires fully Bazel-built downstream and per-crate pins with overlays | Design grilling Q100, Q125 |
| Local bridge CLIP v2 only over HTTPS; port 443; bridge selected by `--bridge`, `HUE_BRIDGE_HOST`, then hand-rolled SSDP; secrets from `HUE_BRIDGE_CERT_SHA256` and `HUE_APPLICATION_KEY`; no pairing command and no trust-on-first-use | User specified local Q control box only; injected fingerprint and app key are the complete trust closure | Design grilling Q26, Q52, Q53, Q54, Q103, Q115 |
| TLS certificate verification requires the bridge leaf DER SHA-256 fingerprint to match the injected 64-character lowercase hex value; no certificate or hostname bypass | Avoids accepting arbitrary LAN certificates despite the bridge's CN/no-IP-SAN certificate | Design grilling Q48 |
| Errors fail closed at startup: `--help` and `--version` work first, then config, secrets, bridge resolution, and authenticated seed must succeed before input; SSE failure degrades to live reads and background retry | Chosen startup behavior | Design grilling Q117, Q120 |
| `//core/harness:harness` supports `--help`, `--version`, `--config <path>`, `--bridge <host[:port]>`, an optional one-shot prompt argument, and a line-based REPL on TTY or piped stdin; streaming response text goes to stdout; no raw-mode editor, no ANSI theme, no events tool | Chosen simple host interface | Design grilling Q82, Q86, Q115 |
| Hermetic verification uses unit tests, a local TLS mock bridge with committed test cert/key, a local OpenAI SSE mock, an in-process C ABI smoke test, an archive layout test, and opt-in live-bridge tests | Matches repository hermetic testing rules and environment constraints | Design grilling Q109 |

| Startup snapshot is generated once after the authenticated seed and before the first model call in both REPL and one-shot modes; it lists every light and unified room/zone group as compact sorted labeled text (ID, name, on/off, brightness, color; groups add kind and member IDs/names), omits scenes/alerts/effects/raw objects, is never truncated, and fails startup clearly if it cannot fit the prompt budget | User wants enough Hue context before the first prompt to change lights and groups without initial listing tool calls | Design grilling follow-up Q1-Q11 |
| The startup snapshot is injected as a generic optional `initial_context` string through libharness/framework as a separate user-role context message after the system prompt and before history; it counts in prompt tokens and is dropped first by pruning | User chose a generic separate context message, eligible for pruning, via the C ABI | Design grilling follow-up Q1, Q6, Q9, Q11 |

## Harness phases

### Phase H1: Shared framework config and bootstrap extraction [DONE]

- [x] H1.1 Inspect `core/framework` and `core/harness_cli/src/config.rs`, its tests, build targets, and every config consumer. Separate common agent fields from harness_cli-only fields (`python*`, color fields).
- [x] H1.2 Add a shared framework config module with:
  - common field schema, defaults, strict unknown-field handling through a host extension allowlist;
  - endpoint, model, budget, color-independent common validation;
  - XDG/HOME path resolution parameterized by application directory name and explicit `--config`-style override;
  - JSON parsing and validation helpers;
  - atomic write with parent creation, fsync, rename, and `0600` permissions;
  - interactive TTY bootstrap that prompts for optional `apiToken` with no echo on TTY and `baseUrl`, validates before writing, and performs no write on failure or non-TTY missing-config errors;
  - debug/error redaction for tokens.
- [x] H1.3 Refactor `core/harness_cli/src/config.rs` to consume the shared common loader while preserving its full schema, defaults, bootstrap prompts, path, error behavior, and public test outcomes. Update its BUILD dependencies and README notes about the shared behavior.
- [x] H1.4 Add deterministic framework unit tests for common field parsing/defaults, unknown and harness-specific field rejection, path resolution, atomic permissions and no-write failure paths, bootstrap prompt behavior with injected I/O, token redaction, and validation boundaries. Re-run all existing harness_cli config/bootstrap tests.
- [x] H1.5 Verify: `bazel test //core/framework/... //core/harness_cli/... --nocache_test_results --test_output=errors`.
- [x] H1.6 Review and log defects: review shared API compatibility, no duplicated bootstrap behavior, error/secret handling, comment-free sources, ownership/modes; write `H1-NN` entries or `No defects found.` in `/root/dev/harness/docs/defects/2026-12-26-libharness.md`; commit locally.

#### Phase H1 verification evidence (2026-12-27)

- Implemented shared `framework_core::config_file` (re-exported as `framework::config_file`): common schema/defaults, extension-allowlist strict parsing, shared field parsers, endpoint/model/limit/budget validation helpers, app-directory XDG/HOME and explicit override path resolution, atomic `0600` write with parent creation/fsync/rename, injected-I/O and TTY-aware bootstrap (non-TTY missing config errors with no prompt or write), stdin/TTY helpers, and token-redacted debug output.
- Refactored `core/harness_cli/src/config.rs` onto the shared loader/helpers while preserving its 16-field schema, `harness` path, defaults, error messages, piped-stdin bootstrap behavior, and public API re-exports; added framework `//core/framework:config_file_test` and updated framework/README + harness_cli/README.
- Focused: `bazel test //core/framework:config_file_test //core/framework:config_test //core/harness_cli:config_test --nocache_test_results --test_output=errors` -> `Executed 3 out of 3 tests: 3 tests pass.`
- Phase command: `bazel test //core/framework/... //core/harness_cli/... --nocache_test_results --test_output=errors` -> 24 of 26 tests passed (`config_file_test` included; all framework tests and all harness_cli light tests including `config_test` passed). `//core/harness_cli:session_test` and `//core/harness_cli:harness_cli` were environment-blocked at static link: `clang++: error: unable to execute command: Killed` while linking libpython; retry with `--jobs=1` failed the same way with ~3.2 GiB available memory and no swap. `//core/harness_cli:e2e_test` was skipped because its `data` dependency `harness_cli` could not link. Recorded as environment-blocked evidence, not a code defect.
- `bazel test //tools/lint/starlark:no_comments --nocache_test_results --test_output=errors` -> 1/1 pass. `bazel run //tools/lint/libpython_link:check` -> `libpython link guard: 5 allowed target(s)`.
- `bazel query 'somepath(//core/framework:config_file_test, //third_party/cpython:libpython)'`, `somepath(//core/harness_cli:cli_test, //core/framework:framework)`, and `somepath(//core/harness_cli:config_test, //core/framework:framework)` -> `Empty results`; new files owner `999:992`, mode `0660`; `git diff --check` clean; no comments in code; no push/tag/publish/deploy.

### Phase H2: Framework C ABI agent facade and staticlib target [DONE]

- [x] H2.1 Define the C ABI contract in `core/framework/include/libharness.h`: opaque agent handle, creation options with config JSON, tool definitions JSON, tool executor callback, observer callback, optional policy callback, user data, run-turn with report/error JSON, free functions, and string ownership/free function. Reject null/malformed inputs with JSON error output rather than undefined behavior.
- [x] H2.2 Implement `core/framework/src/c_api.rs`: parse and validate creation options, construct a synchronous `framework::Agent` with a callback-backed dynamic `Tool` proxy per definition, optional callback-backed policy (null means allow-all), observer event bridge, panic containment at every extern boundary, no secret leakage in error JSON, and deterministic string ownership.
- [x] H2.3 Add `rust_static_library` target `//core/framework:libharness` with exported header and required deps/build info placeholder; keep existing framework targets and public Rust API unchanged.
- [x] H2.4 Add C ABI tests using a loopback mock OpenAI SSE server: create/run/free lifecycle, real tool call callback roundtrip, tool argument errors, observer text/tool/context events, null callbacks, deny policy callback, malformed config/tools, and secret redaction.
- [x] H2.5 Verify: `bazel test //core/framework/... --nocache_test_results --test_output=errors` and `bazel build //core/framework:libharness`.
- [x] H2.6 Review and log defects: review ABI layout, ownership, unwind safety, callbacks, redaction, comment-free sources, ownership/modes; log `H2-NN` in the harness defect log; commit locally.

#### Phase H2 verification evidence (2026-12-27)

- Implemented `core/framework/include/libharness.h` (opaque handle, options/callback ABI layout, status and event constants, run-turn/report/error JSON, free functions), `core/framework/src/c_api.rs` (creation-option parsing, callback-backed dynamic tools, allow-all null policy, callback policy with deny reason, observer event bridge, structured errors, panic containment, token redaction, deterministic string ownership), the `framework_c_api` Rust library target for in-process tests, and the `rust_static_library` target `//core/framework:libharness` producing `libharness.a` with the exported header and a `//rules:build_info.bzl` placeholder. Added `core/framework/tests/c_api_test.rs` with a loopback mock OpenAI SSE server covering lifecycle, tool callback roundtrip, tool argument errors, observer text/tool/context events, null callbacks, deny policy, malformed config/tools, and secret redaction; documented the C ABI in `core/framework/README.md`.
- Focused: `bazel test //core/framework:c_api_test --nocache_test_results --test_output=errors` -> `Executed 1 out of 1 test: 1 test passes.` (6 test functions).
- Phase command: `bazel test //core/framework/... --nocache_test_results --test_output=errors` -> `Executed 17 out of 17 tests: 17 tests pass.`
- Static archive: `bazel build //core/framework:libharness` -> `bazel-bin/core/framework/libharness.a` built.
- Lints: `bazel test //tools/lint/c:no_comments //tools/lint/starlark:no_comments --test_output=errors` -> 2/2 pass.
- Review: ABI field/function layout matched; returned strings freed only through `libharness_string_free`; handles freed through `libharness_agent_free`; callback panics contained; null/malformed inputs return structured JSON errors; `apiToken` redacted from config, tool-definition, agent-build, and runtime errors; existing framework targets and public Rust API unchanged; new/changed files owner `999:992`, directories `0770`, files `0660`; `git diff --check` clean; no comments in code; no push/tag/publish/deploy.
- Defect log: `H2-01` open Medium (pre-existing prompt-accounting failure on malformed model tool-call JSON exposed through the C ABI error boundary), `H2-02` fixed Low (tool-definition errors now redacted; regression test added). No open Critical or High defects.

### Phase H3: Config/bootstrap, build-info, and initial-context C exports [DONE]

- [x] H3.1 Export C functions that load, validate, and optionally bootstrap the shared config for an application directory name and optional explicit path; return config JSON or structured error JSON; use the exact shared framework behavior from H1 and fail without writing on invalid input or non-TTY missing files.
- [x] H3.2 Add generated Rust build info to `//core/framework:libharness` through the existing build-info rule and expose `libharness_build_info()` returning version and commit as JSON/string. Confirm unstamped defaults and release-stamp propagation.
- [x] H3.3 Add generic optional initial-context text to the framework and libharness: framework config/builder accepts optional initial context, the C ABI appends an `initial_context` string field to `libharness_agent_options` (NULL or empty means none), and every model request sends it as a separate user-role context message after the system prompt and before conversation history. Count it in prompt-token accounting, make it the first context dropped when pruning is needed (before older conversation turns), never expose it as a REPL user turn, and reject at agent creation with a structured non-secret error when the initial context with system prompt and tool definitions cannot fit the configured prompt budget.
- [x] H3.4 Document config, bootstrap, callback, initial-context ordering/pruning, build-info, and memory-ownership contracts in `core/framework/include/libharness.h` and a package README.
- [x] H3.5 Add tests for C ABI config success/error behavior, path override, malformed JSON, missing-file non-TTY error, build-info values, and initial-context behavior: message ordering after system prompt and before first user message, token accounting, dropped first by pruning, NULL/empty no-op, malformed UTF-8 error without secret leakage, and overflow failing creation before any turn; verify exported symbols with the staticlib build.
- [x] H3.6 Verify: `bazel build //core/framework:libharness` and `bazel test //core/framework/... --nocache_test_results --test_output=errors`.
- [x] H3.7 Review and log defects: review contract stability, error secrecy, no I/O in invalid paths, initial-context ordering/pruning/accounting, comment-free sources, ownership/modes; log `H3-NN`; commit locally.

#### Phase H3 verification evidence (2026-12-27)

- Implemented `libharness_config_load` (explicit path override, schema defaults/validation, bootstrap TTY path, non-TTY missing-file error without writes, structured `CONFIG`/`INVALID_ARGUMENT` errors, token redaction), embedded `//rules:build_info.bzl` output in `//core/framework:libharness` with `libharness_build_info()` returning `{"version","commit"}`, and generic `initial_context` in `AgentConfig`, `ContextManager::project_with_initial_context`/`validate_initial_context`, `ContextError::InitialContextOverflow`, and C `libharness_agent_options.initial_context`. Initial context is sent as a separate user-role message after the system prompt and before history, counted in prompt tokens, dropped before older turns when pruning, never stored as a REPL/history turn, validated for UTF-8, and rejected at creation with structured non-secret error JSON when it cannot fit with the system prompt and tool definitions. Documented contracts in `core/framework/README.md` (header sources remain comment-free per repository rule) and added config/build-info/initial-context tests.
- Static archive: `bazel build //core/framework:libharness` -> `bazel-bin/core/framework/libharness.a` built; archive symbol table/strings confirm `libharness_agent_new`, `libharness_agent_run_turn`, `libharness_agent_free`, `libharness_string_free`, `libharness_config_load`, `libharness_build_info`.
- Build info: default generated file has `VERSION = "0.0.0"` and 40 zero commit; stamped build with workspace status `v1.2.3`/40-hex commit generated `VERSION = "1.2.3"` and that commit, then rebuilt unstamped to restore defaults.
- Phase command: `bazel test //core/framework/... --nocache_test_results --test_output=errors` -> `Executed 17 out of 17 tests: 17 tests pass.` (`c_api_test` 15 test functions, including 9 new config/build-info/initial-context cases; `agent_test` and `context_test` include initial-context ordering, accounting, pruning, and overflow coverage).
- Lints: `bazel test //tools/lint/c:no_comments //tools/lint/starlark:no_comments --nocache_test_results --test_output=errors` -> 2/2 pass. `bazel run //tools/lint/libpython_link:check` -> `libpython link guard: 5 allowed target(s)`.
- Review: contract/ABI layout matches C header; config invalid/null paths perform no writes; errors redact `apiToken`; initial-context ordering/pruning/accounting and creation-time overflow verified; no comments in code; changed files owner `999:992`, files `0660`; `git diff --check` clean; no push/tag/publish/deploy.
- Defect log: No defects found for Phase H3 after checking contract stability, error secrecy, no I/O in invalid paths, initial-context behavior, comment-free sources, and ownership/modes. Open `H2-01` remains deferred/pre-existing and is not introduced by H3.

### Phase H4: `libharness` release archive and publish wiring [DONE]

- [x] H4.1 Add the root target `//:libharness_linux_aarch64_musl` that packages `lib/libharness.a`, `include/libharness.h`, `BUILD-INFO.txt`, and `README.md` into `libharness-linux-aarch64-musl.tar.gz` for the hermetic linux/aarch64 musl target, using stamped build info from the release status.
- [x] H4.2 Include the archive target in `//:publish` and in the harness release tooling that builds deployment archives; update the release skill/plugin documentation and add or extend tests so the archive layout, required files, and stamped build info are asserted.
- [x] H4.3 Write the libharness README describing the C ABI, callback contract, config and bootstrap functions, build-info function, static link flags for musl Linux aarch64, and the release asset naming.
- [x] H4.4 Verify: `bazel build //:libharness_linux_aarch64_musl //:publish`, focused archive/plugin tests, `bazel test //core/framework/... //tools/dot-opencode/... --nocache_test_results` where applicable, and inspect the produced archive output.
- [x] H4.5 Review and log defects: review archive hermeticity, no host tools, publish/stamp behavior, docs, ownership/modes; log `H4-NN`; commit locally.

#### Phase H4 verification evidence (2026-12-27)

- Implemented `//:libharness_linux_aarch64_musl` as a root `pkg_tar` package (`libharness-linux-aarch64-musl.tar.gz`, `0644` files) containing `lib/libharness.a`, `include/libharness.h`, `BUILD-INFO.txt` from a stamped `//rules:build_info.bzl` target, and the dedicated `core/framework/libharness/README.md`; constrained the target and its test to linux/aarch64 musl. Added the target to `//:publish` and to `RELEASE_TARGETS` in the harness-release plugin, updated plugin/skill/root/framework docs, and added `//tools/libharness_archive:archive_test` plus plugin target and bundle assertions.
- Build: `bazel build //:libharness_linux_aarch64_musl //:publish` -> `Build completed successfully`. Inspected archive entries: `BUILD-INFO.txt`, `README.md`, `include/libharness.h`, `lib/libharness.a` (regular files `0644`, nonempty `!<arch>` static archive with all six `libharness_*` symbols); `publish_targets.txt` lists `//:harness_opencode_arm64_deployment`, `//:harness_deepseek_arm64_deployment`, and `//:libharness_linux_aarch64_musl`.
- Stamped provenance: building the archive with a workspace status command reporting `STABLE_GIT_TAG v1.2.3` and commit `0123456789abcdef0123456789abcdef01234567` produced archive `BUILD-INFO.txt` = `GIT_TAG=v1.2.3` / `GIT_COMMIT=0123456789abcdef0123456789abcdef01234567`; rebuilding unstamped restored `GIT_TAG=v0.0.0` / 40-zero commit.
- Focused tests: `bazel test //tools/libharness_archive:archive_test //tools/dot-opencode/plugins/harness-release:bun_test //tools/dot-opencode/plugins/harness-release:bundle_test --nocache_test_results --test_output=errors` -> 3/3 pass. Phase command: `bazel test //core/framework/... //tools/dot-opencode/... --nocache_test_results --test_output=errors` -> `Executed 20 out of 20 tests: 20 tests pass.` Combined rerun with archive test -> 21/21 pass.
- Lints and guard: `bazel test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --nocache_test_results --test_output=errors` -> 2/2 pass; `bazel run //tools/lint/libpython_link:check` -> `libpython link guard: 5 allowed target(s)`. `bazel aquery` shows the archive action uses rules_pkg's Bazel-built `build_tar` tool only (no host `tar`); `git diff --check` clean; changed/new files owner `999:992`, files `0660`, directories `0770`; no push/tag/publish/deploy.
- Defect log: No defects found for Phase H4 after checking archive layout/content and hermeticity, no host tools, stamped build-info propagation, publish target/tool wiring, documentation accuracy, comment-free sources, and ownership/modes. Open `H2-01` remains pre-existing/deferred.

### Phase H5: Harness release and `libharness` asset publication [DONE]

- [x] H5.1 Run full harness verification: `bazel build //...`, `bazel test //third_party/... //core/... //tools/... --nocache_test_results`, `bazel run //tools:verify`, and focused release/framework tests. Record any known environment-blocked failures with evidence; no open Critical or High defects may remain.
- [x] H5.2 Review the complete harness diff and obtain explicit user approval for commit, version bump, tag, push, publish, and GitHub release upload.
- [x] H5.3 Run the harness release workflow: commit, annotated patch version bump, `--config=release` build, canonical publish, and upload `libharness-linux-aarch64-musl-vX.Y.Z.tar.gz` to the matching GitHub release.
- [x] H5.4 Verify the uploaded asset URL and SHA-256, confirm the archive contains the expected files, and record the exact version, URL, and SHA-256 in this plan's decision notes and in the hue-lights source status. Log `H5-NN`; commit the plan/record update locally.
- [x] H5.5 If approval or upload is unavailable, stop here and leave later phases blocked; do not fabricate a URL or checksum.

#### Phase H5 verification evidence (2026-12-27)

- H5.1 verification: `bazel build //...` failed only at libpython-linked static link actions with `clang++: error: unable to execute command: Killed` (SIGABRT) for `//core/harness_cli:session_test` and `//core/harness_cli:harness_cli`; retry `bazel build //... --jobs=1` (serialized heavy linking per host instruction) failed at `//core/harness_cli:harness_cli` with the same OOM kill (about 5.0 GiB available memory, no swap).
- `bazel test //third_party/... //core/... //tools/... --nocache_test_results --test_output=errors` aborted when `//core/tools/python_eval:python_eval_suite_test` hit the same link kill (`1 fails to build`); rerun with `--keep_going` executed 116 of 118 tests: 116 tests pass, 2 fail to build (`//core/harness_cli:e2e_test`, `//core/harness_cli:session_test`) solely from the same libpython link OOM.
- `bazel run //tools:verify` ran `//tools/lint/libpython_link:check` (`libpython link guard: 5 allowed target(s)`) then failed in its `bazel build //...` step on `//core/harness_cli:harness_cli` with `clang++: error: unable to execute command: Killed`.
- Focused release/framework tests: `bazel test //core/framework/... //tools/libharness_archive/... //tools/dot-opencode/plugins/harness-release/... --nocache_test_results --test_output=errors` -> `Executed 20 out of 20 tests: 20 tests pass.`
- Lints: `bazel test //tools/lint/c:no_comments //tools/lint/starlark:no_comments --nocache_test_results --test_output=errors` -> 2/2 pass. `git diff --check cba8f06..HEAD` clean; changed/new files owner `999:992`, mode `0660`.
- H5.2 review: complete harness diff `cba8f06..HEAD` reviewed for contract/ABI compatibility, secret redaction, bounded waits and buffers, comment-free sources, and ownership/modes; no new defects found. Explicit user approval for release actions was unavailable in this stage.
- H5.3–H5.4 not run: no release commit, annotated version bump, `--config=release` build, tag, push, `//:publish` run, or GitHub release upload was performed; no version, URL, or SHA-256 was produced or recorded.
- Defect log: `H5-01` High, `Release / approval gate`, status `blocked`. No open Critical or High code defect remains (`H2-01` is the pre-existing open Medium); Phase H5 and later phases remain blocked pending explicit user approval.
- H5.2 approval and H5.3 release (2026-12-27): explicit user approval granted. Pushed `main` at `c1cfc616b2eeff917bc684946716fd0b74f6cdf3` to `origin` and `github`; ran `bazel build --workspace_status_command=/bin/true //third_party/workspace-tools:workspace_status`; `bazel run //:bump_version -- patch` created and pushed annotated tag `v0.3.26` at `c1cfc61`; `bazel build --config=release --jobs=1 //:harness_opencode_arm64_deployment //:harness_deepseek_arm64_deployment //:libharness_linux_aarch64_musl` succeeded; `bazel run --config=release --jobs=1 //:publish` succeeded and published the three archives under `/root/Downloads`.
- H5.4 verification: GitHub release https://github.com/ChronicCmposer/harness/releases/tag/v0.3.26; asset URL https://github.com/ChronicCmposer/harness/releases/download/v0.3.26/libharness-linux-aarch64-musl-v0.3.26.tar.gz; asset size 18,338,198 bytes; GitHub asset digest and downloaded-asset SHA-256 both `875582746c2a6dd022fbd309db016dd6ce83d901587d7f6c3f231dec0329e814`; archive contains `BUILD-INFO.txt` (`GIT_TAG=v0.3.26`, `GIT_COMMIT=c1cfc616b2eeff917bc684946716fd0b74f6cdf3`), `README.md` (`0644`), `include/libharness.h` (`0644`), `lib/libharness.a` (`0644`), and directories `include/`/`lib/` (`0755`).

- H5.5 stripped republish (2026-12-27, approved): pushed `main` at `8547bfb` to `origin` and `github`; `bazel run //:bump_version -- patch` tagged and pushed `v0.3.27`; `bazel build --config=release --jobs=1 //:harness_opencode_arm64_deployment //:harness_deepseek_arm64_deployment //:libharness_linux_aarch64_musl` and `bazel run --config=release --jobs=1 //:publish` succeeded; GitHub release https://github.com/ChronicCmposer/harness/releases/tag/v0.3.27 has asset `libharness-linux-aarch64-musl-v0.3.27.tar.gz` (16,504,578 bytes, SHA-256 `e198522fc3bf3d92555fd0da3b9c10f4f5d313479af08d0a1c54bcafaaa9f4f8`) with `BUILD-INFO.txt` `GIT_TAG=v0.3.27`, `GIT_COMMIT=8547bfb9555087e7b882f34927db9891c99e2506`, and `lib/libharness.a` having zero `.debug_*` bytes and retained `libharness_*` symbols.
- H5.5: approval and upload became available, so the conditional stop was not triggered.
- Defect log closure: appended `H5-02` (Info, fixed) to close the `H5-01` approval gate; `H5-01` remains as historical evidence. `H2-01` remains a pre-existing open Medium.

## Hue-lights phases

### Phase L1: Hue-lights Bazel workspace scaffold and Rust smoke target [DONE]

- [x] L1.1 Create `docs/defects/2026-12-26-hue-lights.md` with the phase defect header, and set the hue-lights repository policy in `AGENTS.md` for the canonical verify commands.
- [x] L1.2 Copy and adapt the minimal harness Bazel scaffold: `.bazelrc`, `.bazelversion`, `.bazelignore`, `.gitignore`, `platforms/BUILD.bazel`, `MODULE.bazel` module `hue-lights` with `rules_cc`, `rules_go`, `bazel_skylib`, `platforms`, `rules_pkg`, `llvm`, `rules_rs` and rust 1.92.0 edition 2024 toolchains, Go SDK pin, and the toolchain/platform registrations required for hermetic linux/aarch64 musl Rust and Go builds.
- [x] L1.3 Copy the shared build-info/publish rule support needed later, with `tools/build_info` and `rules/build_info.bzl` compatible with `rust` build info. Add a small Rust smoke target under `tools/` that compiles and runs under `rules_rs` with a pinned serde/serde_json dependency, proving the toolchain and pin path.
- [x] L1.4 Create the initial `core/libhue` package only with the minimal crate boundary needed to validate workspace paths; keep it free of placeholder logic by adding the first real error/trust value types if needed. Keep all sources comment-free.
- [x] L1.5 Verify: `bazel build //...`, focused smoke tests, and check that no `WORKSPACE` or host-tool path was introduced.
- [x] L1.6 Review and log defects: review module/toolchain compatibility, hermeticity, ownership/modes (`999:992`, `0770`/`0660`), no comments; log `L1-NN` or `No defects found.`; commit locally.


#### Phase L1 verification evidence (2026-12-27)

- Created `docs/defects/2026-12-26-hue-lights.md` and `AGENTS.md` with the bzlmod-only build policy (`bazel build //...`, `bazel test //third_party/... //core/... //tools/...`, `bazel run //tools:verify`, with the verify target wired in Phase L2), the comment-free rule, hermetic action and pin rules, ownership/modes, and local-only Git/release rules.
- Copied and adapted the minimal harness Bazel scaffold: `.bazelrc` (hermetic `//platforms:linux_aarch64_musl` target plus GNU/musl execution platforms; workspace-status stamping is deferred to Phase L2 with `workspace-tools`), `.bazelversion` (`9.3.3`), `.bazelignore`, `.gitignore`, `platforms/BUILD.bazel`, and `MODULE.bazel` module `hue-lights` with `rules_cc` `0.2.29`, `rules_go` `0.65.0`, `bazel_skylib` `1.9.2`, `platforms` `1.1.0`, `rules_pkg` `1.3.0`, `llvm` `0.8.27`, `rules_rs` `0.2.5`, rust `1.92.0` edition 2024 toolchains, Go SDK `1.27.4`, and the LLVM/Rust toolchain registrations.
- Copied `//rules:build_info.bzl`, `//rules:publish.bzl` (publish wiring waits for Phase L2 `workspace-tools`), `//tools/build_info` writer and tests, and comment-free per-crate pins for `serde` `1.0.230`, `serde_core` `1.0.230`, `serde_json` `1.0.157`, `itoa` `1.0.19`, `memchr` `2.8.4`, and `zmij` `1.0.23` with committed overlays/patches. Added `//tools/smoke:smoke_test` using `serde`/`serde_json` and a generated rust build-info file, plus `//core/libhue` with `BridgeFingerprint`/`FingerprintError` value types and unit tests.
- `bazel build //...` -> `Build completed successfully, 14 targets`.
- `bazel test //... --nocache_test_results --test_output=errors` -> `Executed 3 out of 3 tests: 3 tests pass.` (`//core/libhue:trust_test`, `//tools/build_info:build_info_writer_test`, `//tools/smoke:smoke_test`).
- `bazel query //...` lists the `core/libhue`, `platforms`, six third-party pin, `tools/build_info`, and `tools/smoke` targets. `bazel aquery //core/libhue:libhue` targets `aarch64-unknown-linux-musl`; `bazel aquery //tools/build_info:build_info_writer` runs on `@llvm//platforms:linux_aarch64` with Bazel-built `GoCompilePkg`/`GoLink` and no host compiler or archive tool in the command line.
- No `WORKSPACE` file exists; source scans show no Cargo, rustup, host `tar`/`unzip`/`patch`/`curl`/compiler invocations in actions (only Bazel-native `download_and_extract` and `ctx.patch`); all Starlark/Rust/Go sources are comment-free (copied `.bzl` docstrings/comments stripped); new/changed paths are owner `999:992`, directories `0770`, files `0660`; committed crate patches keep unified-diff context whitespace and are marked `-whitespace` in `.gitattributes`; `git diff --check` clean; no push/tag/publish/deploy.
- Review: module/toolchain compatibility, hermeticity, pin checksums/overlays, ownership/modes, comment-free sources, and initial value-type error behavior checked. `L1-01` Low fixed (non-ASCII fingerprint diagnostic now reports the actual character; regression test added). No open Critical or High defect. Phase L1 gate: passed.

### Phase L2: Copy verifier, linters, workspace tools, and verify gate [DONE]

- [x] L2.1 Copy and adapt the harness third-party verifier (`verifier.go`, `verifier_ast.go`, `verifier_test.go`, `verify.bzl`, `verify_rule.bzl`, template, BUILD wiring), linters, workspace-tools, and the `//tools:verify` driver and lint checks needed by hue-lights. Remove harness-only references such as libpython guards where they do not apply or replace them with hue-lights equivalents.
- [x] L2.2 Wire the `verify` gate to run `bazel build //...` and `bazel test //third_party/... //core/... //tools/...` (and any copied lint targets), and update `AGENTS.md` with those canonical commands.
- [x] L2.3 Verify: `bazel test //third_party:verifier_test //third_party:third_party_verification --nocache_test_results`, copied lint tests, `bazel run //tools:verify`, and `bazel build //...`.
- [x] L2.4 Review and log defects: review copied tool provenance, hermeticity, no harness paths left, comment-free sources, modes; log `L2-NN`; commit locally.

#### Phase L2 verification evidence (2026-12-27)

- Copied and adapted the third-party verifier (`third_party/verifier.go`, `verifier_ast.go`, `verifier_test.go`, `verify.bzl`, `verify_rule.bzl`, `BUILD.bazel`), the reusable pin template (`third_party/template`), source-vendored `third_party/starlark-go` (Go import path adapted to `hue_lights/third_party/starlark-go`), the pinned `third_party/linters` archives and `third_party/workspace-tools` binaries, and the `//tools:verify` driver (`tools/BUILD.bazel`, `tools/verify.go`). Stripped all copied Go and Starlark comments; wired `linters`, `workspace_tools`, `starlark_go`, `starlark_lint_files`, and `c_no_comments_targets` into `MODULE.bazel`; added the default workspace-status command to `.bazelrc`; copied `tools/lint/BUILD.bazel`, `tools/lint/starlark/BUILD.bazel` (`no_comments`), and `tools/lint/c/BUILD.bazel` (`no_comments`). Removed the harness libpython guard step and did not copy `tools/lint/libpython_link`; no `WORKSPACE`, libpython, cpython, or `harness/` path references remain.
- Verifier suite: `bazel test //third_party:verifier_test //third_party:third_party_verification --nocache_test_results --test_output=errors` -> `Executed 9 out of 9 tests: 9 tests pass.` (`verifier_test`, `verify_itoa`, `verify_memchr`, `verify_serde`, `verify_serde_core`, `verify_serde_json`, `verify_starlark_go`, `verify_template`, `verify_zmij`); `//third_party:third_party_verification` resolves to that 8-test suite.
- Lint suite: `bazel test //tools/lint/... --nocache_test_results --test_output=errors` -> `Executed 3 out of 3 tests: 3 tests pass.` (`//tools/lint:no_sh`, `//tools/lint/c:no_comments`, `//tools/lint/starlark:no_comments`).
- Canonical gate: `bazel run //tools:verify` -> ran `bazel build //...` (`Build completed successfully, 111 total actions`) then `bazel test //third_party/... //core/... //tools/...` (`16 tests pass`). Focused uncached run `bazel test //third_party/... //core/... //tools/... --nocache_test_results --test_output=errors` -> `Executed 16 out of 16 tests: 16 tests pass.` Build: `bazel build //...` -> `Build completed successfully, 1 total action` (cached); `bazel query //...` lists 52 targets.
- Bootstrap: after moving the materialized workspace-status tool aside, `bazel build //tools/build_info:build_info_writer` failed with `BazelWorkspaceStatusAction stable-status.txt failed ... No such file or directory`; restored it with `bazel build --workspace_status_command=/bin/true //third_party/workspace-tools:workspace_status` and documented that fresh-checkout bootstrap in `AGENTS.md`.
- Review: copied provenance (pins, checksums, archives), hermetic native `download_and_extract` fetches and no host `tar`/`unzip`/`patch`/`curl`/compiler/Cargo action, comment-free Go/Starlark sources (Starlark lint passes; Go scan clean apart from test fixture string literals), `git diff --check` clean, new/changed paths owner `999:992`, directories `0770`, files `0660`; no push, tag, publish, or deploy.
- Defect log: `L2-01` Low fixed (serde `extra_srcs` overrides added for the verifier test inputs), `L2-02` Low fixed (fresh-checkout workspace-status bootstrap documented in `AGENTS.md`). No open Critical or High defect. Phase L2 gate: passed.

### Phase L3: Third-party pin pipeline and shared Rust crate pins [DONE]

- [x] L3.1 Define hue-lights' per-crate pin convention: `third_party/<crate>/pin.json`, `<crate>-module-extension.bzl`, `BUILD.bazel`, committed overlay files (`overlay/` or crate-specific overlay dir), and `verify` coverage. The extension must fetch only with Bazel native download/extract, verify `sha256`, fail on missing/malformed/extra-overlay tokens, and never run Cargo or build scripts.
- [x] L3.2 Copy compatible harness pins first: `cfg_if`, `libc`, `memchr`, `itoa`, `zmij`, `serde_core`, `serde`, `serde_json`, and any copied util crate needed. Add `serde_derive` with committed proc-macro overlay/BUILD handling and pin its proc-macro stack (`proc-macro2`, `quote`, `syn`, `unicode-ident` as required), plus feature flags needed by `serde` derive.
- [x] L3.3 Add deterministic tests for the extension/pin verifier integration and a Rust smoke test using derived serde structs and serde_json roundtrip. Keep overlays explicitly in the crate overlay directories; no overlay generated at action time beyond Bazel repository generation.
- [x] L3.4 Verify: `bazel build //third_party/<pinned-group>:all`, `bazel test //third_party:verifier_test --nocache_test_results`, focused Rust smoke tests, and `bazel run //tools:verify`.
- [x] L3.5 Review and log defects: review checksums, overlay provenance, feature sets, proc-macro target kinds, no build.rs execution, modes; log `L3-NN`; commit locally.

#### Phase L3 verification evidence (2026-12-27)

- Extended the per-crate pin convention and documented it in `third_party/README.md`; added `third_party/pin_overlay.bzl` with shared overlay token validation (missing required token, malformed `{{...}}`, unexpected token, non-numeric version patch) and `third_party/pin_overlay_test.bzl` unit tests.
- Copied `cfg_if` `1.0.4` and `libc` `0.2.177` harness pins, kept existing `memchr`, `itoa`, `zmij`, `serde_core`, `serde`, and `serde_json` pins, and added pinned `serde_derive` `1.0.230` with `proc_macro2` `1.0.112`, `quote` `1.0.47`, `syn` `3.0.10`, and `unicode_ident` `1.0.27`, each with committed `pin.json`, module extension, and public `BUILD.bazel` alias. `serde` enables `derive`/`serde_derive` and depends on `@serde_derive//:serde_derive`; `serde_derive` renders a `rust_proc_macro` repository BUILD with manual cfg/check-cfg flags and no build script. `libc`, `proc_macro2`, and `quote` generate BUILD files with explicit flags replacing their probe build scripts; `cfg_if`, `syn`, `unicode_ident`, and `serde_derive` have no build scripts.
- Added `//third_party:pin_overlay_test`, the proc-macro generated-BUILD case in `third_party/verifier_test.go`, and `//tools/smoke:serde_derive_smoke_test` covering serde derive JSON roundtrip, camelCase rename, skipped optional field, unknown-field rejection, and missing-field rejection. All new pin packages are covered by `//third_party:third_party_verification` (`verify_cfg_if`, `verify_libc`, `verify_proc_macro2`, `verify_quote`, `verify_serde_derive`, `verify_syn`, `verify_unicode_ident` pass).
- Verification run: `bazel build //third_party/<pinned-group>:all` for all pinned crate packages and direct builds of each external crate target succeeded; `bazel test //third_party:verifier_test //third_party:pin_overlay_test //tools/smoke:serde_derive_smoke_test --nocache_test_results --test_output=errors` passed 3/3; `bazel run //tools:verify` passed `bazel build //...` and all 25 tests.
- Review: verified upstream URLs/sha256 correspond to fetched archives; overlay helper provenance and error handling checked; `serde`, `serde_core`, `serde_json`, `syn`, `quote`, `proc_macro2`, and `serde_derive` feature sets match their committed Cargo metadata; `serde_derive` is a `rust_proc_macro` target; no Cargo or build-script action runs; new/changed paths are owner `999:992`, directories `0770`, files `0660`; `git diff --check` clean.
- Defect log: `L3-01` Low fixed (`pin_overlay.bzl` initially used an unsupported Starlark `while` loop; replaced with a bounded `for` loop and re-ran the deterministic tests). No open Critical or High defect. Phase L3 gate: passed.

### Phase L4: HTTP, async, and compression dependency closure pin (tokio + reqwest + HTTP/2 + compression) [DONE]

- [x] L4.1 Resolve and pin the minimal closure for `tokio` (runtime, net, time, sync, io-util; no macros unless unavoidable), `reqwest` with `default-features = false`, rustls TLS, HTTP/2, `gzip`, `brotli`, and `deflate`: include `bytes`, `pin-project-lite`, `futures-core`, `mio`, `socket2`, `http`, `hyper`, `hyper-util`, `http-body`, `httparse`, `h2`, `tower-service`, `flate2`, `miniz_oxide`, `adler2`, `crc32fast`, `brotli`, `brotli-decompressor`, `alloc-no-stdlib`, `alloc-stdlib`, and all transitive crates with crates.io URLs and checksums.
- [x] L4.2 Add per-crate `pin.json`, module extensions, BUILD overlays, feature flags, cfg overlays, proc-macro target kinds, and handler overlays for any `build.rs` behavior. No build script runs in Bazel; commit every overlay under its crate's overlay directory. Add these extensions to `MODULE.bazel`.
- [x] L4.3 Add a compile smoke target using reqwest/tokio types and compression feature configuration (no live network), plus unit tests proving feature/wiring and verifier acceptance.
- [x] L4.4 Verify: `bazel build //third_party/<http-group>:all`, Rust compile smoke test, `bazel test //third_party:verifier_test --nocache_test_results`, and `bazel run //tools:verify`.
- [x] L4.5 Review and log defects: review feature unification, build-script replacements, overlay files, proc-macro outputs, checksums, dependency directions, no host tools; log `L4-NN`; commit locally.

#### Phase L4 verification evidence (2026-12-27)

- Pinned 60 new crate packages under `third_party/<crate>/` (`pin.json`, `<crate>-module-extension.bzl`, `BUILD.bazel`): `tokio 1.55.0`, `reqwest 0.12.28`, `hyper 1.13.1`, `hyper-util 0.1.20`, `h2 0.4.21`, `http 1.6.0`, `http-body 1.1.0`, `http-body-util 0.1.5`, `httparse 1.10.1`, `mio 1.2.6`, `socket2 0.6.7`, `bytes 1.12.2`, `pin-project-lite 0.2.19`, `futures-core`/`futures-util`/`futures-channel`/`futures-sink`/`futures-task` 0.3.34, `tower 0.5.3`, `tower-http 0.6.11`, `tower-layer`/`tower-service` 0.3.3, `async-compression 0.4.55`, `compression-codecs 0.4.50`, `compression-core 0.4.34`, `flate2 1.1.4`, `miniz_oxide 0.8.9`, `simd-adler32 0.3.10`, `adler2 2.0.1`, `crc32fast 1.5.0`, `brotli 9.1.6`, `brotli-decompressor 6.4.2`, `alloc-no-stdlib 3.0.0`, `alloc-stdlib 0.3.0`, the `url`/`idna`/`unicode-bidi`/`unicode-normalization`/`tinyvec` stack, `base64`, `bitflags`, `equivalent`, `fnv`, `form_urlencoded`, `indexmap`, `hashbrown`, `ipnet`, `log`, `percent-encoding`, `ryu`, `slab`, `smallvec`, `sync-wrapper`, `tracing`, `tracing-core`, `try-lock`, `want`, and `atomic-waker`. Updated `libc` to `0.2.192` with its 64-bit Linux `linux_time_bits64` build-script cfg and refreshed check-cfg list.
- Feature wiring: `reqwest` has `default-features = false` with `brotli`, `deflate`, `gzip`, `h2`, `http2`; `tokio` has `rt`, `net`, `time`, `sync`, `io-util` plus its implicit optional-dep features (no `macros`). `crc32fast` and `httparse` replace build-script probes with static `--cfg` flags (`stable_arm_crc32_intrinsics`; `httparse_simd`, `httparse_simd_neon_intrinsics`); no build script runs, and no overlay or patch files are needed for this closure. No proc-macro crates are in the closure; `fnv` uses `srcs = ["lib.rs"]`.
- Unit/smoke coverage: added `tools/smoke/http_compression_smoke_test.rs` (3 tests: client builder compression+HTTP/2 configuration and tokio runtime/io/time/sync wiring, gzip/deflate/brotli codec roundtrips, and reqwest decompression of gzip/deflate/brotli over a loopback HTTP server with no live network) and `TestValidateGeneratedBuildRustLibraryFlags` in `third_party/verifier_test.go`.
- Verification: `bazel build --jobs=1` of all 60 new `//third_party/<crate>:all` targets passed; `bazel build --jobs=1 //third_party/libc:all` passed; `bazel test //third_party:verifier_test //third_party:third_party_verification //third_party:pin_overlay_test --nocache_test_results --test_output=errors --jobs=1` passed 77/77; `bazel test //tools/smoke:http_compression_smoke_test --nocache_test_results --test_output=errors --jobs=1` passed 1/1; `bazel test //tools/lint/... --nocache_test_results --test_output=errors --jobs=1` passed 3/3; `bazel run //tools:verify` passed `bazel build //...` and all 86 tests; `git diff --check` clean.
- Review: checked pin URLs/checksums against the crates.io index, converted Cargo features and dependency edges with a local parity checker, verified generated BUILD flags include every observed custom cfg and declared feature, confirmed no build-script or host-tool actions, no comments in code, new/changed paths owner `999:992`, directories `0770`, files `0660`; no push, tag, publish, or deploy.
- Defect log: `L4-01` Low fixed (`fnv` root `lib.rs` srcs selection), `L4-02` Low fixed (`try_lock` rustc 1.92 lint flag), `L4-03` Low fixed (`miniz_oxide` `simd` feature and `simd-adler32` pin restored), `L4-04` Info deferred (rustls TLS closure belongs to Phase L5). No open Critical or High defect. Phase L4 gate: passed.

### Phase L5: TLS dependency closure and ring native overlay [PENDING]

- [ ] L5.1 Pin the `rustls`/`ring` closure with required crates: `rustls`, `rustls-pki-types`, `rustls-webpki`, `ring`, `untrusted`, `subtle`, `zeroize` (if required), `spin` (if required), and all transitive crates; include the rustls provider feature wiring needed by reqwest.
- [ ] L5.2 Build ring's native C/assembly pieces through a committed Bazel overlay using the hermetic LLVM toolchain and `cc_library`, with no `ring` build.rs execution; encode its cfg/feature flags, include generated headers if needed, and link it into the ring Rust library with the correct musl target. Pin/commit every patch and generated overlay file.
- [ ] L5.3 Add tests/smoke target that constructs a rustls client config with the ring provider and verifies the static link path; verify no host compiler appears in `aquery` and no build script action is present.
- [ ] L5.4 Verify: `bazel build //third_party/<tls-group>:all`, TLS smoke test, `bazel test //third_party:verifier_test --nocache_test_results`, `bazel aquery` inspection for native actions, and `bazel run //tools:verify`.
- [ ] L5.5 Review and log defects: review ring ABI/link flags, musl compatibility, crypto provider setup, compile flags, no build.rs, hermeticity; log `L5-NN`; commit locally.

### Phase L6: Pin the `libharness` release archive and link smoke test [PENDING]

- [ ] L6.1 Add `third_party/libharness/` with `pin.json` for the approved H5 release asset (GitHub URL, version, archive sha256, owner/repo, asset, and extracted archive-file metadata per the pin schema), a module extension that fetches and extracts `lib/libharness.a` and `include/libharness.h` without host tools, and verifier-compatible checksum coverage for the archive and static library. Use the latest approved pin source recorded in Notes (currently `v0.3.27`; `v0.3.26` is superseded and unstripped).
- [ ] L6.2 Expose a Bazel `cc_import`/library target for the static archive and header, wire the extension in `MODULE.bazel`, and add a Rust or C smoke target that links the archive and calls `libharness_build_info()` and `libharness_string_free` through the C ABI. Use the exact H5 URL and sha256; never fabricate values.
- [ ] L6.3 Verify: `bazel build //third_party/libharness:all`, `bazel test //third_party:verifier_test --nocache_test_results`, the link smoke test, and `bazel run //tools:verify`.
- [ ] L6.4 Review and log defects: review pin provenance, archive layout, static link order/flags, header match, checksums, hermeticity; log `L6-NN`; commit locally.

### Phase L7: `libhue` trust inputs, HTTP client, and SSDP discovery [PENDING]

- [ ] L7.1 Implement `core/libhue` library foundation: public error type with stable categories and context (no secrets), bridge trust configuration parsed from `HUE_BRIDGE_CERT_SHA256` (exact 64 lowercase hex; fail closed) and `HUE_APPLICATION_KEY`, bridge endpoint type (`host[:port]`, default 443), and config validation.
- [ ] L7.2 Implement the async HTTPS client with reqwest/tokio/rustls: custom embedded cert verifier comparing the leaf certificate DER SHA-256 to the configured fingerprint, no hostname/IP verification bypass, `hue-application-key` header injection, bounded connect/read/total timeouts, HTTP/1.1 and HTTP/2 support, compression, retry policy limited to idempotent GET/SSE requests with capped backoff and jitter, and error mapping that redacts the app key.
- [ ] L7.3 Implement hand-rolled SSDP M-SEARCH discovery over UDP with bound timeouts and bridge response parsing; deterministic selection of one bridge or explicit error for none/multiple. Support explicit `--bridge`/`HUE_BRIDGE_HOST` override with no discovery in that path.
- [ ] L7.4 Add unit tests for fingerprint parsing/accept/reject, mismatched cert, app-key header presence/redaction, timeout/error mapping, SSDP packet parsing/selection/timeouts, and a hermetic loopback TLS mock using committed test cert/key. Include a C test assert that the client does not accept other certificates.
- [ ] L7.5 Verify: `bazel test //core/libhue/... --nocache_test_results --test_output=errors` and `bazel build //core/libhue:libhue`.
- [ ] L7.6 Review and log defects: review trust boundary, TLS verification, secret handling, timeouts, retry idempotency, UDP bounds, no host network in tests; log `L7-NN`; commit locally.

### Phase L8: `libhue` CLIP v2 read models and resource queries [PENDING]

- [ ] L8.1 Implement typed serde-derived CLIP v2 read models for bridge resource, lights, rooms, zones, grouped lights, scenes, and resource metadata/errors. Model nullable/optional fields explicitly and use strict enough parsing to reject unknown required shapes while tolerating bridge additive fields where appropriate.
- [ ] L8.2 Implement async queries: bridge info, list/get lights, unified group view over rooms and zones with their grouped-light state and child light IDs, and list scenes. Define resource ID domain types and stable not-found/validation errors.
- [ ] L8.3 Add hermetic mock-bridge tests over loopback TLS for successful responses, empty lists, missing resources, malformed/unauthorized/error responses, group mapping edge cases (room without light, zone, grouped light owner), scene listing, and secret-free errors.
- [ ] L8.4 Add opt-in live-bridge tests gated by environment variables for a read-only smoke of the same queries; they must be skipped in the default test run.
- [ ] L8.5 Verify: `bazel test //core/libhue/... --nocache_test_results --test_output=errors`; inspect test skip behavior with live env unset; `bazel run //tools:verify`.
- [ ] L8.6 Review and log defects: review typed model accuracy, additive compatibility, error contracts, ID handling, test determinism; log `L8-NN`; commit locally.

### Phase L9: `libhue` writable state models and mutation operations [PENDING]

- [ ] L9.1 Implement the full typed writable CLIP v2 light and grouped-light state surface using serde derive: on, dimming, dimming_delta, color (xy), color_temperature (mirek), gradient, effects, alert, dynamics, signaling, and all fields/types needed by the bridge contract, with validation for ranges and mutually consistent fields and presence of at least one mutation field.
- [ ] L9.2 Implement async `set_light`, `set_group` (targeting grouped_light), and `recall_scene` operations. Validate before network I/O, serialize only intended state fields, handle bridge success and per-resource errors, and expose result types indicating accepted state for store patching.
- [ ] L9.3 Add tests for every state field serialization/deserialization, optional/empty object rejection, range boundaries, unknown field handling, command response success/error, and roundtrip through a hermetic mock TLS bridge. Include tests that malformed arguments cause no HTTP request.
- [ ] L9.4 Verify: `bazel test //core/libhue/... --nocache_test_results --test_output=errors` and `bazel run //tools:verify`.
- [ ] L9.5 Review and log defects: review CLIP v2 schema fidelity, validation placement, idempotency of PUTs, error mapping, secret redaction; log `L9-NN`; commit locally.

### Phase L10: `libhue` SSE event stream client [PENDING]

- [ ] L10.1 Implement typed CLIP v2 SSE event parsing and async stream API for `GET /eventstream/clip/v2`: handle SSE comments/keepalives, multiline data, event and ID fields, array/batch payloads, add/update/delete resource event types, and malformed-frame errors without panicking.
- [ ] L10.2 Define async streaming interface with cancellation and reconnect/termination behavior owned by caller (host), bounded buffering and clean shutdown; no unbounded channel or fire-and-forget task inside the library.
- [ ] L10.3 Add deterministic tests using a hermetic loopback TLS SSE mock for repeated events, split chunks, keepalives, multiline data, malformed frames, reconnect/cancel behavior, and resource update decoding. Add opt-in live SSE smoke test gated by environment variables.
- [ ] L10.4 Verify: `bazel test //core/libhue/... --nocache_test_results --test_output=errors` and `bazel run //tools:verify`.
- [ ] L10.5 Review and log defects: review parser robustness, cancellation/drop, buffer bounds, event typing, auth/TLS reuse, no secret logging; log `L10-NN`; commit locally.

### Phase L11: `core/tools` backend trait and read tools [PENDING]

- [ ] L11.1 Create `core/tools` library with `HueBackend` trait covering bridge info, list/get lights, list/get groups, list/get scenes, set light, set group, and recall scene, with result/error types compatible with JSON tool results and no state-store dependency.
- [ ] L11.2 Implement tool definitions and JSON Schemas for `hue_bridge_info`, `hue_list_lights`, `hue_get_light`, `hue_list_groups`, `hue_get_group`, and `hue_list_scenes`, plus handlers that validate object arguments, reject unknown/invalid fields, call the backend, and return stable JSON success/error envelopes.
- [ ] L11.3 Add deterministic tests using a fake `HueBackend` for schema definitions, argument validation, missing/extra/wrong-type arguments, backend error mapping, JSON result shapes, and no panic on malformed values.
- [ ] L11.4 Verify: `bazel test //core/tools/... --nocache_test_results --test_output=errors` and `bazel run //tools:verify`.
- [ ] L11.5 Review and log defects: review tool contract names/schemas, JSON error stability, no secrets, trait boundary simplicity; log `L11-NN`; commit locally.

### Phase L12: `core/tools` mutation tools [PENDING]

- [ ] L12.1 Add definitions, JSON Schemas, and handlers for `hue_set_light`, `hue_set_group`, and `hue_recall_scene`, accepting the full typed writable state surface (on, dimming, dimming_delta, color xy, color_temperature mirek, gradient, effects, alert, dynamics, signaling) with strict argument validation and clear error results for missing IDs or empty states.
- [ ] L12.2 Ensure the tools schema mirrors the library's typed validation and serializes only requested state fields; tests use the fake backend to assert parsed payloads, validation errors before backend calls, bridge error propagation, and stable JSON result envelopes.
- [ ] L12.3 Verify: `bazel test //core/tools/... --nocache_test_results --test_output=errors` and `bazel run //tools:verify`.
- [ ] L12.4 Review and log defects: review full state surface parity with L9, schema/argument strictness, no hidden mutation, deterministic tests; log `L12-NN`; commit locally.

### Phase L13: `core/harness` NgRx-style state store [PENDING]

- [ ] L13.1 Create `core/harness` library with an explicit state model: resource snapshots keyed by resource type/id, listener status, seed generation, and derived selectors for bridge info, lights, unified groups, scenes, and error/not-found states.
- [ ] L13.2 Implement explicit actions (seed loading/success/failure, SSE event received, listener connected/disconnected, live fetch started/succeeded/failed, set applied), a pure reducer with immutable transitions, a store dispatch/read interface, and bounded notifications/change observation if needed by the host.
- [ ] L13.3 Keep effects (HTTP/SSE/background tasks) outside the pure reducer; define the effect boundary that L14 will implement. The store must not depend on the network client's concrete internals.
- [ ] L13.4 Add deterministic unit tests for reducer transitions, add/update/delete event merges, listener status/generation transitions, failed set no-op, selector results, cache invalidation/missing resources, and no mutation aliasing.
- [ ] L13.5 Verify: `bazel test //core/harness/... --nocache_test_results --test_output=errors` and `bazel run //tools:verify`.
- [ ] L13.6 Review and log defects: review single ownership, reducer purity, bounded state, no hidden I/O in reducer, naming; log `L13-NN`; commit locally.

### Phase L14: `core/harness` backend, SSE effects, cache fallback, and startup seed [PENDING]

- [ ] L14.1 Implement `HueBackend` in `core/harness` over `libhue` and the store: cache-first reads when listener connected and resource present; live GET fallback with store update when cache misses or listener disconnected; set success dispatches the requested state patch; set failure leaves cache untouched.
- [ ] L14.2 Implement startup resolution of Hue bridge and secrets (config validation, env/flag/SSDP precedence), authenticated seed `GET /clip/v2/resource` that populates all resources, and fail-fast startup error reporting. Start the background SSE listener with owned cancellation, bounded retry backoff/jitter, and live fallback while disconnected.
- [ ] L14.3 Wire observer/tool-call events for host streaming and tool logging without logging secrets. Ensure all tasks have owners, joins on shutdown, and no unbounded queues or locks held across awaits.
- [ ] L14.4 Add hermetic integration tests with a loopback TLS mock bridge and SSE stream: seed success/failure, event updates reflected in selectors, listener disconnect fallback/live fetch, reconnect reseed, set success patch and failure no-op, startup fail-fast on missing/malformed secrets, SSDP/override choice, cancellation/shutdown. Add opt-in live smoke test.
- [ ] L14.5 Verify: `bazel test //core/harness/... --nocache_test_results --test_output=errors` and `bazel run //tools:verify`.
- [ ] L14.6 Review and log defects: review concurrency ownership/joins, bounded retry/timeout, cache coherence, lock scope, fail-fast behavior, secret redaction; log `L14-NN`; commit locally.

### Phase L15: `core/harness` host CLI and C ABI client [PENDING]

- [ ] L15.1 Implement the host's C ABI client for `libharness`: load/bootstrap `hue-lights` common config through `libharness_config_load`, pass config and tool definitions JSON to `libharness_agent_new` with tool executor, observer, null policy, and the startup snapshot as `initial_context`, run one-shot turns and line-based REPL turns, and free all returned strings correctly. Verify no duplicate framework config parsing in the host.
- [ ] L15.2 Implement argument handling: `--help`, `--version`, `--config <path>`, `--bridge <host[:port]>`, optional one-shot prompt; unknown/missing arguments error with exit code 2; line-based stdin REPL and one-shot streaming response output to stdout, errors to stderr, `/exit`/`/quit`/EOF graceful behavior. Build the hue harness host binary stripped by default with `rustc_flags = ["-Cstrip=symbols"]` (matching `harness_cli`; an optional dbg compilation-mode config setting may omit it for local debugging); normal fastbuild/opt output must have no `.debug_*` sections and no `.symtab`/`.strtab` while `--version` still reports the stamped metadata.
- [ ] L15.3 Build the startup snapshot once from the seeded store and before the first model call in both REPL and one-shot modes: compact labeled text with `Lights` and `Groups` sections sorted by name then ID; every light shows ID, name, on/off, brightness percentage, and color (`xy` or mired) when present; every unified room/zone group shows ID, name, kind, member light IDs/names, and the same compact state; omit scenes, alerts, effects, gradients, and raw CLIP objects. If the snapshot cannot fit the configured context budget at startup, fail startup clearly before accepting input or sending a model request; never truncate it. Do not display the context message as a REPL user turn.
- [ ] L15.4 Implement startup order: help/version first; config load/bootstrap; Hue secret/config validation; bridge resolution; authenticated seed; build and validate the startup snapshot; only then accept input. SSE failure degrades to live reads and retries; startup failures exit 1 with clear non-secret errors. System prompt comes only from config.
- [ ] L15.5 Add deterministic tests using loopback mock OpenAI SSE and mock Hue TLS bridge: config bootstrap/non-TTY failure, missing secrets, discovery/override, one-shot tool roundtrip through real tools, REPL multiple turns, snapshot content/order/membership/state formatting and injection before the first user message after the system prompt in both REPL and one-shot, overflow startup failure without truncation, snapshot not shown as a REPL turn, streaming text, tool error continuation, startup fail-fast, clean shutdown, and exit codes. Include an ELF section check that the built hue harness binary is stripped.
- [ ] L15.6 Verify: `bazel test //core/harness/... //core/tools/... //core/libhue/... --nocache_test_results --test_output=errors`, binary `--help`/`--version` checks, and `bazel run //tools:verify`.
- [ ] L15.7 Review and log defects: review C ABI/binary ownership, exit codes, startup ordering, snapshot content/secrecy/ordering/pruning/overflow, cancellation/join, no secret output, no network preflight before turn; log `L15-NN`; commit locally.


### Phase L16: End-to-end hermetic tests and opt-in live-bridge checks [PENDING]

- [ ] L16.1 Build a hermetic end-to-end test stack: mock Hue TLS bridge with seed resources, mutable state endpoints, SSE event stream, cert/key fixture matching the injected fingerprint, plus mock OpenAI SSE endpoint that emits tool calls for real Hue tools and consumes their results. Test one-shot and REPL flows, cache updates from SSE, live fallback, group/scene operations, and failure paths.
- [ ] L16.2 Add opt-in live Hue bridge checks gated by environment variables (`HUE_LIVE_BRIDGE=1` plus injected host/fingerprint/app key) covering read-only and clearly scoped mutation tests that restore state; skip by default and never run in Bazel sandbox without opt-in.
- [ ] L16.3 Verify full hue-lights gates: `bazel build //...`, `bazel test //third_party/... //core/... //tools/... --nocache_test_results --test_output=errors`, `bazel run //tools:verify`, and inspect hermetic test logs for network-only-on-loopback behavior.
- [ ] L16.4 Review and log defects: review e2e determinism, fixture/cert pinning, opt-in gating, no real bridge writes by default, secret leakage; log `L16-NN`; commit locally.

### Phase L17: Documentation, final audit, and completion [PENDING]

- [ ] L17.1 Write `core/libhue/README.md`, `core/tools/README.md`, and `core/harness/README.md` covering public APIs, env vars/trust closure, config and bootstrap, tool schemas/semantics, state store behavior, startup/fail-fast and SSE fallback, CLI usage, and verification commands. Update `AGENTS.md` with the final canonical verify policy and release/pin notes.
- [ ] L17.2 Audit all changed files in both repositories: no comments in code, no `WORKSPACE`, ownership/modes, no unrelated edits, no harness-only references in hue-lights, no secret literals, docs synchronized with behavior, and all pins/overlays documented. Confirm the release artifacts are stripped: the hue harness binary has no debug/`.symtab`/`.strtab` sections and the pinned `libharness` archive has no `.debug_*` sections while retaining its linkable symbols.
- [ ] L17.3 Run final verification: `bazel build //...` and `bazel test //third_party/... //core/... //tools/... --nocache_test_results` in both affected repos, `bazel run //tools:verify`, and focused harness tests. Record any environment-blocked results with evidence.
- [ ] L17.4 Review the complete diff and defect logs; fix or classify remaining defects; log `L17-NN`; mark the plan complete only when no open Critical or High defects remain; commit locally in hue-lights (and any final harness doc-only change if needed, without pushing).
- [ ] L17.5 Record final provenance: `libharness` release tag/URL/sha256, pinned dependency groups, live-test opt-in variables, and known limitations.

## Notes

- 2026-12-27: Stripping requirement added: `libharness` release archive is now stripped of debug/unneeded symbols (preserving linkable symbols), and the hue harness host binary must be stripped by default with `-Cstrip=symbols`; both are audited in Phase L17.
- 2026-12-27: Fixed `H2-01` in harness commit `38b0255` (`core/framework: normalize malformed tool-call arguments in history`); `//core/framework/...` passed 17/17 tests, including both prompt renderers and the C ABI regression, with `//core/harness_cli:session_test` compile-verified but link environment-blocked by host memory.
- 2026-12-27: Released `libharness` pin source: version `v0.3.26`, tag commit `c1cfc616b2eeff917bc684946716fd0b74f6cdf3`, asset URL https://github.com/ChronicCmposer/harness/releases/download/v0.3.26/libharness-linux-aarch64-musl-v0.3.26.tar.gz, SHA-256 `875582746c2a6dd022fbd309db016dd6ce83d901587d7f6c3f231dec0329e814`.
- 2026-12-27: Republished stripped `libharness` pin source: version `v0.3.27`, tag commit `8547bfb9555087e7b882f34927db9891c99e2506`, asset URL https://github.com/ChronicCmposer/harness/releases/download/v0.3.27/libharness-linux-aarch64-musl-v0.3.27.tar.gz, SHA-256 `e198522fc3bf3d92555fd0da3b9c10f4f5d313479af08d0a1c54bcafaaa9f4f8`, archive size 16,504,578 bytes. This supersedes `v0.3.26` as the downstream pin source; `v0.3.26` remains available but contains the unstripped archive.
- For Bazel commands that compile or link heavy Rust targets (especially libpython-linked `harness_cli`, `session_test`, `e2e_test`, or full `//...` test suites), use `--jobs=1` so linking does not overwhelm the remote executor; record any environment-blocked result with evidence.
- 2026-12-26: Plan created from the completed design grilling. No implementation changes have been made.
- Phase H5 and any release push require explicit user approval. Do not treat a local build as a published release pin.
- Do not introduce Cargo, rustup, host `tar`, `unzip`, `patch`, or shell scripts in Bazel actions; overlays must carry every `build.rs` replacement and native build definition.
- Keep the `hue-lights` and `harness` defect logs current at the end of every phase; an open Critical or High defect blocks the next phase.
