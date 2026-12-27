---
status: planned
phase: 5
updated: 2026-12-27
---

# Implementation Plan — libharness shared session UI

## Goal

Give every harness host the same terminal session behavior by moving the interactive session UI into the Harness framework and exporting it through `libharness`, then make `hue-harness` consume that shared session.

The finished work has these results:

- The full session UI lives in `core/framework`: color theme and terminal color check, section renderer, reasoning and response streaming, tool-call arguments and indented results, per-step and session stats, raw-mode multiline Vim editor, key decoding, input handling, search and history, `/exit`, `/quit`, `/clear`, Ctrl+C and signal handling, and the input/turn loop.
- `libharness` runs the session through a Rust API for `harness_cli` and a C ABI session API for `hue-harness`. Hosts supply loaded config, tools, callbacks, initial context, program label, and the optional one-shot prompt.
- Hue-specific secret redaction is applied to every displayed and observer-delivered string, including streaming deltas where a secret is split across fragments.
- `harness_cli` is a thin host: CLI arguments, the `harness` config path, Python tool registration, the `build_info` tool, and the binary entry point.
- `hue-harness` keeps startup, bridge trust and discovery, state log, authenticated seed, SSE listener, cache/state store, snapshot generation, and Hue tool callbacks. It removes its custom observer, text sink, tool log sink, and line-based input loop.
- The four color settings `textColor`, `thinkingTextColor`, `toolCallColor`, and `agentResponseColor` move into the shared common config schema with the existing defaults and validation.
- Both hosts get full session parity. Only the program label differs: `harness-cli` or `hue-harness`.
- `hue-harness <prompt>` runs one prompt through the shared renderer with per-step stats, no prompt, no editor, no REPL commands, and no session summary, then exits.
- A new approved `libharness` release is pinned in Hue-lights before Hue-lights adopts the new session API.

## Phase protocol

Every phase completes in one context window, runs in sequence, and ends only after all four responsibilities are complete:

1. **Implement** the phase tasks and focused tests.
2. **Verify** using the phase's exact Bazel commands and any stated manual or query checks. Fix failures before proceeding, or record an environment-blocked result with evidence.
3. **Review** the phase diff against the loaded philosophy skills and repository rules, including contract compatibility, error and secret handling, bounded waits and buffers, comment-free sources, ownership and modes (`999:992`, directories `0770`, files `0660`), and no host tools in Bazel actions.
4. **Classify and log defects** in the phase's defect log. Use IDs `S<phase>-NN` for harness phases and `U<phase>-NN` for Hue-lights phases. Record an entry for every defect and write `No defects found.` when none are found. Each entry states severity (`Critical`, `High`, `Medium`, `Low`, or `Info`), category, status (`open`, `fixed`, `deferred`, or `blocked`), evidence, description, and resolution or next step. Open `Critical` or `High` defects block the next phase. Fixed defects with testable behavior get a regression test.

Defect logs, appended to and never rewritten:

- Harness phases: `/root/dev/harness/docs/defects/2026-12-26-libharness.md`
- Hue-lights phases: `/root/dev/hue-lights/docs/defects/2026-12-26-hue-lights.md`

Git and release rules:

- Commit locally in each changed repository at the end of each phase after review and defect logging.
- Do not push, tag, publish, or deploy in any phase except Phase S9, and only after the user explicitly approves the release step.
- If release approval is not granted in Phase S9, stop there with a blocked defect and do not start the Hue-lights phases that need the new pin.
- Never force-push and never rewrite existing history.
- Do not add a `WORKSPACE` file. Run no host `tar`, `unzip`, `patch`, `curl`, compiler, or package manager from Bazel actions.
- Keep all Starlark, Rust, Go, C, and header source files comment-free.
- Keep the existing run-local and repository plan copies synchronized only where this plan edits them.
- Use `--jobs=1` for heavy Rust compilation or linking. The known environment-blocked libpython static-link targets in Harness (`//core/harness_cli:session_test`, `python_eval_suite_test` or equivalent) are recorded as environment-blocked with evidence, not code defects.

## Context and Decisions

The previous Hue-lights plan is complete and pinned `libharness` `v0.3.27`. This plan is additive: it moves session behavior into the framework, adds a C ABI session runner, and updates the Hue host and downstream pin.

