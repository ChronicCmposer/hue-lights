# Defect Log — hue-lights: Hue CLIP v2 library, Harness tools, and host

Format: `L<phase>-NN` entries for hue-lights phases, with severity (`Critical`/`High`/`Medium`/`Low`/`Info`), category, status (`open`/`fixed`/`deferred`/`blocked`), evidence, description, and resolution or next step. Open `Critical` or `High` defects block the next phase. Append entries; never rewrite historical entries. Write `No defects found.` plus what was checked when a phase finds none.

Mirror entries to `/root/dev/hue-lights/.ralph/20261226T235322Z-hue-lights/defects.md`.

## Phase L1 — Hue-lights Bazel workspace scaffold and Rust smoke target — 2026-12-27

### L1-01
- Severity: Low
- Category: Error diagnostics / trust input validation
- Status: fixed
- Evidence: `BridgeFingerprint::parse` originally mapped invalid bytes with `byte as char`, so a non-ASCII fingerprint character was reported as its Latin-1 byte value (for example `'Ã'` instead of `'é'`). Added `parse_reports_non_ascii_characters_at_their_character_index` in `core/libhue/tests/trust_test.rs`; `//core/libhue:trust_test` passes with character-indexed reporting (`InvalidCharacter { index: 1, found: 'é' }`).
- Description: The fingerprint parse error is part of the fail-closed trust boundary introduced in Phase L1; misleading characters reduce the clarity of configuration errors even though rejection itself was correct.
- Resolution or next step: Fixed in `core/libhue/src/trust.rs` by iterating `chars()` for both length and validation; regression coverage added in `core/libhue/tests/trust_test.rs`.
