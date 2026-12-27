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

`bundle.bzl` provides `opencode_bundle` for bundling TypeScript plugin entries
with the caller-provided Bun executable. Verify the staging tool with:

```sh
bazel test //tools/dot-opencode:stage_test
```
