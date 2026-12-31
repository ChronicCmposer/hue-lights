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

The shared `serde` feature set enables `derive`, `rc`, and `serde_derive`; the pinned
proc-macro stack is `serde_derive`, `proc_macro2`, `quote`, `syn`, and
`unicode_ident`. `serde_derive` uses the crate `version` attribute so
`CARGO_PKG_VERSION_PATCH` matches the `__private<patch>` module names produced
by the `serde`, `serde_core`, and `serde_json` overlays.

The HTTP, async, and compression closure pins `tokio` with `rt`, `rt-multi-thread`, `net`, `time`,
`sync`, `io-util`, and `macros`; the shared `hyper` pin enables its `server` feature with a
source-only `httpdate` pin, and `reqwest` with `default-features = false`
plus `http2`, `gzip`, `brotli`, and `deflate`. Its transitive crates include
`bytes`, `pin-project-lite`, `futures-*`, `mio`, `socket2`, `http`, `httpdate`, `hyper`,
`hyper-util`, `http-body`, `http-body-util`, `httparse`, `h2`, `tower`,
`tower-http`, `tower-service`, `tower-layer`, `flate2`, `miniz_oxide`,
`simd-adler32`, `adler2`, `crc32fast`, `brotli`, `brotli-decompressor`,
`alloc-no-stdlib`, `alloc-stdlib`, `async-compression`, `compression-codecs`,
`compression-core`, `base64`, `url` and its IDNA stack, `tracing`, `log`,
`bitflags`, `indexmap`, `hashbrown`, `smallvec`, `slab`, `ipnet`, `fnv`,
`percent-encoding`, `form_urlencoded`, `serde_urlencoded`, `ryu`, `want`,
`try-lock`, `atomic-waker`, and `sync-wrapper`. The `libc` pin is updated to
`0.2.192` for this closure.

The mDNS closure pins `mdns-sd` with the `async` feature and its direct/transitive
`fastrand`, `flume` (with `spin`), `if_addrs`, `socket_pktinfo`, `mio`, and `socket2`
dependencies through the same source-only per-crate pin contract. `mdns_sd` is used by
`core/libhue` bridge discovery and the standalone `core/mcp` server; no build script runs
for this closure.

The MCP protocol and schema support closure pins `rmcp` and `rmcp_macros` with only the
minimal server feature set (`base64`, `macros`, `schemars`, `server`, `server-side-http`,
`tower`, `transport-async-rw`, `transport-streamable-http-server`,
`transport-streamable-http-server-session`, `transport-worker`, and `uuid`); no client,
auth, reqwest, chrono, or skill-digest optional crates are activated. Its schema and
proc-macro support closure pins `pastey`, `schemars`, `schemars_derive`, `dyn_clone`,
`ref_cast`, `ref_cast_impl`, `serde_derive_internals`, `thiserror`, `thiserror_impl`,
`unicode_general_category`, and the `rmcp_macros` parsing stack (`darling`, `darling_core`,
`darling_macro`, `ident_case`, `strsim`). Its runtime closure adds `async-trait`, the
`futures` stack (`futures`, `futures_channel`, `futures_core`, `futures_executor`,
`futures_io`, `futures_macro`, `futures_sink`, `futures_task`, `futures_util`),
`sse-stream`, `tokio-stream`, `jiff`, `rand`, `chacha20`, `rand_core`, and `uuid` with its
`v4` random feature. A second `getrandom` pin supplies the `sys_rng` backend used by `rand`
and `uuid`; its build script only sets an optional memory-sanitizer cfg and is not run, and
`chacha20`'s x86-only CPU feature dependency is not pinned for this aarch64-only repository.
`serde_path_to_error` is not pinned because the `client` feature is not enabled. The shared
`base64` pin is updated for the `server-side-http` feature, the shared `syn` pin enables
`full`, `extra-traits`, and `visit-mut` for the macro crates, the shared `indexmap` pin
enables `serde` with `serde_core`, the shared `serde` and `serde_core` pins enable `rc`,
the shared `tokio` pin enables `macros` with `tokio_macros`, the shared `tracing` pin
enables `attributes` with `tracing_attributes`, the shared `futures_util` pin enables its
async, channel, I/O, sink, and memory-search features, and the shared `futures_channel` and
`futures_task` pins enable their sink support. `ref_cast`,
`thiserror`, and `unicode_general_category` replace their build-script source generation
with committed patches or overlays; no build script runs for this closure.

The TLS closure pins `rustls`, `hyper-rustls`, `tokio-rustls`, `rustls-pki-types`,
`rustls-webpki`, `ring`, `untrusted`, `zeroize`, `subtle`, `getrandom`,
`cfg-if`, and `once_cell`, and adds the rustls provider feature to `reqwest`.
`ring` replaces its Cargo build script with the committed
`third_party/ring/overlays/ring_native.bzl` macro, which builds its `cc_library`
from the crate's `crypto/`, `include/`, and `pregenerated/ring_core_generated/`
sources with `native.glob`; no perlasm or build-script generation runs.

