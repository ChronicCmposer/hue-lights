# tools/build_info

`//tools/build_info:build_info_writer` converts Bazel stable workspace status
into build provenance for repository rules and Rust binaries.

## Invocation

```text
build_info_writer <stable-status.txt> <output>
build_info_writer <stable-status.txt> manifest <output>
build_info_writer <stable-status.txt> rust <output>
```

- **manifest mode** (default with two arguments) writes:

  ```text
  GIT_TAG=<tag or unknown>
  GIT_COMMIT=<commit or unknown>
  ```

- **rust mode** writes a comment-free Rust source file:

  ```rust
  pub const VERSION: &str = "0.0.0";
  pub const COMMIT: &str = "0000000000000000000000000000000000000000";
  ```

  `VERSION` comes from a `STABLE_GIT_TAG` matching `vMAJOR.MINOR.PATCH`
  (`v1.2.3` becomes `"1.2.3"`); missing or non-release tags fall back to
  `"0.0.0"`. `COMMIT` comes from `STABLE_GIT_COMMIT`; a missing value falls
  back to 40 zeroes.

`parseStatusFile` reads `KEY VALUE` lines and ignores blank or malformed lines.
Unknown modes and wrong argument counts print a usage error to stderr and exit
`1`. Write failures also exit `1`.

## Bazel rule

`//rules:build_info.bzl` exposes `build_info(name, out, mode = "manifest")`
with `mode` values `"manifest"` (default) and `"rust"`. It runs the writer
against `ctx.info_file` (Bazel's stable status file) and declares the output
file. Consumers pass the generated file through `compile_data` and
`rustc_env` and include it with `include!(env!(...))`.

## Tests

```sh
bazel test //tools/build_info:build_info_writer_test --nocache_test_results
```
