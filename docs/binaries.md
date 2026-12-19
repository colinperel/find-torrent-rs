# Native binary candidates

For private review only. A candidate is **one inseparable archive**: executable,
notices, provenance and corresponding source. Sharing the executable alone
would drop required material. This process does not sign, notarize, publish,
create tags or authorize distribution.

## Make a candidate

Use a clean native host and a trusted, reviewed commit. First run the main CI
checks (`just verify`) on that commit and follow `docs/release-readiness.md`.
Do not use an untrusted ref or a checkout with local configuration. Install:

- Official Rust **1.100.1** with Cargo (rustup minimal; `rustc` itself supplies
  `COPYRIGHT-library.html`), Python 3.9+, Git, curl, tar, patch, make and a C
  compiler. No pre-populated Cargo cache, Rust nightly or signing keys needed.
- Apple Silicon macOS: Xcode command line tools and Homebrew `readline` 8.3.x
  under `/opt/homebrew`. The system libedit is **not** GNU Readline.
- GNU/Linux: Ubuntu 24.04 x86-64 or Debian trixie arm64. Install `build-essential
  libreadline-dev libncurses-dev git curl ca-certificates python3 tar patch`.
  Use the native compiler and default dynamic loader. This is not a static or
  portable-to-any-distro build.

From the repository root, with several GiB free in `/tmp`:

```sh
rustup toolchain install 1.100.1 --profile minimal
RUSTUP_TOOLCHAIN=1.100.1 python3 -I -B scripts/candidate.py /tmp/new-candidates
```

The destination must not exist, but its parent directory must exist. Source comes from `git archive HEAD`, not the
working directory or `.git`. The online step uses a fresh Cargo home to vendor
all locked registry crates, including build, dev and other-target crates. It
also fetches SHA-256-pinned GNU and Rust sources. No credentials, custom Cargo
config, cached build outputs or app settings are needed. The build runs with a
fresh home, a private target directory and remapped Rust and C source paths.
The script rejects known home, checkout, temporary and Cargo paths in the final
executable. This is a path check, not a substitute for reviewing the source,
toolchain, complete archive and logs for private material.

Alternatively, dispatch **Binary candidates** manually on the reviewed ref in
GitHub Actions. Jobs build natively on `macos-15` and `ubuntu-24.04` without a
shared build cache. Only a **private** repository retains artifacts, for three
days. Everyone with sufficient repository access can download them. Extract
GitHub's outer artifact ZIP first. On public repositories the upload is skipped.
The workflow has read-only contents access; it does not use release permissions.

## Inspect and rebuild

In a fresh directory containing the candidate tarball and `SHA256SUMS`, first
compare the digest against a trusted copy from the job. Checksums alone do not
authenticate an archive. On Linux use `sha256sum -c SHA256SUMS`; on macOS:

```sh
shasum -a 256 -c SHA256SUMS
tar -xzf find-torrent-*.tar.gz
cd candidate
./find-torrent --version
./find-torrent --help
# macOS: otool -L ./find-torrent
# Linux (trusted binary only): ldd ./find-torrent
```

Read `provenance.json`: check the commit, target, Rust/C toolchain, inputs,
lockfile and executable SHA-256, dynamic dependencies and runtime Readline
version/hash. Compare the installed libraries with the intended recipient's
system. Require a matching GNU Readline 8 ABI (`libreadline.so.8` on Linux,
`/opt/homebrew/opt/readline/lib/libreadline.8.dylib` on macOS); do not assume a
macOS deployment target or glibc baseline older than the tested host.

For an offline rebuild, preinstall the same native prerequisites and Rust
version, then disconnect networking. Extract under a clean directory such
as a new temporary directory outside your home and existing workspaces.
Cargo also reads ancestor `.cargo/config.toml` and `.cargo/config` files
even with a fresh Cargo home. Check that no such files can override the
compiler, target or linker. From the extracted `candidate/` directory:

```sh
RUSTUP_TOOLCHAIN=1.100.1 python3 -I -B source/scripts/candidate.py --rebuild ./rebuilt
./rebuilt --version
```

This builds GNU Readline from the included archive and patches in a temporary
staging directory, then runs `cargo build --release --frozen` against the
included `source/.cargo/config.toml` and `source/vendor/`, with an empty Cargo
home and target. There is no download step. `--frozen` disables Cargo network
access; it is not an OS network sandbox. The packager tests these exact
instructions on a fresh extraction before retaining output. It runs the
extracted and rebuilt programs against a loopback-only search and grab fixture
with temporary settings. Repeat interactive prompt and terminal-restoration
checks on the intended target. These are reproducible **instructions**, not a
claim of byte-for-byte determinism across host toolchains, SDKs or timestamps.

## Source and notices in the archive

- Original code (including `readline-ffi`) and the linked program:
  **GPL-3.0-or-later**, without warranty. See `LICENSE`. Keep all of `source/`,
  including build scripts, tests, generated data and generators. Adaptations,
  data, copyrights and terms are in `source/third_party/README.md` and its
  adjacent `licenses/` directory.
- `CRATES.tsv` records each vendored package's version, declared terms,
  selected terms, notice paths and membership in the native normal/build
  graph (`cargo tree --frozen --target <triple> -e normal,build`). All listed
  texts and file-level notices travel **in** the full vendored sources. Review
  changes to this inventory before approval, including embedded notices such
  as ring's BoringSSL, fiat and once_cell code, and Unicode/WHATWG data.
  Unknown expressions or missing notice files stop packaging. An authors
  list or patent notice is not itself a license grant. Check the license
  text for every selected dependency, not just the index. For crates that
  omit the shared workspace MIT grant, the index points to matching texts from
  Ratatui, WezTerm and winapi-rs siblings. These mappings are version-specific.
- Rust standard library: MIT where offered; see `COPYRIGHT-library.html` for
  the component notices and exceptions. `source/rust-src-1.100.1.tar.xz`
  includes the upstream sources, `COPYRIGHT`, `LICENSE-MIT` and `LICENSE-APACHE`.
- GNU Readline, copyright 1987–2025 Free Software Foundation, Inc.,
  **GPL-3.0-or-later**. Do not rely on a System Library exemption for it.
  `source/readline-8.3.tar.gz` (including `COPYING`), `source/readline83-001`
  through `-006` and `source/scripts/candidate.py` are the precise inputs and
  recipe for the dynamic library used at link time. The script applies the
  upstream patches in order, configures with curses and stages with `DESTDIR`;
  it never installs into the host. The executable resolves the system's GNU
  Readline at runtime, which can have different distribution patches. No
  Readline, curses, libc or other host shared-library binary is bundled. If
  distributing any such library too, obtain its exact corresponding source,
  distribution patches, build scripts and notices, and review obligations anew.

Temporary CI storage is not a public source offer. Before **any** distribution,
review GPLv3 section 6 for the chosen delivery method, provide equivalent access
to complete matching source at no additional charge, retain notices and verify
any required installation information. Obtain separate approval first.
