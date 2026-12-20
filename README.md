![trova](docs/assets/logo/lockup.svg)

# trova

Search your [Prowlarr](https://prowlarr.com/) indexers from the command line
or a fullscreen table. Filter and rank releases locally, compare versions
and review picks before sending them to Prowlarr. **Listing needs only a
running Prowlarr instance and an enabled indexer.** To grab releases, configure
a download client in Prowlarr. `trova` doesn't download files itself.

## Install from source

On Linux or macOS, install stable Rust **1.99+** and **GNU Readline 8.1–8.x**
(headers and shared library). Use `sudo apt-get install libreadline-dev`
on Debian/Ubuntu or `brew install readline` on macOS. Apple's libedit isn't
a substitute. Keep Readline installed after building. For a custom prefix,
see the [build notes](crates/readline-ffi/README.md#building).

From this checkout:

```sh
cargo install --path . --locked
```

## Quick start

1. Run `trova --init-config`. Edit the private file it names and add your
   Prowlarr API key. Skip this step if you supply `PROWLARR_API_KEY` or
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

![Results sorted by quality with row 2 picked and the cursor on row 3](docs/images/results.png)

*Synthetic example releases. Picking row 2 keeps the selection while moving the
cursor to row 3; pressing `d` opens a review dialog before anything is sent.*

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
