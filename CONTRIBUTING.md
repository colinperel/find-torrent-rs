# Contributing

Start with the [build prerequisites](README.md#install-from-source). Use
a current stable Rust toolchain with rustfmt and Clippy, plus Just, Bash,
curl and Python 3. Run `just verify` from the checkout root. It checks formatting
and lints, tests the workspace, checks the library without default features,
then exercises the release CLI against synthetic services. Also run
`cargo test --locked --no-default-features` when changing library code or
feature gates. See the [contributor map](docs/architecture.md#contributor-map) and
[compatibility](docs/compatibility.md) for module boundaries and CLI contracts.

For a shorter loop use `cargo test --locked <test-name>`. For changes to
result processing compare `just bench` on the same machine before and
after. Verify terminal changes on a narrow screen and with color disabled;
include a PTY regression for input decoding or terminal restoration.

- Test through observable behavior. Use temporary config and library roots,
  loopback services and invented releases. Never point tests at a live
  Prowlarr instance. A grab can trigger a real download.
- Keep filtering, ranking and identity rules independent of terminal code.
  Note any changes to CLI flags, exit status, JSON or config in the
  [changelog](CHANGELOG.md) and update examples and tests.
- Describe the problem, the change and how you verified it. Share only
  synthetic examples or screenshots. Use [private reporting](SECURITY.md)
  for vulnerabilities.

## Local checks

- `just build` produces `target/release/trova`. To explore without a Prowlarr
  account, run `python3 -I scripts/demo.py --bin target/release/trova`.
- `just check` runs formatting, Clippy, workspace tests (including terminal and
  PTY tests) and the library-only check (`--no-default-features --lib`).
- `just verify` adds the release CLI black-box suite (`tests/cli_blackbox.sh`).
- `just bench` times synthetic batches separately (title analysis, merge and
  snapshot, row derivation, refinement, sorting, restoration and settled table
  preparation at 80, 100 and 160 columns). Compare repeated runs on the same
  idle machine; these CPU timings exclude scheduling, library and network I/O,
  and terminal paint.

CI additionally checks the minimum supported Rust version (1.99), runs library
tests without default features (`cargo test --locked --no-default-features`),
exercises a clean source install on Linux and macOS (including PTY tests), and
audits `Cargo.lock` with `cargo audit -D yanked -D unsound`.

`just cli` builds the debug binary and runs the black-box suite; `just
cli-release` runs the same suite on the release binary. Both use loopback
fixtures and temporary configuration, never your Prowlarr settings. They need
Bash, Python 3, curl, and a populated Cargo cache (Cargo runs offline inside
the harness). Use `CARGO_TARGET_DIR` to change the build directory for these
recipes and `just parity`. To test a specific build with `just cli`, set
`TROVA_BIN` to its path with the same directory spelling passed to Cargo
(for example, `/tmp` rather than `/private/tmp` on macOS).

Python is only needed for development tools and the demo, not to run trova. For
an optional historical comparison of release JSON and requests against a
read-only checkout of the earlier Python client at `45a2ec8` with its synced `.venv`:

```sh
just parity /path/to/find-torrent
```

Keep option and domain cases in Rust. Use the release shell suite for
end-to-end checks such as actual request bodies, closed pipes and terminal
prompts, not to invoke individual workspace tests. The Python comparison
is optional; see [what it can establish](docs/compatibility.md#maintenance-decisions).

For feature and documentation changes, also run:

```sh
cargo check --locked --no-default-features --features terminal --all-targets
RUSTDOCFLAGS='-D warnings' cargo doc --locked --workspace --no-deps
RUSTDOCFLAGS='-D warnings' cargo doc --locked --workspace --no-deps --document-private-items
```
