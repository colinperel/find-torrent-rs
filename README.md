![trova](docs/assets/logo/lockup.svg)

# trova

Search [Prowlarr](https://prowlarr.com/) from your terminal. Compare versions,
hide releases you own, and review your picks before sending them to
Prowlarr. For scripts, pipe the ranked results as JSON.

![Results sorted by quality with row 2 picked and the cursor on row 3](docs/images/results.png)

[Try the local demo](#try-it-without-prowlarr) · [Connect to Prowlarr](#quick-start) · [CLI and JSON](#cli) · [Fullscreen keys](docs/terminal.md#fullscreen-controls)

## Install

### Homebrew (recommended)

On macOS or Linux with [Homebrew](https://brew.sh/):

```sh
brew install colinperel/tap/trova
trova --version
```

Homebrew installs the dependencies and builds trova from source. The first
build can take a few minutes. To upgrade:

```sh
brew update
brew upgrade colinperel/tap/trova
```

### Install from source

If you prefer Cargo, build from a checkout instead.

On Linux or macOS, install stable Rust **1.99+** and **GNU Readline 8.1–8.x**
(headers and shared library). On Debian/Ubuntu use
`sudo apt-get install build-essential libreadline-dev`; on macOS install
the Command Line Tools and run `brew install readline`. Apple's libedit isn't
a substitute. Keep Readline installed after building.

```sh
git clone https://github.com/colinperel/trova.git
cd trova
cargo install --path . --locked
trova --version
```

If the shell can't find `trova`, add Cargo's bin directory (usually
`~/.cargo/bin`) to your `PATH`. For custom Readline prefixes, see the
[build notes](crates/readline-ffi/README.md#building).

## Try it without Prowlarr

From a [source checkout](#install-from-source), use Python 3.9+ to run the
installed program against a fictional catalog:

```sh
python3 -I scripts/demo.py
```

Press `z` to compare versions. Pick a row with Space, then press `d` to
[review it](docs/terminal.md#fullscreen-controls). Cancel with `n` or simulate
a grab with `y`. Press `q` from results to quit.

The demo uses temporary settings and a loopback server. It doesn't use your
configuration, scan your library or start downloads. With redirected input or
output it prints a listing instead. Python is optional; trova itself runs
without it.

## Quick start

For real searches you need a running Prowlarr instance with an enabled
indexer. To grab releases, configure a download client in Prowlarr.
`trova` doesn't download files itself.

1. Run `trova --init-config`. Edit the private file it names and uncomment
   `api_key` near the top. Paste the key from **Settings → General → Security**
   in Prowlarr. Skip this step if you supply `PROWLARR_API_KEY` or
   `PROWLARR_CONFIG_XML`. Don't put credentials on the command line.
2. Run `trova --doctor` to check connectivity and enabled indexers without
   searching or grabbing. See [setup](docs/setup.md) for troubleshooting and
   [configuration](docs/configuration.md#connect) for remote servers.
3. Try a read-only search:

```sh
trova "Big Buck Bunny" --list-only
```

Searches go to Prowlarr. Fullscreen history stays in memory unless you enable
`history`. TVmaze lookups are off by default: enabling `airdates` can send
show names to TVmaze. Without it, Up Next and unaired-episode checks are off,
even for unattended grabs. [Check your settings](docs/configuration.md#library-and-privacy)
if you already have a config.

## CLI

```sh
trova --browse -c movies --show 5 --json
trova "Big Buck Bunny" --grab 1   # review the first row of this search
```

A plain search prompts on a terminal (Enter leaves without grabbing) and
only lists when piped. Use `--json` for scripts and keep warnings on stderr.
Row numbers apply **only to this run**. Unattended grabs need an explicit
selection and `--yes`, and refuse incomplete searches by default. If delivery
is uncertain, check Prowlarr history before retrying.

On terminals without working [bracketed paste](docs/terminal.md#paste-and-disconnects),
pasted newlines can confirm a grab. Run `trova --help` for options or see
[CLI behavior, exit codes and JSON](docs/compatibility.md).

## Fullscreen interface

Run `trova --tui`, type a query and press Enter. Use `/` to search again,
`Ctrl+F` to filter locally, `z` to compare versions and Space to pick a row.
Press `d` to review, then wait for the choices. Cancel is the default.
Use `Ctrl+G` to go back, `?` for help and `q` to quit from results.

![Reviewing the picked release, with Cancel selected](docs/images/review.png)

*In the demo above, picking row 2 moves the cursor to row 3. The review
shows row 2, not the new cursor position.*

See [fullscreen controls](docs/terminal.md#fullscreen-controls) and
[ranking and filters](docs/configuration.md#ranking).

## Development and verification

Run `just verify` for the workspace and release CLI checks.
See [contributing](CONTRIBUTING.md) for prerequisites and focused tests,
and the [contributor map](docs/architecture.md#contributor-map) for where
to make changes.

## License

Original project code across both workspace crates is licensed under
[GPL-3.0-or-later](LICENSE). Adapted third-party code, data tables and notices
are documented in [third_party/README.md](third_party/README.md). GNU Readline
is also licensed under GPL-3.0-or-later; linked binaries carry corresponding
source and notice obligations. See the
[distribution checklist](docs/release-readiness.md) and
[native candidate instructions](docs/binaries.md) before sharing binaries.

## Project resources

- [First-time setup](docs/setup.md) · [Configuration and privacy](docs/configuration.md) · [Terminal behavior](docs/terminal.md)
- [Architecture](docs/architecture.md) · [Compatibility and JSON output](docs/compatibility.md)
- [Contributing](CONTRIBUTING.md) · [Changelog](CHANGELOG.md) · [Distribution checklist](docs/release-readiness.md)
- [Report a vulnerability privately](SECURITY.md)
