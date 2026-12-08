test:
    cargo test --locked --workspace

lint:
    cargo fmt --all --check
    cargo clippy --locked --workspace --all-targets -- -D warnings

build:
    cargo build --locked --release