No crate in these closures runs a build script. `crc32fast` and `httparse`
replace their build-script cfg probes with static `--cfg` flags in the generated
BUILD (`stable_arm_crc32_intrinsics`; `httparse_simd` and
`httparse_simd_neon_intrinsics`), `libc` sets the 64-bit Linux
`linux_time_bits64` cfg its build script would set, and `try_lock` adds the
`-A mismatched-lifetime-syntaxes` rustc flag because its `#![deny(warnings)]`
crate predates that rustc 1.92 lint. `fnv` compiles its root `lib.rs` directly.
No overlay or patch files are needed for these crates.

The `core/mcp` container image and deployment archive use Bazel module rules
and the pinned closures above; no host archive, image, patch, or build tool runs
from Bazel actions.

`third_party/linters` pins the precompiled Starlark and C lint archives, and
`third_party/workspace-tools` pins the build-provenance and publish binaries.
`third_party/libharness` pins the stripped `libharness` `linux/aarch64` musl
release archive `libharness-linux-aarch64-musl-v0.3.38.tar.gz`
(`df979c35f8aa4b1d8e6ea37a2e29f44d48e4d3146a53500787417ad919c1b70b`) from
`ChronicCmposer/harness` release `v0.3.38`
(`https://github.com/ChronicCmposer/harness/releases/tag/v0.3.38`, tag commit
`86bd41684f2527d065a7dcd8245d7c1d41f70f36`, asset
`https://github.com/ChronicCmposer/harness/releases/download/v0.3.38/libharness-linux-aarch64-musl-v0.3.38.tar.gz`),
verifies the extracted `lib/libharness.a`
(`fe95bd729101160e6e6eac793adc8a4e7ed1351950acb9d590c836071727cf46`) and
`include/libharness.h`
(`fac35b233c72734408fcb003c54a709b5445b0817e1de6a149e4a7e3c872c06c`), and
exposes a `cc_import`/`cc_library` `libharness` target. Its extension uses
Bazel-native archive extraction and file-URL downloads only, so no host archive
or hashing tool runs. The pinned archive is stripped (no `.debug_*` sections)
and retains the linkable `libharness_*` symbols, including
`libharness_session_run` from the shared-session C ABI and
`libharness_config_resolve_path`; `include/libharness.h` declares the trailing
`external_message_next`, `external_message_ack`, and the optional
`external_message_wake` idle external-message hook callbacks on
`libharness_session_options`.
`//tools/smoke:libharness_smoke_test` links the archive, checks the pinned
build version and commit, verifies `libharness_session_run` and
`libharness_config_resolve_path`, and checks that shared config loading
accepts `notificationColor` and rejects an invalid value.

`third_party/libmcp` pins the published `libmcp` C library and
`libmcp-opencode` plugin bundle release archives from `ChronicCmposer/harness`
under one combined `pin.json` with `library` and `opencode` entries. Its
extension validates required fields, lowercase-hex checksums, https URLs,
asset/basename matching, and relative member paths, downloads and extracts both
archives with Bazel-native rules, checks each member checksum, and renders the
`cc_import`/`cc_library` `libmcp` target and the `libmcp_opencode` file target;
no host archive or hashing tool runs. `core/mcp` links `//third_party/libmcp:libmcp`
through small Rust FFI declarations and `core/opencode-plugin/hue-lights-mcp`
consumes `//third_party/libmcp:libmcp_opencode` as its shared discovery bundle.
The combined `pin.json` remains the single source of artifact versions and
checksums.

`third_party/bun` pins the Bun `1.4.4` `linux/aarch64` redistributable used
to bundle the project-local OpenCode release plugin and run its TypeScript
tests; it is a binary pin and registers the `//third_party/bun:bun_linux_aarch64`
toolchain.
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

Verify the combined `libmcp` pin with:

```sh
bazel test //third_party:third_party_verification //third_party:verifier_test --jobs=1 --nocache_test_results --test_output=errors
```

Verify the pinned shared-session `libharness` release and archive provenance
with:

```sh
bazel test //third_party:third_party_verification //third_party:verifier_test //third_party:pin_overlay_test --jobs=1 --nocache_test_results --test_output=errors
bazel test //tools/smoke:libharness_smoke_test --jobs=1 --nocache_test_results --test_output=errors
bazel build //core/harness:hue_harness --jobs=1
```

The smoke test confirms the pinned version/commit and the
`libharness_session_run` symbol; `//tools/verify` covers the full canonical
build and test gate.
