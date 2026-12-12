# Distribution checklist

This is a private application. The intended distribution route keeps GNU
Readline and targets GPL-3.0-or-later. This plan does not grant a license
or authorize distribution.

Before making source or binaries public:

- Confirm rights to the original code and port, approve license text and
  package metadata for both workspace crates, and reconcile the private-use
  notes. Review [adapted code and notices](../third_party/README.md) and
  the [Readline binding](../crates/readline-ffi/README.md).
- For each target, inventory the actual release graph with
  `cargo tree --locked --target <triple> -e normal,build` and the linked
  libraries with `otool -L` or `ldd`. Review dependency license choices,
  retain required notices, and check the lockfile against RustSec. Cargo
  metadata alone does not cover linked libraries, adapted source or data.
- Prepare complete corresponding source and build instructions for each
  binary, including applicable Readline source obligations. Do not ship a
  standalone binary without meeting those obligations.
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
- Check release notes, checksums, security reporting instructions and
  artifact provenance before requesting approval to publish. CI tests the
  checkout; it does not upload binaries or create releases.
