# dot-opencode

Project-local OpenCode configuration and staging tooling.

Committed OpenCode sources for this repository live here. Running

```sh
bazel run //tools/dot-opencode:stage
```

replaces the git-ignored `.opencode/` directory with relative symlinks to the
configured sources, recreates the `agents`, `commands`, `plugins`, and `skills`
category directories, and links `opencode.jsonc` to
`tools/dot-opencode/opencode.jsonc`. Add project-local plugins, commands,
skills, and agents under this directory and wire them into the `entries` map in
`BUILD.bazel`. Reload OpenCode after staging.

Committed project-local additions:

- `plugins/hue-lights-mcp/` discovers the local Hue Lights MCP server over
  mDNS and registers it as the remote `hue-lights` MCP server.
- `plugins/hue-lights-release/` defines the `hue_lights_commit`,
  `hue_lights_bump_patch`, `hue_lights_release_build`, and
  `hue_lights_release_publish` release tools.
- `skills/hue-lights-release-workflow/` documents the ordered hue-lights
  release workflow.

`bundle.bzl` provides `opencode_bundle` for bundling TypeScript plugin entries
with the caller-provided Bun executable. Verify the staging tool and committed project-local assets with:

```sh
bazel test //tools/dot-opencode/...
```
