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

## Pins, provenance, and releases

Per-crate pins live under `third_party/<crate>/`; `third_party/README.md`
documents the layout and each pin group. The pinned `libharness` source is the
stripped `linux/aarch64` musl release archive
`libharness-linux-aarch64-musl-v0.3.29.tar.gz` from
`ChronicCmposer/harness`:

- Release: `https://github.com/ChronicCmposer/harness/releases/tag/v0.3.29`
- Tag commit: `e39cd42aa9b0337c08e9e1e0615616a68e9347aa`
- Asset URL:
  `https://github.com/ChronicCmposer/harness/releases/download/v0.3.29/libharness-linux-aarch64-musl-v0.3.29.tar.gz`
- Archive SHA-256:
  `d6fbcc2486235c07d04de7ded9ac83b70577a30a26775c430552ac0e089e0f27`
- `lib/libharness.a` SHA-256:
  `5490985f8cc4b115c6f786f9a02b74ca47fc3325f65c2ac507849832164d9335`
- `include/libharness.h` SHA-256:
  `cd487163c967cda519b5f4db7dbad9dc9677e0aa17308e28cf168fb6c176cf54`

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
and `core/harness/README.md`. Keep the run-local and repository plan copies
synchronized.

Commit locally at phase end after review and defect logging.