| Decision | Rationale | Source |
|----------|-----------|--------|
| Move the full terminal/session UI from `core/harness_cli` into `core/framework` | User chose full interactive session parity for both harnesses | Design discussion 2026-12-27 |
| `libharness` owns the session input loop, agent creation, renderer/observer wiring, editor, stats, and exit behavior | User chose that libharness owns the loop rather than each host owning a loop | Design discussion 2026-12-27 |
| Session runner accepts the already-loaded config JSON or common config value; hosts keep startup bootstrap ordering | Keeps Hue startup seed/snapshot ordering and existing `libharness_config_load` behavior | Design discussion 2026-12-27 |
| Framework owns rendering and exposes a host redaction input plus optional redacted observer hook | Keeps Hue bridge-key redaction in the shared output path and lets hosts observe sanitized events | Design discussion 2026-12-27 |
| Native Rust session API accepts Rust tool registrations and policy objects; C ABI session API accepts tool definitions JSON and callbacks | `harness_cli` keeps native Python and build-info tools; hue-harness uses the C ABI | Design discussion 2026-12-27 |
| Only the program label varies between hosts; prompts, colors, tool lines, stats, REPL commands, key handling, and exit semantics are shared | Full parity by default | Design discussion 2026-12-27 |
| One-shot mode uses shared rendering and per-step stats, skips prompt/editor/REPL commands/session summary, then exits | User chose shared rendering without summary for one-shot | Design discussion 2026-12-27 |
| Promote `textColor`, `thinkingTextColor`, `toolCallColor`, and `agentResponseColor` into `CommonConfig` | Both hosts use the same fields and defaults; existing configs remain valid | Design discussion 2026-12-27 |
| Hue host keeps redacting tool output before returning it to the framework; framework also redacts all UI and observer text | Model context must not contain the application key; display and observer output must not contain it either | Design discussion 2026-12-27 |
| `harness_cli` becomes a thin host and its old UI source files are removed | User chose a physical move into the framework, not a duplicate copy | Design discussion 2026-12-27 |
| C ABI session options carry optional injected I/O hooks for embedding and hermetic tests; null I/O means process stdio with the full raw-mode TTY editor | Preserves full terminal behavior for real hosts while allowing existing host tests to capture streams deterministically | Implementation requirement for this plan |
| No new third-party crate pins are needed; the shared session code uses already pinned `libc`, `serde`, `serde_json`, and framework crates | All UI/session dependencies already exist in Harness | Repository inspection 2026-12-27 |
| New `libharness` pin requires a new published release; expected patch bump is `v0.3.29` after approval | Downstream pin must be immutable and published rather than a local build | Existing release and pin rules |

## Harness phases

### Phase S1: Shared common config color fields

- [x] S1.1 Move the four UI color fields into `core/framework/src/config_file.rs`: add `textColor`, `thinkingTextColor`, `toolCallColor`, and `agentResponseColor` to the common field schema, with defaults `#ffffff`, `#b0b0b0`, `#ffffff`, and `#ffffff`. Validate each as `#RRGGBB` case-insensitive hex with field-specific errors; parse, serialize, debug-format, and bootstrap-write all four fields.
- [x] S1.2 Update `CommonConfig` to carry the four color values and validate them through the shared config path. Keep existing endpoint, model, budget, and limit validation behavior unchanged.
- [x] S1.3 Update `core/harness_cli/src/config.rs` to stop listing color fields as extension fields and instead populate its existing public `Config` color fields from the shared common config. Preserve all existing `Config` parsing, defaults, serialization, bootstrap behavior, and public API for `harness_cli` callers.
- [x] S1.4 Update framework config tests and `harness_cli` config tests: missing colors use defaults, custom colors parse and serialize, invalid color is rejected with the field name, old config JSON remains accepted, bootstrap writes the color fields, and unknown fields still fail.
- [x] S1.5 Document the shared color schema and defaults in `core/framework/README.md` and `core/harness_cli/README.md`.
- [x] S1.6 Verify: `bazel test //core/framework:config_file_test //core/framework:config_test //core/harness_cli:config_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` and `bazel build //core/framework:framework_core //core/harness_cli:harness_cli_core --jobs=1`.
- [x] S1.7 Review and log defects: review schema compatibility, default/validation parity, secret handling, comment-free sources, ownership and modes; log `S1-NN` in the harness defect log; commit locally.

### Phase S2: Framework session library — theme, renderer, and stats

- [x] S2.1 Add a `framework_session` Rust library target under `core/framework` (for example `//core/framework:framework_session`) using the existing pinned dependencies. It exposes the shared UI modules to both native Rust and C ABI code; it does not depend on `harness_cli`.
- [x] S2.2 Move `theme.rs`, `render.rs`, and `stats.rs` from `core/harness_cli/src` into the framework session library. Change theme construction to read shared color values from `CommonConfig` (or an explicit color settings value) rather than a harness-cli-only `Config`; keep `from_colors`, terminal color capability checks, color parsing, quantization, section rendering, tool formatting, and stats formatting behavior unchanged.
- [x] S2.3 Move the theme, renderer, and stats tests into framework test targets, adapting imports and using shared common config values. Update `core/harness_cli` source, BUILD targets, and existing tests to import these modules from `framework_session`; delete the moved source files from `harness_cli`.
- [x] S2.4 Update framework and `harness_cli` docs for the new shared UI module location and dependency direction.
- [x] S2.5 Verify: `bazel test //core/framework:theme_test //core/framework:render_test //core/framework:stats_test //core/framework:config_test //core/harness_cli:config_test //core/harness_cli:cli_test --jobs=1 --nocache_test_results --test_output=errors` and `bazel build //core/harness_cli:harness_cli_core --jobs=1`.
- [x] S2.6 Review and log defects: review behavior parity of ANSI/plain output, tool formatting, stats, common color mapping, dependency direction, comment-free sources, ownership and modes; log `S2-NN`; commit locally.

