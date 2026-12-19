"""Package a reviewed HEAD, or rebuild from the included corresponding source."""

import argparse
import ctypes
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
MAC = sys.platform == "darwin"
RUST = "1.100.1"
RUST_SRC = f"rust-src-{RUST}.tar.xz"
READLINE = "readline-8.3.tar.gz"
PATCHES = {
    "readline83-001": "21f0a03106dbe697337cd25c70eb0edbaa2bdb6d595b45f83285cdd35bac84de",
    "readline83-002": "e27364396ba9f6debf7cbaaf1a669e2b2854241ae07f7eca74ca8a8ba0c97472",
    "readline83-003": "72dee13601ce38f6746eb15239999a7c56f8e1ff5eb1ec8153a1f213e4acdb29",
    "readline83-004": "1f189c4566aa35950964647b9ec3be1a821e42b86048129c63eb7f9d4d2f5a74",
    "readline83-005": "5481adbe161c9f6ba972c74db9e18c7aa351d3df3035cc4a673a1aa06247d1c6",
    "readline83-006": "4ebd261a608287796e171af0ea9af5a1e3122e46672accda2484b6698c47c1a4",
}
# Rust distribution manifest and GNU sources (cross-checked against Homebrew 8.3.6).
INPUTS = {
    f"https://static.rust-lang.org/dist/2026-11-27/{RUST_SRC}":
        "7fa2b6310c255785f6567c5745b38a7c75070703f777d0c8c53a867019b31128",
    f"https://ftp.gnu.org/gnu/readline/{READLINE}":
        "fe5383204467828cd495ee8d1d3c037a7eba1389c22bc6a041f627976f9061cc",
    **{f"https://ftp.gnu.org/gnu/readline/readline-8.3-patches/{p}": h for p, h in PATCHES.items()},
}


def output(*args, **kwargs):
    return subprocess.check_output(args, text=True, **kwargs).strip()


def run(*args, **kwargs):
    subprocess.run(args, check=True, **kwargs)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def inputs(directory, download):
    for url, expected in INPUTS.items():
        path = directory / Path(url).name
        if download:
            run("curl", "-q", "-fsS", "--max-time", "120", "-o", path, url)
        if digest(path) != expected:
            sys.exit(f"SHA-256 mismatch: {path.name}")


def build(source, work, binary, sysroot):
    # Compile against a known GPL source, with the system library's install name.
    # DESTDIR stages only in scratch space; no host installation or library shipped.
    inputs(source, download=False)
    prefix = "/opt/homebrew/opt/readline" if MAC else "/usr"
    run("tar", "-xzf", source / READLINE, "-C", work)
    lib = work / "readline-8.3"
    for patch in PATCHES:
        run("patch", "-p0", "-i", source / patch, cwd=lib, stdout=subprocess.DEVNULL)
    run("./configure", f"--prefix={prefix}", "--with-curses", "--disable-static",
        cwd=lib, stdout=subprocess.DEVNULL)
    stage = work / "stage"
    run("make", "install", f"DESTDIR={stage}", "SHLIB_LIBS=-lcurses", cwd=lib,
        stdout=subprocess.DEVNULL)
    mappings = [f"{work}=build", f"{source}=find-torrent", f"{sysroot}=toolchain"]
    env = dict(os.environ, CARGO_HOME=str(work / "empty-cargo"),
               FIND_TORRENT_READLINE_PREFIX=str(stage) + prefix,
               CARGO_ENCODED_RUSTFLAGS="\x1f".join(f"--remap-path-prefix={m}" for m in mappings),
               CFLAGS=" ".join(f"-ffile-prefix-map={m}" for m in mappings))
    # Direct toolchain binaries bypass rustup. Restore its library search path
    # so rust-objcopy can load LLVM and strip native object paths on macOS.
    env["DYLD_FALLBACK_LIBRARY_PATH" if MAC else "LD_LIBRARY_PATH"] = str(sysroot / "lib")
    target = work / "target"
    run("cargo", "build", "--quiet", "--release", "--frozen", "--target-dir", target,
        cwd=source, env=env)
    shutil.copy(target / "release/find-torrent", binary)


def privacy(data, *roots):
    markers = (b"/Users/", b"/home/", b"/var/folders/", b"/private/tmp/", b"/.cargo/registry/",
               b"/tmp/ft-candidate-", *(os.fsencode(p) + b"/" for p in roots))
    if any(marker in data for marker in markers):
        sys.exit("Private path in final candidate; inspect locally, do not distribute")


