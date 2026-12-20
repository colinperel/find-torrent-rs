# Contributing

Start with the [build prerequisites](README.md#install-from-source). Use
a current stable Rust toolchain with rustfmt and Clippy, plus Just, Bash,
curl and Python 3. Run `just verify` from the checkout root. It checks formatting
and lints, tests the workspace, checks the library without default features,
then exercises the release CLI against synthetic services. Also run
`cargo test --locked --no-default-features` when changing library code or
feature gates. See [architecture](docs/architecture.md) and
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