### Phase S3: Shared input and key decoding

- [x] S3.1 Move `input.rs` and `keys.rs` from `core/harness_cli/src` into `framework_session`, preserving public types, line decoding, TTY/secret reading, non-TTY polling, key decoding, timeouts, paste handling, and bounded limits.
- [x] S3.2 Update `core/harness_cli` editor and session imports, BUILD targets, and tests to use the framework modules. Move `input_test.rs` and any key-decoder-specific tests to framework test targets; keep editor/Vim tests in `harness_cli` temporarily until Phase S4.
- [x] S3.3 Verify: `bazel test //core/framework:input_test //core/framework:framework_session //core/framework:theme_test //core/harness_cli:editor_test //core/harness_cli:vim_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` and `bazel build //core/framework:framework_session --jobs=1`.
- [x] S3.4 Review and log defects: review input error handling, bounded buffers, timeout behavior, shared exports, comment-free sources, ownership and modes; log `S3-NN`; commit locally.

### Phase S4: Shared raw-mode editor

- [x] S4.1 Move `editor.rs` and the editor/Vim test suites from `core/harness_cli` into `framework_session`, preserving the raw-mode editor, insert/normal/visual modes, search/history, multiline editing, terminal protocol enter/leave, screen clearing, cursor/layout behavior, and all public editor APIs.
- [x] S4.2 Update the session module and BUILD targets to import the framework editor. Remove the moved editor source and test files from `harness_cli`; do not leave duplicate copies.
- [x] S4.3 Move and update every editor and Vim test into framework targets, removing `harness_cli` core-specific config dependencies by using shared color values.
- [x] S4.4 Verify: `bazel test //core/framework:editor_test //core/framework:vim_test //core/framework:input_test //core/framework:render_test //core/framework:theme_test --jobs=1 --nocache_test_results --test_output=errors` and `bazel build //core/harness_cli:harness_cli_core --jobs=1`.
- [x] S4.5 Review and log defects: review editor behavior parity, terminal cleanup, unbounded input handling, panic-free key decoding, comment-free sources, ownership and modes; log `S4-NN`; commit locally.

### Phase S5: Shared shutdown and signal handling

- [x] S5.1 Move `signal.rs` into `framework_session`, preserving graceful then forced shutdown state transitions, SIGINT/SIGTERM installation, global signal tracking, cancellation token propagation, shutdown monitor stop/join, terminal restoration, and exit code behavior.
- [x] S5.2 Update `core/harness_cli` session wiring and tests to use the framework signal module. Keep signal handling generic and independent of host config; the shutdown notice text uses the shared program label passed at session start.
- [x] S5.3 Add deterministic tests for shutdown state transitions, graceful/force request behavior, monitor cancellation, monitor stop/join, and terminal restoration calls using injected state/fakes where global signal state would otherwise be racy.
- [x] S5.4 Verify: `bazel test //core/framework:signal_test //core/framework:session_test //core/framework:editor_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` (create or rename the focused signal/session target as needed) and `bazel build //core/harness_cli:harness_cli_core --jobs=1`.
- [x] S5.5 Review and log defects: review cancellation and thread joins, lock scope, signal test determinism, restored terminal state, comment-free sources, ownership and modes; log `S5-NN`; commit locally.

### Phase S6: Shared native Rust session runtime

