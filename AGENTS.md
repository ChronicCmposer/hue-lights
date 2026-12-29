# Agent notes

## Build policy and verification

The project is Bazel-only (bzlmod). The canonical verification commands are:

```build-policy
[verify]
build = "bazel build //..."
test = "bazel test //third_party/... //core/... //tools/..."
verify = "bazel run //tools:verify"
```

`bazel run //tools:verify` runs `tools/verify.go`, which executes
`bazel build //...` and then
`bazel test //third_party/... //core/... //tools/...` from the workspace root.
The test command includes the third-party verifier, the pin overlay tests, and
the Starlark and C comment lints under `//tools/lint/...` and
`//third_party:...`.

After a fresh checkout, run
`bazel build --workspace_status_command=/bin/true //third_party/workspace-tools:workspace_status`
once so the pinned workspace-status tool exists for later builds. Use
`--jobs=1` for commands that compile or link the heavy Rust targets or the full
test suite so serialized linking does not exhaust host memory.

Do not add a `WORKSPACE` file. Load every rule symbol explicitly from its
module.

## Hermeticity and source rules

Keep all Starlark, Rust, Go, C, and header source files comment-free.

Do not run Cargo, rustup, host `tar`, `unzip`, `patch`, `curl`, host compilers,
or package managers from Bazel actions. Third-party crates are pinned per crate
under `third_party/<crate>/` with `pin.json`, a module extension, `BUILD.bazel`,
and committed overlays and patches; no crate build script runs. Extension
downloads use Bazel-native archive and file downloads, and `ring` builds its
native code through the committed overlay and pregenerated sources.

New and changed files use owner:group `999:992`, directories `0770`, files
`0660`.

Hermetic tests use committed fixtures and loopback mocks. Live-bridge tests are
opt-in through `HUE_LIVE_BRIDGE=1` plus injected trust inputs and are not part
of the default verify gate; mutation live tests also require
`HUE_LIVE_MUTATE=1` and restore original state.

## Shared session host

`hue-harness` is a thin host over the pinned `libharness` shared session C ABI
(`libharness_session_run`). The host supplies config JSON, Hue tool definitions
and the redacting tool executor, the startup snapshot as `initial_context`, the
`hue-harness` program label, the optional one-shot prompt, and the Hue
application key as a shared redaction secret. `libharness` owns the shared
renderer, TTY raw-mode editor, REPL commands, stats, prompt selection, and
graceful/forced shutdown. The shared color fields (`textColor`,
`thinkingTextColor`, `toolCallColor`, `agentResponseColor`,
`notificationColor`) come from the common config schema. Keep the host free
of custom observer, text sink, or tool log sink code.

Verify the shared session work with:

```sh
bazel build //core/harness/... --jobs=1
bazel test //core/harness:host_test //core/harness:host_binary_test //core/harness:e2e_test //core/harness:live_test //core/harness:startup_test --jobs=1 --nocache_test_results --test_output=errors
bazel test //tools/smoke:libharness_smoke_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors
bazel run //tools:verify
```

## Project-local release workflow

The project-local OpenCode release plugin lives at
`tools/dot-opencode/plugins/hue-lights-release/`, and the matching workflow
skill lives at `tools/dot-opencode/skills/hue-lights-release-workflow/`. Stage
the git-ignored `.opencode/` tree with `bazel run //tools/dot-opencode:stage`.
Verify with `bazel test //tools/dot-opencode/...`.

The canonical release commands are:

```sh
bazel build --workspace_status_command=/bin/true //third_party/workspace-tools:workspace_status
bazel run //:bump_version -- patch
bazel build --config=release --jobs=1 //:hue_lights_linux_aarch64_musl
bazel run --config=release --jobs=1 //:publish
```

`//:bump_version` is a thin wrapper around the pinned `workspace-tools`
`bump_version` supplying `--branch main --message-prefix hue-lights`.
`//:publish` publishes the versioned hue-lights Linux aarch64 musl release
archive (`hue-lights-linux-aarch64-musl-vX.Y.Z.tar.gz`) to `~/Downloads`.

Published hue-lights releases:

- `v0.1.2`: annotated tag at commit
  `4da8d138c5fa9b51b33901c2632716d8a15d942b`; archive
  `/root/Downloads/hue-lights-linux-aarch64-musl-v0.1.2.tar.gz` (SHA-256
  `55de4c94b5c970be1064326185462d1cad386fa23e0d754b741e2c78d1876fd3`);
  local publish only, no GitHub release upload.

## Pins, provenance, and releases

Per-crate pins live under `third_party/<crate>/`; `third_party/README.md`
documents the layout and each pin group. The pinned `libharness` source is the
stripped `linux/aarch64` musl release archive
`libharness-linux-aarch64-musl-v0.3.38.tar.gz` from
`ChronicCmposer/harness`:

- Release: `https://github.com/ChronicCmposer/harness/releases/tag/v0.3.38`
- Tag commit: `86bd41684f2527d065a7dcd8245d7c1d41f70f36`
- Asset URL:
  `https://github.com/ChronicCmposer/harness/releases/download/v0.3.38/libharness-linux-aarch64-musl-v0.3.38.tar.gz`
- Archive SHA-256:
  `df979c35f8aa4b1d8e6ea37a2e29f44d48e4d3146a53500787417ad919c1b70b`
- `lib/libharness.a` SHA-256:
  `fe95bd729101160e6e6eac793adc8a4e7ed1351950acb9d590c836071727cf46`
- `include/libharness.h` SHA-256:
  `fac35b233c72734408fcb003c54a709b5445b0817e1de6a149e4a7e3c872c06c`

The published archive is stripped: `lib/libharness.a` has no `.debug_*`
sections and keeps its linkable `libharness_*` symbols. The hue harness binary
is also stripped by default with `-Cstrip=symbols` and has no `.debug_*`,
`.symtab`, or `.strtab` sections. Downstream pin updates require a new
immutable release rather than rewriting an existing tag or asset.

Release tags, pushes, publishes, GitHub uploads, and deploys require explicit
user approval; Phase H5 is the only release phase. A local build is not a
published release pin. Do not push, tag, publish, or deploy without explicit
approval, and never force-push or rewrite history.

## Known limitations

- Live-bridge tests are opt-in and excluded from the default gate.
- The Hue bridge is addressed over local CLIP v2 HTTPS only, with no pairing
  command and no trust-on-first-use.
- Startup snapshots are never truncated; a snapshot that cannot fit the model
  prompt budget fails startup with an initial-context overflow error.
- The pinned `libharness` archive targets `linux/aarch64` musl only.

## Phases, defects, and documentation

Defect logs live in `docs/defects/2026-12-26-hue-lights.md` and the run-local
`.ralph/<run>/defects.md`; append entries and never rewrite historical entries.

Package documentation lives in `core/libhue/README.md`, `core/tools/README.md`,
`core/scheduler/README.md`, and `core/harness/README.md`. Keep the run-local and
repository plan copies synchronized.

Commit locally at phase end after review and defect logging.
