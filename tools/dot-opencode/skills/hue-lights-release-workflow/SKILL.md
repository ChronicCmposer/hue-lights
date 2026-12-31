---
name: hue-lights-release-workflow
description: Use when running the hue-lights release workflow or its hue_lights_* release tools.
---

# hue-lights release workflow

Run in order; end with publish unless told otherwise.

1. `hue_lights_commit({ message })`
2. `hue_lights_bump_patch()`
3. `hue_lights_release_build()`
4. `hue_lights_release_publish()`

- On failure, stop and report the error/log tail.
- Done: commit + `vX.Y.Z` tag pushed to all remotes, build OK, publish reports the hue-lights and hue-lights-mcp deployment archives (`/root/Downloads/hue-lights-linux-aarch64-musl-vX.Y.Z.tar.gz` and `/root/Downloads/hue-lights-mcp-linux-aarch64-musl-deployment-vX.Y.Z.tar.gz`).
- Uploading the release archive to the matching GitHub release is a separate step that requires explicit user approval.
- Missing tools: `bazel run //tools/dot-opencode:stage`, reload OpenCode.

## Release requirements

- Default builds are unstamped (`GIT_TAG=v0.0.0`, 40-zero commit). Stamped
  builds use `--config=release`, whose strict preflight requires a clean tree,
  branch `main`, an annotated `vX.Y.Z` tag at HEAD, and all remotes synced at
  the tag and `main`.
- The canonical publish invocation is `bazel run --config=release //:publish`
  (run by `hue_lights_release_publish`, which builds first). Plain
  `bazel run //:publish` publishes an unstamped artifact and must not be used.
- Never fake a tag or bypass the preflight checks.
- `workspace_status`, `publish`, and `bump_version` come from the pinned
  `workspace-tools` v0.1.3 archives under `third_party/workspace-tools/`;
  `hue_lights_release_build` bootstraps `workspace_status` when missing.
