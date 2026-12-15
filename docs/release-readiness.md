# Distribution checklist

Both workspace crates use [GPL-3.0-or-later](../LICENSE) for original code.
Source publication and distributing a linked binary are separate decisions.
This checklist does not authorize publishing either.

## Before publishing source

- Enable GitHub private vulnerability reporting and verify the **Report
  a vulnerability** button is available as described in [SECURITY.md](../SECURITY.md).
  This requires repository administrator access and is not a CI step.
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
  Run `cargo audit` with a current advisory database. Treat yanked packages
  separately from vulnerabilities. [RUSTSEC-2026-0543](https://rustsec.org/advisories/RUSTSEC-2026-0543.html)
  reports that Chrono is unmaintained, not a known vulnerability. Track a
  replacement separately: it affects parsing, time zones and TV schedules;
  updating the patch version alone does not address the warning.
- Inspect the exact refs intended for publication, including authors,
  commit messages, old blobs, paths, fixtures and screenshots. Run
  `gitleaks git --redact --log-opts=HEAD .` on the candidate branch. Review
  findings privately; never attach raw scan reports to an issue.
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
  CI tests the checkout; it does not upload artifacts or create releases.

## Additional requirements for binaries

A source review does **not** clear a binary for distribution. For each
build, identify the exact crate and system library versions, record the
selected licenses and include required notices. Prepare complete
corresponding source and build instructions, including applicable GNU
Readline source obligations. Verify the resulting artifact on the intended
system. Check provenance and checksums before requesting separate approval
to distribute it.
