# Alacritty Terminal 0.26.0 — local MS Studio patch

The library source in this directory comes from the crates.io package
`alacritty_terminal 0.26.0`, upstream git revision
`94e7c8874e526b1e67b349d9ba30ddf81669119e` (`alacritty_terminal/`),
original Cargo package checksum
`bda177466b9524d59f1b12f0dd30b68696788e9992a7e959021c4a0ed96fcf59`.
Original authors, manifest, README, change log, provenance and Apache-2.0
license are retained. The dependency is a local path to avoid changing
the installed Cargo registry or introducing a network build step.

MS Studio modified these files:
- `src/grid/row.rs`: dense, uniform and exact dictionary-backed rows; bounded
  dictionary construction, explicit mutable slices, logical iteration and the
  original dense serde format. Tests for exact attributes, changes at one
  previously shared cell, high entropy/extended attribute fallback and reset.
- `src/grid/mod.rs` and `src/grid/resize.rs`: opt-in compact scrollback;
  primary grid only, keep the latest 32 history rows dense, compact rows as
  they cross the boundary, re-establish representations after reflow.
- `src/grid/storage.rs`: safe row swap independent of layout (replaces the
  original fixed four-word unsafe swap), uniform blank spare rows.
- `src/term/cell.rs`: bounded cheap dictionary candidate key; exact equality
  remains authoritative. Extended cell attributes remain in dense rows.
- `src/term/mod.rs`: opt-in configuration; precise mutable range API. The common VT
  selection writer now lives in `src/term/selection_text.rs`. Its budgeted
  entry point counts the final UTF-8 bytes (including tabs, wide glyphs,
  combining marks and VT wrapping), stops before allocating the rest of an
  oversized selection, and leaves the original unbounded methods available.
  The public upstream serializer returned only an already-built String.
  A selected placeholder before a soft-wrapped wide glyph resolves to the
  next row, not the previous row.
- `tests/ref.rs`: optional compact mode for upstream recorded terminal
  reference tests. `src/selection.rs` has rustfmt-only changes.

There is no new VT parser, compression dependency, disk persistence or
decompression cache. A cold read obtains a borrowed exact cell in constant
time and does not allocate or materialize a row. Write/reflow operations may
materialize the affected row on the PTY worker. MS Studio does not use this
crate's upstream EventLoop or standalone tty APIs. Compact mode is enabled
explicitly by MS Studio, disabled by default; generic clients should use the
logical column/iterator API for reading and explicit mutable slices for writing.

## Local upstream tests

The published crate contains a ~46 MiB reference recording corpus under
`tests/ref/`, intentionally not duplicated in this repository. For unit and
recorded reference tests use the original cached **0.26.0** package on the
local test machine, attach its `tests/ref` directory temporarily (ignored),
then remove the attachment. Use the isolated Cargo target and an offline
lockfile derived from MS Studio. Run:

```sh
cargo test --manifest-path vendor/alacritty_terminal/Cargo.toml --release --offline --lib
# After temporarily attaching the original tests/ref directory:
cargo test --manifest-path vendor/alacritty_terminal/Cargo.toml --release --offline --test ref
MSSTUDIO_TEST_COMPACT_HISTORY=1 cargo test --manifest-path vendor/alacritty_terminal/Cargo.toml --release --offline --test ref
```

The two reference modes run in separate processes because the upstream
automatically generated hyperlink IDs use a process-global counter. The
original fixtures are not modified; automatic IDs are not normalized away.
