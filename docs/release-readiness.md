# Distribution checklist

Both workspace crates use [GPL-3.0-or-later](../LICENSE) for original code.
Source publication and distributing a linked binary are separate decisions.
This checklist does not authorize publishing either.

## Before publishing source

- Confirm GitHub private vulnerability reporting is enabled and keep Issues
  open for the **contact request only** fallback in [SECURITY.md](../SECURITY.md).
  Confirm a maintainer can receive it. On a private fork, GitHub doesn't
  offer private reporting. If making a repository public, an administrator
  must enable reporting at the visibility change and verify **Security →
  Report a vulnerability** from a non-maintainer account. Do not send a
  test report containing private data.
- Choose exactly which refs to publish. A clean source archive does not
  clear the history of a branch, and clearing one branch does not clear
  all refs. Do not publish build directories or local state.
- Verify the license and provenance of any new contributions. Review
  [adapted code and notices](../third_party/README.md) and
  the [Readline binding](../crates/readline-ffi/README.md).
- For each target, inventory the actual release graph with
  `cargo tree --locked --target <triple> -e normal,build` and the linked
  libraries with `otool -L` or `ldd`. Review dependency license choices,
  retain required notices, and check the lockfile against RustSec. Cargo
  metadata alone does not cover linked libraries, adapted source or data.
  Run `cargo audit -D yanked -D unsound` with a current advisory database.
  Treat yanked packages and maintenance warnings separately from
  vulnerabilities. Recheck calendar parsing, local air dates, cached
  schedules and JSON timestamps when upgrading `time`.
  The exact `expat` beta pin
  protects the XML parser's DTD and encoding policy; run the XML rejection
  fixtures on any upgrade. The `termina` pin protects key, mouse and paste
  decoding; rerun PTY and terminal restoration tests before moving it.
  Recheck candidate notice mappings whenever the lockfile changes.
- Inspect the exact refs intended for publication, including authors,
  commit messages, old blobs, paths, fixtures and screenshots. Run
  `gitleaks git --redact --log-opts=HEAD .` on the candidate branch. Review
  findings privately; never attach raw scan reports to an issue.
  The historical hit in `84e06a9:src/tui/links.rs` is an invented link
  validation fixture replaced in `3290e08`, not a production credential.
  Do not blanket-ignore the rule or file.
- Verify a clean installation on Linux and macOS, including dynamic library
  resolution, terminal restoration, synthetic search and grab, and operation
  without a configured media library. Run `just verify`. Cross-compilation
  alone is not a platform test.
- Review the CLI flags, configuration precedence, JSON schema and exit codes
  against existing automation. Preserve them by default. Treat Rust ranking
  and TUI interactions as product decisions, not byte-for-byte Python
  compatibility requirements. Use `just parity /path/to/find-torrent` for
  the selected oracle fixtures.
- Review the [changelog](../CHANGELOG.md), synthetic screenshots and
  [compatibility notes](compatibility.md) against the candidate.
  Ordinary CI tests the checkout and an isolated source install. The
  separate manual candidate workflow retains builds for three days only
  on private repositories. Neither workflow creates releases.
- Before switching a private repository to public, check GitHub Actions
  for any unexpired binary candidate artifacts and delete them (or wait
  until they expire) so changing visibility does not expose linked
  binaries without separate authorization.

## After publishing a source release

- Confirm the published tag points to the reviewed commit. Verify the tag
  archive against that commit and compute `shasum -a 256 <archive>`.
- Manually update `url` and `sha256` together in the
  [tap's `Formula/trova.rb`](https://github.com/colinperel/homebrew-tap/blob/main/Formula/trova.rb).
  Before merging, follow the [tap checks](https://github.com/colinperel/homebrew-tap#maintaining-the-tap)
  on macOS and Linux: check style and audit, install from source, run
  `brew test colinperel/tap/trova` and verify linkage to Homebrew Readline.

## Additional requirements for binaries

Follow the [native candidate instructions](binaries.md) on the exact
reviewed commit. A source review does **not** clear a binary for distribution. For each
build, identify the exact crate and system library versions, record the
selected licenses and include required notices. Prepare complete
corresponding source and build instructions, including applicable GNU
Readline source obligations. Verify the resulting artifact on the intended
system. Check provenance and checksums before requesting separate approval
to distribute it.
