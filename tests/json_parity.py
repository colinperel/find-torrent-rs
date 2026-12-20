"""Compare both real CLIs against one ephemeral loopback Prowlarr/TVmaze."""
import argparse
import json
import os
from pathlib import Path
import selectors
import subprocess
import sys
import tempfile
from urllib.parse import parse_qs, urlsplit

HERE = Path(__file__).resolve().parent

# Isolated Python mode ignores PYTHON* and the caller's import path. Check the
# oracle module actually came from the requested checkout, not a global wheel.
ORACLE = """
from pathlib import Path
import sys
from find_torrent import cli
assert Path(cli.__file__).resolve() == Path(sys.argv[1]) / 'src/find_torrent/cli.py'
raise SystemExit(cli.main(sys.argv[2:]))
"""

WIDE_LIMIT = ("--limit", str(2**128 + 1), "--categories", f"movies,{2**64},{2**128 + 1}", "--show", str(2**128 + 1))
WIDE_CASE = ("wide-numbers", "--sort", "largest", *WIDE_LIMIT)
WIDE_FILTERED = ("wide-numbers", "--sort", "seeders", "--min-seeders", str(2**128 + 2), "--max-size", f"{10**40}B")

# Rust demotes foreign-only audio rather than promoting explicit English.
# Pin the exact permutation of the oracle's positions, not just the row set.
RUST_ORDER = {
    ("languagefixture",): [1, 3, 4, 5, 2],
    ("subtitlefixture", "--english-only"): [3, 4, 5, 6, 1, 7, 2],
}

CASES = [
    ("movie",),
    WIDE_CASE,
    WIDE_FILTERED,
    ("wide-numbers", "--sort", "seeders"),
    ("movie", "--protocol", "any", "-s", "0"),
    ("movie", "--protocol", "usenet"),
    ("movie", "--max-size", "900M", "--sort", "smallest"),
    ("movie", "--indexer", "pirate", "--show", "1"),
    ("movie", "--min-seeders", "999999"),  # unknown swarm sizes remain eligible
    ("movie", "--protocol", "usenet", "--max-size", "1B"),
    ("--browse", "-c", "movies"),
    ("--browse", "-c", "movies,tv,apps"),
    ("--browse", "-c", "tv", "-p", "any", "--sort", "newest"),
    ("usable-duplicate", "--sort", "seeders"),
    ("shared-target", "--sort", "seeders"),
    ("partialfail",),
    ("tvfixture", "--show", "30"),
    ("VisionQuest S01E05", "--show", "30"),
    ("VisionQuest",),
    ("Mismatch Show S01E05",),
    ("languagefixture",),
    ("languagefixture", "--english-only"),
    ("subtitlefixture", "--english-only"),
    ("resolutionfixture", "--resolution", "2160p,1080p"),
    ("kindfixture", "--kind", "episodes"),
    ("kindfixture", "--kind", "packs"),
]


def projection(command, args, env, cwd):
    run = subprocess.run(
        [*command, *args, "--json"], cwd=cwd, env=env, stdin=subprocess.DEVNULL,
        capture_output=True, timeout=40, check=False,
    )
    if run.returncode not in (0, 1):
        raise RuntimeError(f"{command[0]} exited {run.returncode} for {args}")
    rows = json.loads(run.stdout)
    if not isinstance(rows, list) or run.returncode != int(not rows):
        raise AssertionError(f"unexpected JSON shape or exit code for {args}")
    return run.stdout, rows