- [x] S6.1 Move the session state and loop from `core/harness_cli/src/session.rs` into `framework_session`. Provide a native Rust session API that accepts the shared common config, a `ToolRegistry` with host tools, a policy, initial context, program label, optional one-shot prompt, and injectable input/output/error I/O. It creates the agent internally and owns the observer, renderer, stats, input loop, prompt/editor selection, and exit behavior.
- [x] S6.2 Support the complete behavior set: full interactive REPL with prompt, raw-mode editor on TTY and `StdinInput` when non-TTY, `/exit`, `/quit`, `/clear`, EOF, blank-line handling, turn errors continuing the REPL, per-step assistant/tool stats, session summary on REPL exit, one-shot rendering with per-step stats and no summary, graceful/forced shutdown, write-error handling, and correct exit codes.
- [x] S6.3 Remove host-specific pieces from the moved code: no `Config`, Python tool, build-info tool, `harness_cli` config path, or host observer structure belongs inside `framework_session`. `harness_cli` constructs the common config, registers its Python and `build_info` tools, passes the `harness-cli` program label and config path as needed, and calls the shared runtime.
- [x] S6.4 Move generic session tests to framework targets using mock tools and loopback model SSE servers. Keep `harness_cli` tests for Python tool registration, `build_info`, config integration, CLI argument behavior, and the thin host wrapper. Verify the moved source no longer exists in `harness_cli`.
- [x] S6.5 Verify: `bazel test //core/framework:session_test //core/framework:theme_test //core/framework:render_test //core/framework:stats_test //core/framework:editor_test //core/framework:vim_test //core/framework:input_test //core/framework:signal_test //core/harness_cli:config_test //core/harness_cli:cli_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` and `bazel build //core/harness_cli:harness_cli_core //core/harness_cli:harness_cli_session --jobs=1`.
- [x] S6.6 Review and log defects: review API contract, error and exit semantics, resource cleanup, runtime creation, reentrant observer safety, no duplicated config parsing, comment-free sources, ownership and modes; log `S6-NN`; commit locally.

### Phase S7: Redaction pipeline and observer tee

- [x] S7.1 Add generic host-secret redaction input to the shared session runtime: automatic redaction of the model `apiToken` plus optional host-supplied secret strings. Apply redaction to every displayed fragment, reasoning fragment, tool name/arguments/result, stats/notice/error text, and observer JSON payload.
- [x] S7.2 Implement streaming-safe redaction for text and reasoning deltas: hold back only a bounded suffix that can be a prefix of a secret, flush safe text as soon as possible, and flush held text at section/turn/session end. A secret split across arbitrary deltas must never appear in rendered output or observer payloads. Redact longer secrets before shorter overlapping secrets.
- [x] S7.3 Add an optional observer tee hook to the shared session runtime. It receives observer events after redaction, with the same event types and payload fields as the existing C ABI observer contract. No host UI observer is required for rendering.
- [x] S7.4 Add tests for automatic API-token redaction, host secret redaction, split-delta secrets, multiple/overlapping secrets, empty secret handling, redaction in tool arguments/results, redaction in error/notice/stats output, observer payload redaction, and no secret in returned error details. Verify `[REDACTED]` replacement and bounded buffering behavior.
- [x] S7.5 Update the framework session README and public Rust API docs. Verify: `bazel test //core/framework:session_test //core/framework:c_api_test //core/framework:redaction_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` (use the focused test target names added during implementation) and `bazel build //core/harness_cli:harness_cli_core --jobs=1`.
- [x] S7.6 Review and log defects: review redaction boundary, streaming buffer bound, observer secrecy, error redaction, replacement ordering, comment-free sources, ownership and modes; log `S7-NN`; commit locally.

### Phase S8: C ABI session runner and header contract

- [x] S8.1 Extend `core/framework/include/libharness.h` with an additive C ABI session contract while preserving all existing agent, config, build-info, and string-free declarations. Define an options struct with config JSON, tools JSON, tool executor, optional redacted observer tee, optional policy, user data, initial context, required non-empty program label, optional one-shot prompt (null means REPL; empty is invalid), optional JSON array of redaction secrets, and optional injected I/O hooks.
- [x] S8.2 Define the optional injected I/O contract for hermetic and embedded use: line-read callback returning line/eof/shutdown/error with borrowed text valid until the next callback or session end, output write callback with stdout/stderr stream selector, TTY query callback, and clear-screen callback. Document that null I/O uses process stdio and the full raw-mode TTY editor, theme check, and signal handling. Document the session-run status and exit-code contract: setup errors return a non-OK status with structured non-secret error JSON; a completed session returns OK with its exit code.
- [x] S8.3 Implement the C ABI runner in `core/framework/src/c_api.rs` using `framework_session`: parse strict common config JSON including colors, build callback-backed dynamic tools, wrap policy/observer/executor callbacks, parse redaction secrets, apply redaction to UI and observer output, create the shared session, run REPL or one-shot mode, contain panics at every extern boundary, clean up all owned handles/strings, and leave existing `libharness_agent_*` behavior unchanged.
- [x] S8.4 Add C ABI tests for create/run lifecycle, one-shot and REPL output, tool callbacks, colors and rendered tool lines using injected I/O, stats and summary behavior, program-label errors, invalid/null options, invalid config/tools/prompt, redaction secrets, observer tee redaction, shutdown/EOF, panic containment, and string ownership. Use loopback mock model servers and injected I/O; add a default-stdio smoke test via a child helper or PTY where the host supports it.
- [x] S8.5 Update `core/framework/README.md` and `core/framework/libharness/README.md` with the session API, I/O contract, redaction, observer tee, one-shot/REPL semantics, and C/POSIX usage notes. Verify: `bazel build //core/framework:libharness --jobs=1`, `bazel test //core/framework:c_api_test //core/framework:session_test //core/framework:redaction_test //tools/libharness_archive:archive_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`, and inspect that the static archive exports the new session symbol and retains stripped/debug rules.
- [x] S8.6 Review and log defects: review ABI layout and additive compatibility, null/error paths, callback ownership, string lifetime, panic safety, secret redaction, injected/default I/O parity, thread/signal cleanup, comment-free sources, ownership and modes; log `S8-NN`; commit locally.

