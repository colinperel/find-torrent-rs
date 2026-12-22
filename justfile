test:
    cargo test --locked --workspace

check: lint test
    cargo check --locked --no-default-features --lib

verify: check cli-release

parity oracle: build
    python3 -I -B tests/json_parity.py --oracle {{quote(oracle)}} --rust "${CARGO_TARGET_DIR:-target}/release/trova"

bench:
    cargo run --locked --release --example measure_rows

lint:
    cargo fmt --all --check
    cargo clippy --locked --workspace --all-targets -- -D warnings

build:
    cargo build --locked --release

# Real CLI, synthetic loopback services, and isolated configuration.
cli:
    cargo build --locked
    TROVA_BIN="${TROVA_BIN:-${CARGO_TARGET_DIR:-target}/debug/trova}" bash tests/cli_blackbox.sh

cli-release: build
    TROVA_BIN="${CARGO_TARGET_DIR:-target}/release/trova" bash tests/cli_blackbox.sh
