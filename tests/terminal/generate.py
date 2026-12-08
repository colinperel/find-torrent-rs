"""Regenerate the terminal golden files from the reference implementation.

Run from the reference checkout so its package and pinned Rich resolve:

    PYTHONDONTWRITEBYTECODE=1 .venv/bin/python -B <this file> <this directory>

Scenarios mirror tests/terminal_test.rs; the widths printed at the end are
asserted there too.
"""
import io, os, sys, json
from datetime import UTC, datetime, timedelta
from rich.console import Console
from find_torrent.terminal import TerminalUI
from find_torrent.models import Release, ReleaseProtocol, GrabSummary, IndexerRef, KindFilter, ProtocolFilter, SortOrder
from find_torrent.results import PreparedResults, Suspicion, SuspectReason
from find_torrent.library import LibraryScan
from find_torrent.cli import parse_args

NOW = datetime.now(tz=UTC)
def rel(title, indexer="Idx", proto="torrent", seeders=50, size=1_500_000_000, age_days=None, info_hash=None, guid="g", indexer_id=1):
    return Release(title=title, indexer=indexer, protocol=ReleaseProtocol(proto), seeders=seeders, size_bytes=size,
                   published=None if age_days is None else NOW - timedelta(days=age_days), info_hash=info_hash, guid=guid, indexer_id=indexer_id)

def ui_with(width, piped, columns_env=False):
    if columns_env: os.environ["COLUMNS"] = str(width)
    else: os.environ.pop("COLUMNS", None)
    ui = TerminalUI(no_color=True, json_output=False)
    buf = io.StringIO(); ebuf = io.StringIO()
    ui.console = Console(file=buf, no_color=True, highlight=False, markup=False, width=width)
    ui.error_console = Console(file=ebuf, no_color=True, highlight=False, markup=False, width=width)
    ui.stdout_piped = piped
    return ui, buf, ebuf

def results(ui, releases, args, lib=None, sus=None, prep=None, matched=None, library=LibraryScan()):
    prep = prep or dict(received_count=len(releases), filtered_count=len(releases), deduplicated_count=len(releases))
    p = PreparedResults(displayed=tuple(releases), **prep)
    ui.render_results(p, query=args.query, arguments=args, matched_indexers=matched,
        library_matches=lib or [None]*len(releases), library=library, suspects=sus or [None]*len(releases))

out = {}
CJK = "映画" * 40 + "XYZEND"
base = [
  rel("Movie.2012.1080p.BluRay.x264-GOOD", indexer="TorrentLeech", seeders=300, size=3_000_000_000, age_days=10, info_hash="aaaaaaaaaaaaaaaaaaaa"),
  rel("Amélie.2001.1080p.WEB-DL", indexer="Pirate", seeders=1234, size=1023*1024*1024+1000000, age_days=400),
  rel(CJK, indexer="X", seeders=None, size=None),
  rel("Usenet.Thing.2020", indexer="NZBgeek", proto="usenet", seeders=None, size=512, age_days=1),
  rel("Unknown.Proto.Thing", indexer="Some Very Long Indexer Name Here", proto="unknown", seeders=3, size=2048, guid=None),
]
for name, width, piped, colenv, argv in [
  ("pipe_default", 200, True, False, ["movie"]),
  ("pipe_any", 200, True, False, ["movie", "--protocol", "any"]),
  ("cols100", 100, True, True, ["movie"]),
  ("tty80", 80, False, False, ["movie"]),
  ("tty120_any", 120, False, False, ["movie", "--protocol", "any"]),
  ("tty40", 40, False, False, ["movie"]),
  ("tty30_any", 30, False, False, ["movie", "--protocol", "any"]),
]:
    ui, buf, _ = ui_with(width, piped, colenv)
    args = parse_args(argv)
    results(ui, base, args, lib=[None, "Amélie (2001)", None, None, None], sus=[None, None, Suspicion(SuspectReason.ARCHIVE, "iso"), None, None])
    out[name] = buf.getvalue()
    out[name + "_width"] = ui.console.width

# summary scenarios
ui, buf, _ = ui_with(160, False)
args = parse_args(["Show", "--resolution", "1080p,2160p", "--kind", "packs", "--english-only", "--include-suspect", "--max-size", "4.5G", "--categories", "tv,2000", "--min-seeders", "1234"])
results(ui, [rel("Show.S01.1080p.WEB-DL.ENG-GRP")], args,
   prep=dict(received_count=1500, filtered_count=1400, deduplicated_count=1300, suspect_count=1, foreign_count=1001, kind_count=1, resolution_count=2),
   matched=[IndexerRef(1, "Alpha", True), IndexerRef(2, "Beta\x1b[31m", True)])
