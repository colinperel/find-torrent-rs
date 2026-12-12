test:
    cargo test --locked --workspace

check: lint test
    cargo check --locked --no-default-features --lib

verify: check cli-release

parity oracle: build
    python3 -I -B tests/json_parity.py --oracle {{quote(oracle)}}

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
    bash tests/cli_blackbox.sh

cli-release: build
    FIND_TORRENT_BIN=target/release/find-torrent bash tests/cli_blackbox.sh
