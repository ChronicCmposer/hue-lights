# Agent notes

## Build policy

The project is Bazel-only (bzlmod). The canonical verification commands are:

```build-policy
[verify]
build = "bazel build //..."
test = "bazel test //third_party/... //core/... //tools/..."
verify = "bazel run //tools:verify"
```

`bazel run //tools:verify` runs the canonical build and test commands from the
workspace root; the test command includes the third-party verifier and copied
Starlark and C lint tests. After a fresh checkout, run
`bazel build --workspace_status_command=/bin/true //third_party/workspace-tools:workspace_status`
once so the pinned workspace-status tool exists for later builds. Do not add a
`WORKSPACE` file. Load every rule symbol explicitly from its module.

Keep all Starlark, Rust, Go, C, and header source files comment-free.

Do not run Cargo, rustup, host `tar`, `unzip`, `patch`, `curl`, host compilers,
or package managers from Bazel actions. Third-party crates are pinned per crate
under `third_party/<crate>/` with `pin.json`, a module extension, `BUILD.bazel`,
and committed overlays; no crate build script runs.

New and changed files use owner:group `999:992`, directories `0770`, files
`0660`.

Hermetic tests use committed fixtures and loopback mocks. Live-bridge tests are
opt-in through environment variables and are not part of the default verify
gate.

## Phases, defects, and releases

Defect logs live in `docs/defects/2026-12-26-hue-lights.md` and the run-local
`.ralph/<run>/defects.md`; append entries and never rewrite historical entries.

Commit locally at phase end after review and defect logging. Do not push, tag,
publish, or deploy without explicit user approval. Never force-push or rewrite
history.