out["summary_full"] = buf.getvalue()
ui, buf, _ = ui_with(160, False)
args = parse_args(["Show", "--list-only", "--kind", "episodes"])
results(ui, [], args, prep=dict(received_count=1, filtered_count=1, deduplicated_count=1, kind_count=2, suspect_count=1))
out["summary_empty"] = buf.getvalue()
ui, buf, _ = ui_with(60, False)
args = parse_args(["--browse", "--categories", "movies", "--protocol", "usenet"])
results(ui, [], args, prep=dict(received_count=0, filtered_count=0, deduplicated_count=0))
out["browse_empty_wrap60"] = buf.getvalue()

# selection list / confirmation / outcomes
ui, buf, ebuf = ui_with(80, False)
ui.render_selection_list(base)
ui.invalid_selection("bad value: 'zz\x1bz'")
ui.render_confirmation(base, [0, 1, 2, 3, 4], [None, "Amélie (2001)", None, None, None])
ui.cancelled()
ui.grab_succeeded(1, base[0])
ui.grab_failed(2, base[1], "outcome is unknown;\ncheck history")
ui.final_summary(GrabSummary(requested=3, attempted=2, succeeded=1, skipped=1, shared=1))
ui.final_summary(GrabSummary(requested=1, attempted=1, succeeded=1, skipped=0, shared=0))
ui.show_status("Show: S01E01–S01E05 on disk " + "x" * 100)
ui.warning("first line\n\tsecond\x1b line  \nthird")
ui.error("bad thing happened")
out["interactive80"] = buf.getvalue()
out["interactive80_err"] = ebuf.getvalue()
ui, buf, ebuf = ui_with(40, False)
ui.render_selection_list(base)
ui.render_confirmation(base, [0, 2], [None]*5)
ui.warning("a long warning message that certainly needs to wrap across several lines of output")
out["interactive40"] = buf.getvalue()
out["interactive40_err"] = ebuf.getvalue()
# Styled renders: color terminals with and without NO_COLOR.
def ui_styled(width, no_color):
    os.environ.pop("COLUMNS", None)
    ui = TerminalUI(no_color=no_color, json_output=False)
    buf = io.StringIO(); ebuf = io.StringIO()
    kw = dict(force_terminal=True, color_system="standard", no_color=no_color, highlight=False, markup=False, width=width)
    ui.console = Console(file=buf, **kw)
    ui.error_console = Console(file=ebuf, **kw)
    ui.stdout_piped = False
    return ui, buf, ebuf

for suffix, no_color in [("color", False), ("nocolor", True)]:
    ui, buf, ebuf = ui_styled(80, no_color)
    results(ui, base, parse_args(["movie", "--protocol", "any"]), lib=[None, "Amélie (2001)", None, None, None], sus=[None, None, Suspicion(SuspectReason.ARCHIVE, "iso"), None, None])
    results(ui, [rel("Show.S01.1080p.WEB-DL.ENG-GRP")], parse_args(["Show", "--resolution", "1080p,2160p", "--kind", "packs", "--english-only", "--include-suspect", "--max-size", "4.5G", "--categories", "tv,2000", "--min-seeders", "1234"]),
       prep=dict(received_count=1500, filtered_count=1400, deduplicated_count=1300, suspect_count=1, foreign_count=1001, kind_count=1, resolution_count=2),
       matched=[IndexerRef(1, "Alpha", True)])
    results(ui, [], parse_args(["--browse", "-c", "movies"]), prep=dict(received_count=0, filtered_count=0, deduplicated_count=0))
    ui.render_selection_list(base)
    ui.invalid_selection("bad value")
    ui.render_confirmation(base, [0, 1, 2, 3, 4], [None, "Amélie (2001)", None, None, None])
    ui.cancelled()
    ui.grab_succeeded(1, base[0])
    ui.grab_failed(2, base[1], "outcome is unknown")
    ui.final_summary(GrabSummary(requested=3, attempted=2, succeeded=1, skipped=1, shared=1))
    ui.final_summary(GrabSummary(requested=1, attempted=1, succeeded=1, skipped=0, shared=0))
    ui.show_status("on disk")
    ui.warning("careful\nsecond")
    ui.error("bad thing")
    out[f"styled_{suffix}"] = buf.getvalue()
    out[f"styled_{suffix}_err"] = ebuf.getvalue()

for name, value in out.items():
    if isinstance(value, str):
        with open(os.path.join(sys.argv[1], f"{name}.txt"), "w", encoding="utf-8") as golden:
            golden.write(value)
    else:
        print(name, value)