### Phase S9: Harness release verification, approval gate, and publication

- [x] S9.1 Run final harness verification for the shared session work: focused framework and harness tests, archive tests, lint tests, and the known non-blocked harness test set. Run `bazel build //core/framework:libharness //tools/libharness_archive/... --jobs=1`; record any environment-blocked libpython static-link evidence.
- [x] S9.2 Review the complete harness diff and defect log; confirm no open Critical or High defects, no comments in changed code, ownership and modes (`999:992`, directories `0770`, files `0660`), no unrelated edits, and the release archive remains stripped. Log `S9-NN` with `No defects found.` or the findings.
- [x] S9.3 Stop at the release approval gate. Before any version bump, release commit, tag, push, publish, or GitHub upload, obtain explicit user approval as required by the repository release rule. If approval is not granted, record a blocked S9 defect and stop; do not modify the downstream pin or run Hue-lights phases.
- [x] S9.4 After approval, run the existing Harness release workflow. Bump the expected patch version to `v0.3.29` using the repository's bump flow, build the release targets with `--config=release --jobs=1`, publish the release archive, push the release commit/tag to the approved remotes, create the GitHub release, upload `libharness-linux-aarch64-musl-v0.3.29.tar.gz`, and verify the archive contains `BUILD-INFO.txt`, README, header, and stripped `lib/libharness.a`.
- [x] S9.5 Record the release version, tag commit, asset URL, archive SHA-256, binary SHA-256, header SHA-256, and timestamp in the harness release notes, harness README, Hue-lights plan notes and defect logs. Verify the published asset matches the local build. Commit local documentation changes; push only as approved in the release workflow.
- [x] S9.6 Confirm the new `libharness` release remains the immutable upstream for Phase U1. Do not rewrite or replace an existing release asset.

## Hue-lights phases

### Phase U1: Pin the approved shared-session `libharness` release

- [x] U1.1 Update `third_party/libharness/pin.json` and any generated module-extension metadata with the version, tag commit, upstream asset URL, archive SHA-256, binary SHA-256, and header SHA-256 recorded in Phase S9. Keep the existing per-crate pin layout and Bazel-native archive download behavior; do not introduce host tools.
- [x] U1.2 Update the `libharness` smoke test expected build version and commit, and add a link/symbol check for the new `libharness_session_run` declaration from `include/libharness.h` without requiring a live bridge or model server. Update `third_party/README.md` and `tools/smoke` notes for the new pin provenance.
- [x] U1.3 Verify: `bazel test //tools/smoke:libharness_smoke_test //third_party/libharness/... --jobs=1 --nocache_test_results --test_output=errors`, `bazel build //core/harness:harness --jobs=1`, and `bazel build --workspace_status_command=/bin/true //third_party/workspace-tools:workspace_status --jobs=1` if needed for a fresh workspace status. Confirm the archive test still reports no debug sections and linkable symbols are retained.
- [x] U1.4 Review and log defects: review pin immutability, hashes, header/API compatibility, no local source replacement, no host tools in Bazel, ownership and modes, comment-free sources; log `U1-NN`; commit locally.

### Phase U2: Hue-harness adopts the C ABI session runner

