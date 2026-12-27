# third_party

Vendored source code and third-party integration points live here.

Prefer normal Bazel module dependencies in `MODULE.bazel`. When source must be
vendored, add a `BUILD.bazel` beside it and define explicitly loaded targets.

Pinned Rust crates are kept per crate under `third_party/<crate>/` with
`pin.json`, a `<crate>-module-extension.bzl` extension that downloads and
verifies the crate archive, a committed overlay or patch set, and a
`BUILD.bazel` exporting the pin and extension plus a public crate alias.

`third_party/linters` pins the precompiled Starlark and C lint archives, and
`third_party/workspace-tools` pins the build-provenance and publish binaries.
`third_party/starlark-go` source-vendors the `go.starlark.net/syntax` parser
used by the third-party verifier.

## Verification

`//third_party:third_party_verification` runs the verifier against each
third-party subpackage's `pin.json`, `BUILD.bazel`, and
`*-module-extension.bzl` contract.
