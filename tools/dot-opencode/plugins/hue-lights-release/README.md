# hue-lights-release OpenCode plugin

Project-local OpenCode plugin (Effect API, durable tools) for the routine
hue-lights release operations:

- `hue_lights_commit` — commit all working-tree modifications and push the
  current branch to every configured remote without force.
- `hue_lights_bump_patch` — create and push the next annotated patch tag via
  `bazel run //:bump_version -- patch`; the thin wrapper resolves the pinned
  workspace-tools binary and supplies `--branch main --message-prefix hue-lights`.
- `hue_lights_release_build` — bootstrap `workspace_status` when missing, then
  build the hue-lights and hue-lights-mcp release archives with
  `bazel build --config=release --jobs=1 //:hue_lights_linux_aarch64_musl //:hue_lights_mcp_linux_aarch64_musl_deployment`.
- `hue_lights_release_publish` — run the release build first, then
  `bazel run --config=release --jobs=1 //:publish`, producing the versioned
  `hue-lights-linux-aarch64-musl-vX.Y.Z.tar.gz` and
  `hue-lights-mcp-linux-aarch64-musl-deployment-vX.Y.Z.tar.gz`.

This plugin is project-local only. It is not part of the OpenCode image plugin
archives, deployment plugin index, or `/config/opencode/plugins`.

The plugin modules stay free of host imports except `index.ts`. Durable call
state and full logs live under
`$XDG_STATE_HOME/opencode/hue-lights-release/<project-hash>/<call-key>/`
(falling back to `$HOME/.local/state`), with 7-day opportunistic pruning.

The committed plugin source lives in this directory. The runtime plugin tree
under `.opencode/plugins/hue-lights-release/` is generated and git-ignored;
stage it with `bazel run //tools/dot-opencode:stage`.

Verification tooling lives in this directory as well:

```sh
bazel test //tools/dot-opencode/plugins/hue-lights-release:bun_test \
           //tools/dot-opencode/plugins/hue-lights-release:bundle_test
```

`bun_test` runs the TypeScript tests under the pinned Bun runtime; `bundle_test`
checks the Bazel-produced `:index` bundle with OpenCode host packages kept
external. Test files are not loaded as plugins: OpenCode discovers the directory
as one plugin whose entry is `index.js`.