def libraries(binary):
    if MAC:
        linked = output("otool", "-L", binary).splitlines()[1:]
        path = Path("/opt/homebrew/opt/readline/lib/libreadline.8.dylib")
        if not any(line.strip().startswith(f"{path} ") for line in linked):
            sys.exit("Expected Homebrew Readline 8 install name")
        version = path.resolve().parent.parent.name
        system = output("sw_vers", "-productVersion")
    else:
        linked = re.sub(r" \(0x[0-9a-f]+\)", "", output("ldd", binary)).splitlines()
        paths = re.findall(r"libreadline\.so\.8 => (/\S+)", "\n".join(linked))
        if len(paths) != 1 or "not found" in "\n".join(linked):
            sys.exit("Missing system library or GNU Readline 8")
        path = Path(paths[0])
        version = output("dpkg-query", "-W", "libreadline8t64")
        system = output("dpkg-query", "-W", "libc6", "libgcc-s1", "libtinfo6")
    library = ctypes.CDLL(str(path))
    integer = ctypes.c_int.in_dll
    if not integer(library, "rl_gnu_readline_p").value or not (
        0x801 <= integer(library, "rl_readline_version").value < 0x900
    ):
        sys.exit("Unsupported runtime GNU Readline")
    return {"linked": [line.strip() for line in linked], "system": system,
            "runtime_readline": version, "runtime_readline_sha256": digest(path)}


def smoke(binary, source, version):
    if output(binary, "--version") != f"find-torrent {version}":
        sys.exit("Unexpected packaged version")
    log = Path(os.environ["HOME"]) / "requests"
    log.write_text("")
    fixture = source / "tests/support/cli_prowlarr.py"
    with subprocess.Popen([sys.executable, "-I", "-B", fixture], stdout=subprocess.PIPE,
                          env=dict(os.environ, REQLOG=str(log))) as server:
        try:
            url = f"http://127.0.0.1:{int(server.stdout.readline())}"
            env = dict(os.environ, PROWLARR_URL=url, PROWLARR_API_KEY="synthetic",
                       FIND_TORRENT_TVMAZE_URL=f"{url}/tvmaze")
            run(binary, "usable-duplicate", "--grab", "all", "--yes", env=env,
                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, timeout=30)
            if log.read_text().count("POSTVAL") != 2:
                sys.exit("Expected two loopback grabs")
        finally:
            server.terminate()


# Explicit choices for the locked expressions, including legacy Cargo '/' alternatives.
CHOICES = {
    "MIT": "MIT", "Apache-2.0": "Apache-2.0", "ISC": "ISC", "Zlib": "Zlib",
    "WTFPL": "WTFPL", "Unicode-3.0": "Unicode-3.0", "BSD-3-Clause": "BSD-3-Clause",
    "Apache-2.0 WITH LLVM-exception": "Apache-2.0 WITH LLVM-exception",
    "Apache-2.0 AND ISC": "Apache-2.0 AND ISC", "MIT AND BSD-3-Clause": "MIT AND BSD-3-Clause",
    "MIT AND Unicode-DFS-2016": "MIT AND Unicode-DFS-2016",
    "CDLA-Permissive-2.0": "CDLA-Permissive-2.0",
    "(Apache-2.0 OR MIT) AND BSD-3-Clause": "MIT AND BSD-3-Clause",
    "(MIT OR Apache-2.0) AND Unicode-3.0": "MIT AND Unicode-3.0",
    "(MIT OR Apache-2.0) AND Unicode-DFS-2016": "MIT AND Unicode-DFS-2016",
    "Apache-2.0 OR BSL-1.0": "Apache-2.0",
    **dict.fromkeys((
        "MIT OR Apache-2.0", "Apache-2.0 OR MIT", "MIT/Apache-2.0", "Apache-2.0/MIT",
        "Apache-2.0 / MIT", "Unlicense OR MIT", "MIT OR MPL-2.0", "0BSD OR MIT OR Apache-2.0",
        "Apache-2.0 OR ISC OR MIT", "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT",
        "MIT OR Apache-2.0 OR LGPL-2.1-or-later", "MIT OR Apache-2.0 OR Zlib",
        "MIT OR Zlib OR Apache-2.0", "Zlib OR Apache-2.0 OR MIT",
    ), "MIT"),
}

# These crates omit the workspace MIT text. Reuse the matching vendored notices.
WORKSPACE_NOTICE = {
    "ratatui-termina-0.1.0": "ratatui-0.30.2/LICENSE",
    "vtparse-0.6.2": "wezterm-dynamic-0.2.1/LICENSE.md",
    "wezterm-input-types-0.1.0": "wezterm-dynamic-0.2.1/LICENSE.md",
    "winapi-i686-pc-windows-gnu-0.4.0": "winapi-0.3.9/LICENSE-MIT",
    "winapi-x86_64-pc-windows-gnu-0.4.0": "winapi-0.3.9/LICENSE-MIT",
}


def inventory(source, target):
    tree = output("cargo", "tree", "--frozen", "--target", target, "-e", "normal,build",
                  "--prefix", "none", cwd=source)
    actual = {tuple(line.split()[:2]) for line in tree.splitlines()}
    metadata = json.loads(output("cargo", "metadata", "--frozen", "--format-version", "1", cwd=source))
    rows = ["crate\tversion\tnormal/build\tdeclared\tchosen\tnotices (under source/vendor)"]
    for package in metadata["packages"]:
        name, version = package["name"], package["version"]
        if name == "find-torrent":
            app_version = version
        if package["source"] is None:
            continue
        path = Path(package["manifest_path"]).parent
        vendor = source / "vendor"
        notices = sorted(str(p.relative_to(vendor)) for p in path.rglob("*") if p.is_file()
                         and re.match(r"(licen[cs]e|copyright|copying|notice|unlicense|patents?|authors)\b|license_",
                                      p.name, re.IGNORECASE))
        if not notices and path.name in WORKSPACE_NOTICE:
            notice = WORKSPACE_NOTICE[path.name]
            if (vendor / notice).is_file():
                notices.append(notice)
        declared = package["license"]
        if not notices or declared not in CHOICES:
            sys.exit(f"Review missing notices or license choice for {name} {version}")
        release = "yes" if (name, f"v{version}") in actual else "no"
        rows.append("\t".join([name, version, release, declared, CHOICES[declared], "; ".join(notices)]))
    (source.parent / "CRATES.tsv").write_text("\n".join(rows) + "\n")
    return app_version


