# third_party

Vendored source code and third-party integration points live here.

Prefer normal Bazel module dependencies in `MODULE.bazel`. When source must be
vendored, add a `BUILD.bazel` beside it and define explicitly loaded targets.

## Per-crate Rust pins

Pinned Rust crates are kept per crate under `third_party/<crate>/` with this
layout:

- `pin.json`: the single source of truth for `name`, `version`, `upstream`
  (https crate archive URL), `sha256`, `owner_repo`, `asset`, `source_only`,
  `strip_prefix`, and `license`.
- `<crate>-module-extension.bzl`: a module extension and repository rule that
  reads `pin.json`, fetches with Bazel's native `ctx.download_and_extract` only,
  verifies the pinned `sha256`, applies any committed patches with `ctx.patch`,
  renders any committed overlays, and generates the external repository's
  `BUILD.bazel` from a statically reviewable `_render_build_file` function.
  Extensions never run Cargo or crate build scripts.
- `BUILD.bazel`: exports `pin.json` and the extension, and exposes a public
  crate alias named after the crate.
- `overlays/` and `patches/` (when needed): committed source overlay templates
  and source patches. Overlay files use only the `{{version_patch}}`
  placeholder and are rendered through `//third_party:pin_overlay.bzl`, which
  rejects missing required placeholders, malformed `{{...}}` tokens, and
  unexpected overlay tokens.
- Proc-macro crates generate a `rust_proc_macro` target; ordinary crates
  generate a `rust_library` target. Features and `--check-cfg` flags mirror the
  crate's Cargo metadata so no build script runs.

The shared `serde` feature set enables `derive` and `serde_derive`; the pinned
proc-macro stack is `serde_derive`, `proc_macro2`, `quote`, `syn`, and
`unicode_ident`. `serde_derive` uses the crate `version` attribute so
`CARGO_PKG_VERSION_PATCH` matches the `__private<patch>` module names produced
by the `serde`, `serde_core`, and `serde_json` overlays.

`third_party/linters` pins the precompiled Starlark and C lint archives, and
`third_party/workspace-tools` pins the build-provenance and publish binaries.
`third_party/starlark-go` source-vendors the `go.starlark.net/syntax` parser
used by the third-party verifier.

## Verification

`//third_party:third_party_verification` runs the verifier against each
third-party subpackage's `pin.json`, `BUILD.bazel`, and
`*-module-extension.bzl` contract. Pins that commit patch or overlay files
declare them in the `overrides` map in `third_party/BUILD.bazel` so the
verifier test receives those inputs. `//third_party:pin_overlay_test` covers the
overlay token rules; `bazel run //tools:verify` runs the verifier suite and the
Rust derive smoke test alongside the canonical build and test commands.