- [x] U2.1 Update `core/harness/src/host/ffi.rs` to the new C ABI session contract: session options structure, session-run function, optional observer/redaction fields, and string ownership/free calls. Remove unused host-side agent-loop FFI code while keeping startup config loading, build info, and Hue callbacks intact.
- [x] U2.2 Rewrite the host session path so `hue-harness` sends config JSON, Hue tool definitions JSON, the redacting Hue tool executor, null policy, the generated startup snapshot as `initial_context`, the program label `hue-harness`, the optional one-shot prompt, and the redaction secret derived from the same injected credential lookup as `BridgeTrustConfig`. Do not print or store that secret in any host log.
- [x] U2.3 Remove the Hue-specific display layer: delete `core/harness/src/observer.rs` and its exports, `TurnTextSink`, `HostToolLogSink`, `run_input_loop`, `execute_turn`, and the old host tool-log wiring. Keep startup snapshot generation, trust redaction of snapshot/tool outputs, state store, state-update JSONL log, SSE listener, authenticated seed, shutdown, and all Hue API behavior. Move or retain startup resolution tests without relying on the removed observer types.
- [x] U2.4 Preserve deterministic host tests with the optional injected I/O hooks: adapt `HostStreams` so normal binary execution passes null C ABI I/O and gets process stdio, the raw-mode TTY editor, theme, and signals, while tests with injected readers/writers pass line-read/write/is-tty/clear callbacks. Ensure startup output/errors remain on the host streams and session output is captured in the same streams during tests.
- [x] U2.5 Update `host_test`, `host_binary_test`, and `e2e_test` expectations for shared session output: colored or plain renderer according to TTY/TERM, `[tool] {args}` call lines, indented results, reasoning/response sections, per-step stats, REPL summary, one-shot stats without summary, shared error prefixes, REPL commands, and no old bare `hue-harness: tool ...` lines or duplicated streaming output. Keep all Hue-specific startup/snapshot/state-log/SSE/tool mutation assertions.
- [x] U2.6 Verify: `bazel build //core/harness/... --jobs=1` and `bazel test //core/harness:host_test //core/harness:host_binary_test //core/harness:e2e_test //core/harness:store_test //core/harness:backend_test //core/harness:live_test --jobs=1 --nocache_test_results --test_output=errors` (replace startup/observer test target names with the retained startup test target). Run `bazel run //tools:verify` if the test set is complete; record any known environment-blocked Rust link evidence.
- [x] U2.7 Review and log defects: review callback lifetime and borrow rules, C string ownership, redaction of host errors and tool output, startup ordering, preserved state/SSE semantics, injected versus default I/O, terminal behavior, removed observer references, comment-free sources, ownership and modes; log `U2-NN`; commit locally.

### Phase U3: Hue-harness parity regression coverage

- [x] U3.1 Add regression tests for shared session parity in Hue-harness: custom `textColor`, `thinkingTextColor`, `toolCallColor`, and `agentResponseColor` values from config produce the same ANSI role mapping as `harness_cli`; terminal color capability failures fail startup/session with the shared clear error; non-TTY output is plain.
- [x] U3.2 Add tests proving Hue tool calls and responses render identically to harness-cli: tool name and compact arguments, indented result lines, reasoning and response streaming sections, per-step assistant/tool stats, REPL session summary, one-shot stats without summary, and blank-line/section transitions.
- [x] U3.3 Add tests for full interactive behavior where deterministic: raw-mode editor/prompt mode indicators, multiline input, history/search, `/clear`, `/exit`, `/quit`, EOF, line-based non-TTY REPL, Ctrl+C graceful notice, second Ctrl+C forced exit/restoration, and shutdown cleanup. Include a PTY-based smoke test for the default binary I/O path where the host permits PTY creation; if the environment cannot create a PTY, record exact environment-blocked evidence and retain native framework coverage.
- [x] U3.4 Add Hue-specific redaction parity tests: model text/reasoning deltas split across a secret, tool arguments/results, errors, observer tee (if passed), startup errors, and state-update logs contain no application key or API token; tool outputs remain redacted before entering model history.
- [x] U3.5 Verify: `bazel test //core/harness:host_test //core/harness:host_binary_test //core/harness:e2e_test //core/harness:live_test //tools/... --jobs=1 --nocache_test_results --test_output=errors` (use the new focused parity test targets added during implementation) and `bazel run //tools:verify`.
- [x] U3.6 Review and log defects: review test determinism, PTY cleanup, secret absence, terminal restoration, exit codes, no regression to state/SSE/snapshot semantics, comment-free sources, ownership and modes; log `U3-NN`; commit locally.

### Phase U4: Documentation, final audit, and completion

- [ ] U4.1 Update `core/harness/README.md` for the shared libharness session client, startup order, common color config, full REPL/editor/commands/stats behavior, one-shot behavior, redaction, removed custom observer, and verification commands. Update `third_party/README.md` and `AGENTS.md` for the new approved `libharness` pin provenance and the shared session verification notes.
- [ ] U4.2 Audit both repositories for the completed work: no comments in Starlark, Rust, Go, C, or header source; no duplicate session/UI source left in `core/harness_cli` or `core/harness`; no `HostObserver`, `TextStreamSink`, or `ToolLogSink` references; no `WORKSPACE`; ownership `999:992`, directories `0770`, files `0660`; no secret literals; no unrelated edits; all new symbols documented; pinned archive stripped and hue binary stripped.
- [ ] U4.3 Run final verification in both repositories: Harness focused and non-blocked full tests, Hue-lights `bazel build //... --jobs=1`, `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors`, `bazel run //tools:verify`, and strip/ELF checks for the Hue binary and release archive. Record environment-blocked evidence for known libpython static-link targets.
- [ ] U4.4 Review the complete two-repository diffs and defect logs; fix or classify remaining defects; log `U4-NN`; mark this plan complete only when no open Critical or High defects remain; commit locally without pushing, tagging, publishing, or deploying outside the approved release work.
- [ ] U4.5 Record final provenance and completion notes in this plan: approved `libharness` release URL/hashes, shared session API version, behavior parity summary, color config fields, one-shot semantics, redaction guarantees, and known limitations.