def archive(bundle, path, timestamp):
    def clean(info):
        if not (info.isfile() or info.isdir()):
            sys.exit("Refusing non-regular source entry")
        info.uname = info.gname = ""
        info.uid = info.gid = 0
        info.mtime = timestamp
        return info

    with tarfile.open(path, "w:gz", compresslevel=3) as tar:
        tar.add(bundle, arcname=bundle.name, filter=clean)


def package(work, destination, sysroot, home):
    if output("git", "status", "--porcelain", "--untracked-files=no"):
        sys.exit("Package only a clean committed checkout")
    commit = output("git", "rev-parse", "HEAD")
    timestamp = int(output("git", "show", "-s", "--format=%ct", commit))
    target = output("rustc", "-vV").split("host: ")[1].splitlines()[0]
    bundle = work / "candidate"
    source = bundle / "source"
    source.mkdir(parents=True)
    run("git", "archive", "-o", work / "source.tar", commit)
    run("tar", "-xf", work / "source.tar", "-C", source)
    inputs(source, download=True)
    config = output("cargo", "vendor", "--locked", "--versioned-dirs", "vendor", cwd=source)
    (source / ".cargo").mkdir()
    (source / ".cargo/config.toml").write_text(config + "\n")
    version = inventory(source, target)
    shutil.copy(source / "LICENSE", bundle)
    shutil.copy(source / "docs/binaries.md", bundle / "README.md")
    shutil.copy(sysroot / "share/doc/rust/COPYRIGHT-library.html", bundle)
    binary = bundle / "find-torrent"
    build(source, work, binary, sysroot)
    privacy(binary.read_bytes(), ROOT, work, home, sysroot)
    provenance = dict(commit=commit, version=version, target=target, rustc=output("rustc", "-vV"),
                      cargo=output("cargo", "-V"), cc=output("cc", "--version").splitlines()[0],
                      inputs=INPUTS, lock_sha256=digest(source / "Cargo.lock"),
                      binary_sha256=digest(binary), **libraries(binary))
    report = json.dumps(provenance, indent=2) + "\n"
    privacy(report.encode(), ROOT, work, home)
    (bundle / "provenance.json").write_text(report)
    name = f"find-torrent-{version}-{target}-{commit[:12]}"
    path = work / f"{name}.tar.gz"
    archive(bundle, path, timestamp)
    extracted = work / "test"
    extracted.mkdir()
    run("tar", "-xzf", path, "-C", extracted)
    final = extracted / bundle.name
    program = final / binary.name
    if digest(program) != provenance["binary_sha256"]:
        sys.exit("Packaged binary mismatch")
    privacy(program.read_bytes(), ROOT, work, home, sysroot)
    smoke(program, final / "source", version)
    rebuilt = work / "rebuilt"
    run(sys.executable, "-I", "-B", final / "source/scripts/candidate.py", "--rebuild", rebuilt)
    smoke(rebuilt, final / "source", version)
    destination.mkdir()
    shutil.copyfile(path, destination / path.name)
    checksum = f"{digest(path)}  {path.name}\n"
    (destination / "SHA256SUMS").write_text(checksum)
    print(checksum, end="")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rebuild", action="store_true", help="offline from bundled source")
    parser.add_argument("destination", type=Path, help="new directory, or new binary for --rebuild")
    args = parser.parse_args()
    destination = args.destination.absolute()
    if destination.exists() or destination.is_symlink():
        sys.exit("Destination must not exist")
    os.chdir(ROOT)
    home = Path.home()
    sysroot = Path(output("rustc", "--print", "sysroot"))
    if output("rustc", "--version").split()[1] != RUST:
        sys.exit(f"Select official Rust {RUST}")
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="ft-candidate-") as directory:
        work = Path(directory).resolve()
        path = f"{sysroot}/bin:{os.environ['PATH']}"
        limits = {k: os.environ[k] for k in ("CARGO_BUILD_JOBS", "RUST_TEST_THREADS") if k in os.environ}
        os.environ.clear()
        os.environ.update(PATH=path, HOME=str(work), CARGO_HOME=str(work / "cargo"),
                          LC_ALL="C.UTF-8", **limits)
        if args.rebuild:
            build(ROOT, work, destination, sysroot)
            privacy(destination.read_bytes(), ROOT, work, home, sysroot)
        else:
            package(work, destination, sysroot, home)


if __name__ == "__main__":
    main()