def compare(rust, oracle, root):
    # Match the historical client's enabled schedule checks explicitly.
    config_paths = [
        root / "config/find-torrent/config.toml",
        root / "config/trova/config.toml",
    ]
    for path in config_paths:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("airdates = true\n")
    movies, tv = root / "movies", root / "tv"
    (movies / "Movie (2012)").mkdir(parents=True)
    episodes = tv / "Fixture Show" / "Season 1"
    episodes.mkdir(parents=True)
    (episodes / "Fixture Show S01E01.mkv").touch()
    series = tv / "VisionQuest"
    series.mkdir()
    (series / "VisionQuest S01E04.mkv").touch()
    env = {
        "PATH": os.defpath, "LC_ALL": "C.UTF-8", "HOME": str(root),
        "XDG_CONFIG_HOME": str(root / "config"), "XDG_STATE_HOME": str(root / "state"),
        "XDG_CACHE_HOME": str(root / "cache"), "XDG_DATA_HOME": str(root / "data"),
        "FIND_TORRENT_MOVIES_DIR": str(movies), "FIND_TORRENT_TV_DIR": str(tv),
        "TROVA_MOVIES_DIR": str(movies), "TROVA_TV_DIR": str(tv),
    }
    fake = subprocess.Popen(
        [sys.executable, "-I", "-B", str(HERE / "support/cli_prowlarr.py")],
        cwd=root, env={**env, "REQLOG": str(root / "requests")}, stdout=subprocess.PIPE,
    )
    try:
        with selectors.DefaultSelector() as listener:
            listener.register(fake.stdout, selectors.EVENT_READ)
            if not listener.select(timeout=10):
                raise TimeoutError("fixture did not publish a port")
            base = f"http://127.0.0.1:{int(fake.stdout.readline())}"
        env.update(PROWLARR_URL=base, FIND_TORRENT_TVMAZE_URL=base + "/tvmaze",
                   TROVA_TVMAZE_URL=base + "/tvmaze",
                   PROWLARR_API_KEY="fixture-parity")
        python = [oracle / ".venv/bin/python", "-I", "-B", "-c", ORACLE, oracle]
        seen = {}
        log = root / "requests"
        def requests(allow_posts=False):
            messages = [line.split("\t", 2) for line in log.read_text().splitlines()]
            allowed = {"GETINDEXERS", "GETKEYS", "GETQS", "GET"}
            if allow_posts:
                allowed |= {"POSTKEYS", "POSTVAL", "POST"}
            for kind, credential, _ in messages:
                if kind == "TVMAZE":
                    assert not credential, "TVmaze received a credential"
                else:
                    assert kind in allowed, "unexpected request"
                    assert credential == env["PROWLARR_API_KEY"], "missing Prowlarr credential"
            # The fixture's human-readable GETQS keeps the first value for each
            # parameter. Compare the underlying path and *all* values as well:
            # a browse with movies,tv,apps must send three category parameters.
            # Key ordering and concurrent arrival order do not affect a GET.
            result = []
            for kind, _, detail in messages:
                if kind == "GET":
                    url = urlsplit(detail)
                    values = parse_qs(url.query, keep_blank_values=True)
                    result.append((kind, url.path, sorted(values.items())))
                elif kind == "POST":
                    result.append((kind, json.dumps(json.loads(detail), sort_keys=True)))
                else:
                    result.append((kind, detail))
            return sorted(result)
        for args in CASES:
            log.write_text("")
            env["PROWLARR_URL"] = base + "/wide" if args[0] == "wide-numbers" else base
            expected, reference_rows = projection(python, args, env, root)
            expected_requests = requests()
            log.write_text("")
            actual, rows = projection([rust], args, env, root)
            if requests() != expected_requests:
                raise AssertionError(f"request projections differ for {args}")
            if args in RUST_ORDER:
                order = RUST_ORDER[args]
                assert sorted(order) == list(range(1, len(reference_rows) + 1))
                reordered = [dict(reference_rows[i - 1], position=pos)
                             for pos, i in enumerate(order, 1)]
                expected = (json.dumps(reordered, ensure_ascii=False, indent=2) + "\n").encode()
            if actual != expected:
                raise AssertionError(f"raw JSON stdout differs for {args}")
            seen[args] = rows
        # A broken fixture returning [] (or the same rows) to both clients is
        # not evidence of correct matching, filtering, or mirror selection.
        assert any(r["inLibrary"] for r in seen[("movie",)])
        assert any(r["libraryMatch"] for r in seen[("tvfixture", "--show", "30")])
        assert {r["suspect"] for r in seen[("VisionQuest S01E05", "--show", "30")]} >= {"archive", "unaired", None}
        assert [r["title"] for r in seen[("usable-duplicate", "--sort", "seeders")]] == ["Distinct", "Usable"]
        largest, smaller, floating = seen[WIDE_CASE]
        assert (largest["title"], largest["size"], largest["seeders"], largest["canGrab"]) == ("Larger", 10**40 + 1, 2**128 + 1, True)
        assert (smaller["title"], smaller["size"], smaller["seeders"], smaller["canGrab"]) == ("Smaller", 10**40, 2**128 + 2, True)
        assert (floating["title"], floating["size"], floating["seeders"], floating["canGrab"]) == ("Floating", None, None, False)
        assert [r["title"] for r in seen[WIDE_FILTERED]] == ["Smaller"]
        assert [r["title"] for r in seen[("wide-numbers", "--sort", "seeders")]] == ["Smaller", "Larger", "Floating"]
        assert seen[("--browse", "-c", "movies")]
        assert all(row["seeders"] is None for row in seen[("movie", "--min-seeders", "999999")])
        assert seen[("movie", "--protocol", "usenet", "--max-size", "1B")] == []
        assert len(seen[("languagefixture", "--english-only")]) < len(seen[("languagefixture",)])
        print(f"{len(CASES)} CLI JSON outputs matched, including {len(RUST_ORDER)} explicit ranking differences; library, suspect, dedupe and filter sentinels passed.")
        env["PROWLARR_URL"] = base + "/wide"

        def grab(command, args):
            log.write_text("")
            run = subprocess.run(
                [*command, *args, "--yes"], cwd=root, env=env, stdin=subprocess.DEVNULL,
                capture_output=True, timeout=40, check=False,
            )
            return run, requests(allow_posts=True)

        args = ("wide-grab", "--grab-top")
        reference, expected_requests = grab(python, args)
        actual, actual_requests = grab([rust], args)
        assert reference.returncode == actual.returncode == 0
        assert actual_requests == expected_requests
        assert [item[1] for item in actual_requests if item[0] == "POST"] == [
            json.dumps({"guid": "wide-id", "indexerId": 2**128 + 1}, sort_keys=True)
        ]
        for args, message in [
            (("wide-numbers", "--grab-top"), b"a size in the listing"),
            (("wide-grab", "--grab-top", "--max-size", f"{10**40}B"), b"a size in the listing"),
            (("huge-total", "--grab", "all"), b"the confirmation total"),
        ]:
            reference, expected_requests = grab(python, args)
            actual, actual_requests = grab([rust], args)
            assert reference.returncode == actual.returncode == 1
            assert b"decimal.InvalidOperation" in reference.stderr
            assert b"grab not sent" in actual.stderr and message in actual.stderr
            assert actual_requests == expected_requests
            assert not any(kind.startswith("POST") for kind, *_ in actual_requests)
        print("Wide-ID POST matched; three unrenderable unattended grabs sent no POST in either CLI.")

        oversized = "0x" + "f" * 3600
        largest_decimal = 10**4300 - 1
        for floor, protocol, expected_status in [
            (oversized, "any", 1),
            (oversized, "usenet", 0),
            (hex(largest_decimal), "any", 0),
            (hex(largest_decimal + 1), "any", 1),
        ]:
            for path in config_paths:
                path.write_text(f"[defaults]\nmin_seeders = {floor}\n")
            args = ("radix-seed-floor", "--protocol", protocol, "--grab-top")
            reference, expected_requests = grab(python, args)
            actual, actual_requests = grab([rust], args)
            assert reference.returncode == expected_status
            assert actual.returncode == expected_status, "radix seeder floor grab exit differs"
            assert actual_requests == expected_requests
            posts = [item[1] for item in actual_requests if item[0] == "POST"]
            if expected_status == 1:
                assert b"Exceeds the limit" in reference.stderr
                assert b"grab not sent: the displayed seeder floor" in actual.stderr
                assert not posts
            else:
                assert posts == [json.dumps({"guid": "wide-id", "indexerId": 2**128 + 1}, sort_keys=True)]
        for path in config_paths:
            path.write_text(f"[defaults]\ncategories = [{hex(largest_decimal)}]\n")
        args = ("wide-grab", "--grab-top")
        reference, expected_requests = grab(python, args)
        actual, actual_requests = grab([rust], args)
        assert reference.returncode == actual.returncode == 0
        assert actual_requests == expected_requests
        get_queries = [dict(item[2]) for item in actual_requests if item[0] == "GET"]
        assert get_queries and all(q["categories"] == [str(largest_decimal)] for q in get_queries)
        for path in config_paths:
            path.write_text(f"[defaults]\ncategories = [{oversized}]\n")
        reference, expected_requests = grab(python, args)
        actual, actual_requests = grab([rust], args)
        assert reference.returncode == 1 and b"Exceeds the limit" in reference.stderr
        assert actual.returncode == 2 and b"category ID exceeds the decimal digit limit" in actual.stderr
        assert not expected_requests and not actual_requests
        print("Radix defaults matched: seed-floor POST respects display and the 4300-digit boundary; categories convert before any request.")
    finally:
        fake.terminate()
        try:
            fake.wait(timeout=3)
        except subprocess.TimeoutExpired:
            fake.kill()
            fake.wait()
        fake.stdout.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--oracle", type=Path, required=True, help="read-only Python checkout with a synced .venv")
    parser.add_argument("--rust", type=Path, default=HERE.parent / "target/release/trova")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="trova-parity-") as tmp:
        compare(args.rust.resolve(strict=True), args.oracle.resolve(strict=True), Path(tmp))