## Notes

- Created 2026-12-27 from the completed shared-session design discussion. No implementation has started.
- Phase S9 is the only release phase for the shared-session work. Its approval gate must be satisfied before a shared-session `libharness` release is tagged, pushed, published, or uploaded; until then no shared-session Hue-lights pin update is possible.
- Current measured pin is `v0.3.30` (the approved shared-session release), pinned by Phase U1.
- The shared session work must not introduce new third-party crates; use existing pinned Harness dependencies.
- All session output, observer output, and error text must be secret-free. Keep Hue tool-output redaction at the host tool callback boundary in addition to shared display redaction.
- Full session parity includes `harness_cli`'s existing TTY editor, commands, colors, stats, and shutdown semantics. Legacy Hue bare line-based tool stderr output and custom observer rendering are removed by default.
- When a phase changes source files, move the files rather than copying them; keep only one implementation of each shared UI behavior.
- For Bazel commands that compile or link heavy Rust targets, use `--jobs=1`; record environment-blocked results with command and evidence rather than treating them as code defects.
- 2026-12-27: The H2-04 MiniCPM nested tool-call parameter fix was published as `libharness` `v0.3.28` (commit `83e920457004fb8cab8c2e99d3c8cd8a69bd3dbd`) and pinned in Hue-lights; the shared-session release in Phase S9/U1 will therefore use a later patch; see the v0.3.29 minimal-release note below.
- 2026-12-27: `libharness` `v0.3.29` was released as the minimal H2-05 session-header fix from commit `e39cd42aa9b0337c08e9e1e0615616a68e9347aa`, published at `https://github.com/ChronicCmposer/harness/releases/tag/v0.3.29` (asset SHA-256 `d6fbcc2486235c07d04de7ded9ac83b70577a30a26775c430552ac0e089e0f27`, `lib/libharness.a` SHA-256 `5490985f8cc4b115c6f786f9a02b74ca47fc3325f65c2ac507849832164d9335`), and pinned in Hue-lights. This supersedes `v0.3.28`; Phase S9/U1 will use the next patch after `v0.3.29`.
- 2026-12-27: Phase S1 completed and passed its phase gate (all S1 tasks verified, reviewed, and logged with no open defects).
- 2026-12-27: Phase S2 completed and passed its phase gate (all S2 tasks verified, reviewed, and logged with no open defects).
- 2026-12-27: Phase S3 completed and passed its phase gate (all S3 tasks verified, reviewed, and logged with no open defects).
- 2026-12-27: Phase S4 completed and passed its phase gate (all S4 tasks verified, reviewed, and logged with no open defects).
- 2026-12-27: Phase S5 completed and passed its phase gate (all S5 tasks verified, reviewed, and logged with no open defects).
- 2026-12-27: Phase S6 completed and passed its phase gate (all S6 tasks verified, reviewed, and logged with no open defects).
- 2026-12-27: Phase S7 completed and passed its phase gate (all S7 tasks verified, reviewed, and logged with no open defects).
- 2026-12-27: Phase S8 completed and passed its phase gate (all S8 tasks verified, reviewed, and logged with no open defects).
- 2026-12-27: `libharness` `v0.3.30` was released for the shared session work from Harness commit `785cd28656408f4ba590107bbc2d720e41c25641`, published at `https://github.com/ChronicCmposer/harness/releases/tag/v0.3.30` (asset `libharness-linux-aarch64-musl-v0.3.30.tar.gz`, 16,989,748 bytes, SHA-256 `683982b12f002efb016a117f0108f2879b277f7b610ecdf3ade6a9a3e945756f`; `lib/libharness.a` SHA-256 `4bc4448a449b372d8da497ef4a3b3ba855aaaa4a96cb14abcee7a7832d8fdab0`; `include/libharness.h` SHA-256 `6d2687a914e9a648724635d204de9d2bd5458fff4fa311b5581cef15409ece82`; published 2026-12-27T08:13:34Z). Tag `v0.3.29` was already the H2-05 release, so the shared-session release uses the next patch `v0.3.30`. This release remains the immutable upstream for Phase U1.
- 2026-12-27: Phase S9 completed and passed its phase gate (release verification, review, approval gate, publication, and documentation complete; no open defects).
- 2026-12-27: Phase U1 pinned the approved shared-session `libharness` `v0.3.30` release in `third_party/libharness/pin.json` (archive SHA-256 `683982b12f002efb016a117f0108f2879b277f7b610ecdf3ade6a9a3e945756f`, `lib/libharness.a` SHA-256 `4bc4448a449b372d8da497ef4a3b3ba855aaaa4a96cb14abcee7a7832d8fdab0`, `include/libharness.h` SHA-256 `6d2687a914e9a648724635d204de9d2bd5458fff4fa311b5581cef15409ece82`), updated the smoke test version/commit checks and added a `libharness_session_run` link check, and synchronized `third_party/README.md` and `AGENTS.md`. Verified `bazel build --workspace_status_command=/bin/true //third_party/workspace-tools:workspace_status --jobs=1`, `bazel test //tools/smoke:libharness_smoke_test //third_party/libharness/... --jobs=1 --nocache_test_results --test_output=errors` (3/3 smoke tests pass), `bazel build //core/harness:harness --jobs=1`, `bazel test //third_party:third_party_verification //third_party:verifier_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` (90/90 pass), and archive inspection (1,891 ELF members, 0 `.debug_*` sections, all `libharness_*` symbols retained). Review found no defects; Phase U1 gate passed.
- 2026-12-27: Phase U2 completed and passed its phase gate. `core/harness/src/host/ffi.rs` now binds only the shared session C ABI (`libharness_config_load`, `libharness_session_run`, `libharness_string_free`) and frees all returned strings; the host passes config JSON, Hue tool definitions JSON, the redacting Hue tool executor, null policy and observer tee, startup snapshot `initial_context`, program label `hue-harness`, optional one-shot prompt, and the application-key redaction secret from the same injected lookup as `BridgeTrustConfig` without logging it. The Hue-specific observer/display layer (`src/observer.rs`, `TurnTextSink`, `HostToolLogSink`, host REPL/turn loop and tool-log wiring) was removed while startup resolution tests moved to `//core/harness:startup_test`; `HostStreams` passes null C ABI I/O for normal process stdio/TTY execution and injected line-read/write/is-tty/clear callbacks for tests. Shared-session output updates landed in `host_test`, `host_binary_test`, and `e2e_test`, and `core/harness/README.md` now documents the session runner. Verified `bazel build //core/harness/... --jobs=1` and `bazel test //core/harness:host_test //core/harness:host_binary_test //core/harness:e2e_test //core/harness:store_test //core/harness:backend_test //core/harness:live_test //core/harness:startup_test --jobs=1 --nocache_test_results --test_output=errors` (7/7 pass), `bazel test //tools/lint/starlark:no_comments //tools/lint/c:no_comments` (2/2 pass), and `bazel run //tools:verify` (118/118 pass). Review found no defects.
- 2026-12-27: Phase U3 completed and passed its phase gate. Added Hue-harness parity regression coverage: custom color-role ANSI mapping (`textColor`, `thinkingTextColor`, `toolCallColor`, `agentResponseColor`) and plain non-TTY output, invalid-config color startup failures, PTY terminal-color capability failure with the shared clear error, shared rendering parity for reasoning/tool/response sections, compact tool arguments, indented results, per-step assistant/tool stats, usage totals, REPL summary, one-shot stats without prompt or summary, and `/clear` command side effects. Added PTY default-binary interactive coverage for raw-mode `[I]`/`[N]` prompt indicators, search cursor movement, multiline input, history recall, Ctrl+C cancellation notice, `/clear` screen clear, `/exit`, terminal restoration, shutdown SSE cleanup, single-SIGINT graceful notice, and forced-shutdown exit 130 restoration. Added Hue-specific redaction parity coverage for split streaming secrets, tool arguments, model/tool errors, startup errors, state-update logs, duplicate/normal key and API-token absence, and app-key redaction before tool output enters model history; `HostStreams` now carries injected TTY capability into the `is_tty` callback and `FileStateLogger::open_with_redaction` keeps configured API token and application key out of state-update logs. Verified `bazel test //core/harness:host_test //core/harness:host_binary_test //core/harness:e2e_test //core/harness:live_test //tools/... --jobs=1 --nocache_test_results --test_output=errors` (13/13 pass; the plan's `//tools:...` pattern is not a valid Bazel target pattern), `bazel test //core/harness:host_binary_test --runs_per_test=5 --jobs=1 --nocache_test_results --test_output=errors` (5/5 pass), and `bazel run //tools:verify` (118/118 pass). Review found no defects.
