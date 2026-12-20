"""Synthetic Prowlarr and TVmaze; print the ephemeral port once listening."""

import json, os, threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from unittest import mock
from urllib.parse import parse_qs

LOG = os.environ["REQLOG"]
# magnetUrl mirrors what real Prowlarr returns: a PROXIED url carrying the API
# key as a query parameter. It is here so the --json redaction has something to
# redact; without it that assertion would pass vacuously.
PROXY = "http://127.0.0.1:9696/1/download?apikey=testkey123&link=abc"

RELEASES = [
    {"title": "Movie.2012.1080p.GOOD",  "seeders": 300, "size": 3_000_000_000,
     "indexer": "The Pirate Bay", "indexerId": 1, "infoHash": "AA" * 20,
     "guid": "magnet:?xt=urn:btih:AAAA", "magnetUrl": PROXY},
    {"title": "Movie.2012.1080p.DUPE",  "seeders": 250, "size": 3_000_000_000,
     "indexer": "YTS", "indexerId": 2, "guid": "magnet:?xt=urn:btih:" + "aa" * 20},
    # publishDate matters: SECOND carries a real one, LOWSEED carries Prowlarr's
    # epoch sentinel (what it emits for indexers that publish no date). Without
    # a sentinel row in the fixture, the "not rendered as 56y" assertion passes
    # vacuously because every release reports an unknown date anyway.
    {"title": "Movie.2012.720p.SECOND", "seeders": 100, "size": 1_000_000_000,
     "indexer": "YTS",            "indexerId": 2, "infoHash": "BBBB", "guid": "magnet:?xt=urn:btih:BBBB",
     "publishDate": "2024-01-02T00:00:00Z"},
    # A genuine usenet row plus a protocol-LESS one. --protocol usenet must keep
    # the former and drop the latter: admitting unknowns defeated the flag, and
    # excluding them outright broke the default torrent filter.
    {"title": "Movie.2012.USENET", "seeders": 0, "size": 2_000_000_000,
     "indexer": "NZBGeek", "indexerId": 3, "protocol": "usenet",
     "guid": "https://example.invalid/nzb/1"},
    {"title": "Movie.2012.NOPROTO", "seeders": 42, "size": 800_000_000,
     "indexer": "YTS", "indexerId": 2, "guid": "https://example.invalid/x/2"},
    # Prowlarr's DownloadProtocol has an Unknown member that serializes as
    # "unknown". A declared value we don't recognise carries no more
    # information than a missing one, so it falls through to the same
    # infoHash/magnet inference — this row IS a torrent and must survive the
    # default filter rather than matching no filter at all. seeders 25 sorts
    # it last, so the position-pinned assertions above cannot shift.
    {"title": "Movie.2012.DECLAREDUNKNOWN", "seeders": 25, "size": 700_000_000,
     "indexer": "YTS", "indexerId": 2, "protocol": "unknown",
     "infoHash": "HHHH", "guid": "magnet:?xt=urn:btih:HHHH"},
    # NFC in the RELEASE vs NFD in the LIBRARY fixture below: macOS stores
    # folder names decomposed while indexers emit precomposed titles. seeders
    # 15 sorts it after DECLAREDUNKNOWN(25) and before NOSEED(unknown), so the
    # position-pinned assertions above cannot shift.
    {"title": "Amélie.2012.1080p.REMUX", "seeders": 15, "size": 1_200_000_000,
     "indexer": "YTS", "indexerId": 2, "infoHash": "JJJJ",
     "guid": "magnet:?xt=urn:btih:JJJJ"},
    {"title": "Movie.2012.SENTINELDATE", "seeders": 90, "size": 900_000_000,
     "indexer": "YTS",            "indexerId": 2, "infoHash": "FFFF", "guid": "magnet:?xt=urn:btih:FFFF",
     "publishDate": "1970-01-01T05:00:00Z"},
    {"title": "Movie.2012.LOWSEED",     "seeders": 1,   "size": 2_000_000_000,
     "indexer": "The Pirate Bay", "indexerId": 1, "infoHash": "CCCC", "guid": "magnet:?xt=urn:btih:CCCC"},
    # No seeders field at ALL: the field is nullable in Prowlarr and some
    # indexers never report a swarm count. Unknown must not be conflated with
    # 0, which the default --min-seeders floor would silently hide. Unknown
    # ranks below every known count, so this sorts LAST and cannot shift the
    # position-pinned assertions above. The size is 1023.998 MiB on purpose:
    # rounded for display it becomes "1024.00", which must promote to
    # "1.00 GiB" rather than print an impossible "1024.00 MiB".
    {"title": "Movie.2012.NOSEED", "size": 1_073_740_000,
     "indexer": "YTS", "indexerId": 2, "infoHash": "IIII",
     "guid": "magnet:?xt=urn:btih:IIII"},
    # Three probes in one row, seeders 30 so it sorts LAST and cannot shift
    # the position-pinned assertions above it:
    #  - no guid: ungrabbable, pins the partial-grab tally (N grabbed / M
    #    requested, non-zero exit — not a false N/N success);
    #  - size 0: Prowlarr's serialization of UNKNOWN size (ReleaseResource
    #    mapper) — --max-size must exclude it, not admit it as "0 B";
    #  - 80 wide (CJK) chars = 160 terminal cells: a len()-based pipe-width
    #    calculation truncates the XYZEND marker, cell_len keeps it.
    {"title": "Movie.2012.NOGUID." + "侏" * 80 + ".XYZEND", "seeders": 30,
     "size": 0, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "GGGG"},
    {"title": "Movie.2012.HUGE",        "seeders": 200, "size": 90_000_000_000,
     "indexer": "The Pirate Bay", "indexerId": 1, "infoHash": "DDDD", "guid": "magnet:?xt=urn:btih:DDDD"},
    # Hostile title: public trackers accept ANY title, so this is attacker
    # controlled. CSI colour + OSC-52 (clipboard write on several terminals) +
    # a bare CR, which is what would let it redraw the confirmation line the
    # user approves. Also a hostile indexer name.
    # A leaked LF could forge an extra line in the confirmation list.
    {"title": "EVIL\x1b[31m\x1b]52;c;aGVsbG8=\x07\r\n  - Trusted-looking release\x1b[0mSPOOFED", "seeders": 150,
     "size": 1_500_000_000, "indexer": "Bad\x1b[1mIndexer", "indexerId": 1,
     "infoHash": "EEEE", "guid": "magnet:?xt=urn:btih:EEEE"},
]

# Episode-shaped releases, served ONLY for a query containing "tvfixture".
# The marker lives in the QUERY, never in the titles: tokens before the SxxEyy
# marker ARE the series name, so a "tvfixture " prefix would make every title
# read as the series "tvfixture Fixture Show" and correctly match nothing.
# Kept out of RELEASES on purpose: that list is pinned by position, row count,
# dedupe tallies and "N shown" assertions throughout this file, so appending to
# it to test an unrelated feature is how those break. No existing test uses this
# query, so nothing above can see these rows.
TV_QUERY_MARKER = "tvfixture"
TV_RELEASES = [
    # On disk in the fixture library -> must flag.
    {"title": "Fixture Show S01E01 1080p WEB h264-GRP", "seeders": 300,
     "size": 1_000_000_000, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "T001", "guid": "magnet:?xt=urn:btih:T001"},
    # Same series, episode NOT on disk -> must stay unflagged. This is the row
    # that proves the match is episode-level rather than series-level.
    {"title": "Fixture Show S01E09 1080p WEB h264-GRP", "seeders": 290,
     "size": 1_000_000_000, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "T002", "guid": "magnet:?xt=urn:btih:T002"},
    # Second half of a multi-episode file ("Fixture Show - S02E01-E02.mkv").
    {"title": "Fixture Show S02E02 1080p WEB h264-GRP", "seeders": 280,
     "size": 1_000_000_000, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "T003", "guid": "magnet:?xt=urn:btih:T003"},
    # Episode file sitting directly in the series dir, with no season folder.
    {"title": "Loose Show S01E01 1080p WEB h264-GRP", "seeders": 270,
     "size": 1_000_000_000, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "T004", "guid": "magnet:?xt=urn:btih:T004"},
    # Series absent from the library entirely.
    {"title": "Absent Show S01E01 1080p WEB h264-GRP", "seeders": 260,
     "size": 1_000_000_000, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "T005", "guid": "magnet:?xt=urn:btih:T005"},
    # Near miss: a LONGER series name whose tail equals a library series. The
    # tokens before the marker must match EXACTLY, so this cannot flag.
    {"title": "The Fixture Show S01E01 1080p WEB h264-GRP", "seeders": 250,
     "size": 1_000_000_000, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "T006", "guid": "magnet:?xt=urn:btih:T006"},
    # Multi-episode release covering one owned episode (S01E01) and one that is
    # NOT on disk. Half a thing you own is not something you already have.
    {"title": "Fixture Show S01E01-E02 1080p WEB h264-GRP", "seeders": 240,
     "size": 1_000_000_000, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "T007", "guid": "magnet:?xt=urn:btih:T007"},
    # Multi-episode release matching the multi-episode FILE exactly.
    {"title": "Fixture Show S02E01-E02 1080p WEB h264-GRP", "seeders": 230,
     "size": 1_000_000_000, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "T008", "guid": "magnet:?xt=urn:btih:T008"},
    # Episode-shaped AND carrying a year that matches a film folder. The movie
    # overlay must never answer for this.
    {"title": "Fixture Show 2024 S01E09 1080p WEB h264-GRP", "seeders": 220,
     "size": 1_000_000_000, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "T009", "guid": "magnet:?xt=urn:btih:T009"},
    # Its only "match" on disk sits below the season level, in an extras dir.
    {"title": "Fixture Show S09E09 1080p WEB h264-GRP", "seeders": 210,
     "size": 1_000_000_000, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "T010", "guid": "magnet:?xt=urn:btih:T010"},
    # THREE episodes. S02E01 and S02E02 are on disk, E03 is not. The marker
    # pattern must consume the whole run so missing E03 prevents ownership.
    {"title": "Fixture Show S02E01E02E03 1080p WEB h264-GRP", "seeders": 200,
     "size": 1_000_000_000, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "T011", "guid": "magnet:?xt=urn:btih:T011"},
    # Same, written the other common way.
    {"title": "Fixture Show S02E01-E02-E03 1080p WEB h264-GRP", "seeders": 190,
     "size": 1_000_000_000, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "T012", "guid": "magnet:?xt=urn:btih:T012"},
    # Bare-number shorthand: "E01-02" means E01 AND E02. Only S01E01 is on
    # disk, so this must not flag even though the tail has no "E".
    {"title": "Fixture Show S01E01-02 1080p WEB h264-GRP", "seeders": 180,
     "size": 1_000_000_000, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "T013", "guid": "magnet:?xt=urn:btih:T013"},
    # The gap in the "S01E04E06" library file. E05 is on disk nowhere.
    {"title": "Fixture Show S01E05 1080p WEB h264-GRP", "seeders": 170,
     "size": 1_000_000_000, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "T014", "guid": "magnet:?xt=urn:btih:T014"},
    # Both ends of that gapped file ARE on disk and must still flag, so the
    # literal-indexing fix cannot be mistaken for "stop indexing enumerations".
    {"title": "Fixture Show S01E06 1080p WEB h264-GRP", "seeders": 160,
     "size": 1_000_000_000, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "T015", "guid": "magnet:?xt=urn:btih:T015"},
    # Two full markers require both episodes; the second is absent.
    {"title": "Fixture Show S01E01.S01E09 1080p WEB h264-GRP", "seeders": 150,
     "size": 1_000_000_000, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "T016", "guid": "magnet:?xt=urn:btih:T016"},
    # A partial marker cannot establish ownership: the shorthand rule rejects
    # "-02x" (a letter follows), but the release also covers E02.
    {"title": "Fixture Show S01E01-02x265-GRP", "seeders": 140,
     "size": 1_000_000_000, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "T017", "guid": "magnet:?xt=urn:btih:T017"},
    # Same class: "E0012" stops at E001 and leaves a bare "2" behind.
    {"title": "Fixture Show S01E0012 1080p WEB h264-GRP", "seeders": 130,
     "size": 1_000_000_000, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "T018", "guid": "magnet:?xt=urn:btih:T018"},
    # Sub-episode part letter. Parts A and B are different
    # content, so S01E01 on disk must not answer for either.
    {"title": "Fixture Show S01E01B 1080p WEB h264-GRP", "seeders": 120,
     "size": 1_000_000_000, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "T019", "guid": "magnet:?xt=urn:btih:T019"},
    # The other side of that rule: a letter FOLLOWED BY A DIGIT is a version or
    # codec token, not a part marker, and must still match. Without the
    # lookahead this regresses into suppressing real matches.
    {"title": "Fixture Show S01E01v2 1080p WEB h264-GRP", "seeders": 110,
     "size": 1_000_000_000, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "T020", "guid": "magnet:?xt=urn:btih:T020"},
    # Clean-marker releases aimed at the INDEX side of the same guard. The
    # library holds "Part Show - S01E01A.mkv", which must not be indexed as
    # S01E01, so this must not flag.
    {"title": "Part Show S01E01 1080p WEB h264-GRP", "seeders": 100,
     "size": 1_000_000_000, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "T021", "guid": "magnet:?xt=urn:btih:T021"},
    # The library holds "Ver Show - S01E01v2.mkv", a complete marker, so this
    # MUST flag — the index-side guard must not swallow version tokens.
    {"title": "Ver Show S01E01 1080p WEB h264-GRP", "seeders": 90,
     "size": 1_000_000_000, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "T022", "guid": "magnet:?xt=urn:btih:T022"},
]

# A title wider than the pipe budget (which caps at UI.MAX_PIPE_WIDTH = 500
# cells): truncation is then unavoidable, and HOW it truncates is the check.
# Both ends carry markers — middle-ellipsis keeps HEAD and TAILMARK, an
# end-ellipsis silently drops TAILMARK. Served only for its own query marker.
LONG_QUERY_MARKER = "longtail"
LONGTAIL_RELEASES = [
    {"title": "HEAD." + "x" * 580 + ".TAILMARK", "seeders": 99,
     "size": 1_000_000, "indexer": "YTS", "indexerId": 2,
     "infoHash": "LLLL", "guid": "magnet:?xt=urn:btih:LLLL"},
]

# Served only for "qualityfixture", so the movie fixture's positions stay put.
# Same dispatch as the TV and long-tail markers above.
QUALITY_QUERY_MARKER = "qualityfixture"
_GIB = 1024**3
QUALITY_RELEASES = [
    # A small YTS encode must lose to a normal-sized BluRay with fewer seeders.
    {"title": "Ranked.2012.1080p.BluRay.x264-MBLU", "seeders": 40,
     "size": 8 * _GIB, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "QBLU", "guid": "magnet:?xt=urn:btih:QBLU"},
    {"title": "Ranked.2012.1080p.WEB-DL.x264-YTS-MYTS", "seeders": 900,
     "size": 3 * _GIB, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "QYTS", "guid": "magnet:?xt=urn:btih:QYTS"},
    # A 1080p episode under 2 GiB is a normal episode, not an implausible movie.
    {"title": "Ranked.S01E01.1080p.WEB-DL.x264-MEP", "seeders": 20,
     "size": int(1.2 * _GIB), "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "QEP", "guid": "magnet:?xt=urn:btih:QEP"},
    # A 1.2 GiB 1080p movie is not. It ranks below the episode and the BluRay.
    {"title": "Ranked.2012.1080p.REMUX.x264-MTINY", "seeders": 80,
     "size": int(1.2 * _GIB), "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "QTINY", "guid": "magnet:?xt=urn:btih:QTINY"},
    # DV with an HDR base layer beats profile 5, which has no HDR10 fallback.
    {"title": "Ranked.2012.2160p.BluRay.REMUX.DV.HDR.HEVC-MDVH", "seeders": 15,
     "size": 40 * _GIB, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "QDV", "guid": "magnet:?xt=urn:btih:QDV"},
    {"title": "Ranked.2012.2160p.BluRay.REMUX.DV.P5.HDR.HEVC-MP5", "seeders": 400,
     "size": 40 * _GIB, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "QP5", "guid": "magnet:?xt=urn:btih:QP5"},
    # An AI upscale loses to every genuine 2160p release, so its better
    # labels and swarm must not make it the --grab-top winner.
    {"title": "Ranked.2012.2160p.BluRay.REMUX.DV.HDR.HEVC.TrueHD.Atmos.AI.Upscale-MUPS",
     "seeders": 950, "size": 40 * _GIB, "indexer": "The Pirate Bay",
     "indexerId": 1, "infoHash": "QUPS", "guid": "magnet:?xt=urn:btih:QUPS"},
    # A film whose name says Upscaled is not an upscale.
    {"title": "Upscaled.2012.2160p.BluRay.REMUX.DV.HDR.HEVC-MNAME", "seeders": 5,
     "size": 40 * _GIB, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "QNAME", "guid": "magnet:?xt=urn:btih:QNAME"},
    # XviD loses to H.264 at the same resolution.
    {"title": "Ranked.2012.720p.BluRay.H.264-MH264", "seeders": 12,
     "size": 4 * _GIB, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "QH264", "guid": "magnet:?xt=urn:btih:QH264"},
    {"title": "Ranked.2012.720p.BluRay.XviD-MXVID", "seeders": 500,
     "size": 4 * _GIB, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "QXVID", "guid": "magnet:?xt=urn:btih:QXVID"},
    # A screener ranks last, even with the most seeders and a 1080p tag.
    {"title": "Ranked.2012.1080p.DVDScr.x264-MSCR", "seeders": 2000,
     "size": 8 * _GIB, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "QSCR", "guid": "magnet:?xt=urn:btih:QSCR"},
]

# Served for queries naming the fictional shows below, so the movie fixture's
# positions stay put. The suspects carry 2160p, so they would rank first if
# they were not withheld; the clean rows are 1080p and 720p.
SUSPECT_QUERY_MARKERS = ("VisionQuest", "Outage Show", "Mismatch Show")
SUSPECT_RELEASES = [
    # Archive token AND unaired: two reasons, the archive one reported.
    {"title": "VisionQuest S01E05 Firewall 2160p WEB iso", "seeders": 5000,
     "size": 4 * _GIB, "indexer": "Torrent Downloads", "indexerId": 1,
     "infoHash": "VQ01", "guid": "magnet:?xt=urn:btih:VQ01"},
    {"title": "VisionQuest S01E05 Firewall 2160p WEB 7z", "seeders": 4000,
     "size": 4 * _GIB, "indexer": "Torrent Downloads", "indexerId": 1,
     "infoHash": "VQ02", "guid": "magnet:?xt=urn:btih:VQ02"},
    # No archive token: only the air date catches it.
    {"title": "VisionQuest S01E05 Firewall 2160p WEB-DL CAKES", "seeders": 300,
     "size": 4 * _GIB, "indexer": "LimeTorrents", "indexerId": 1,
     "infoHash": "VQ03", "guid": "magnet:?xt=urn:btih:VQ03"},
    # Aired, dateless, unknown to TVmaze, and a season pack: all clean.
    {"title": "VisionQuest S01E04 Rewind 1080p WEB-DL h264-GRP", "seeders": 200,
     "size": _GIB, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "VQ04", "guid": "magnet:?xt=urn:btih:VQ04"},
    {"title": "VisionQuest S01E06 720p WEB h264-GRP", "seeders": 190,
     "size": _GIB, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "VQ06", "guid": "magnet:?xt=urn:btih:VQ06"},
    {"title": "VisionQuest S01E09 720p WEB h264-GRP", "seeders": 180,
     "size": _GIB, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "VQ09", "guid": "magnet:?xt=urn:btih:VQ09"},
    {"title": "VisionQuest S01 720p WEB h264-GRP", "seeders": 170,
     "size": 8 * _GIB, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "VQPK", "guid": "magnet:?xt=urn:btih:VQPK"},
    # "zip" inside a word is not an archive token.
    {"title": "Unzipped.2012.720p.BluRay.x264-GRP", "seeders": 160,
     "size": _GIB, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "VQUZ", "guid": "magnet:?xt=urn:btih:VQUZ"},
    # The other shows' rows: an unaired episode by each show's schedule.
    {"title": "Outage Show S01E05 1080p WEB-GRP", "seeders": 150,
     "size": _GIB, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "OS05", "guid": "magnet:?xt=urn:btih:OS05"},
    {"title": "Mismatch Show S01E05 1080p WEB-GRP", "seeders": 140,
     "size": _GIB, "indexer": "The Pirate Bay", "indexerId": 1,
     "infoHash": "MS05", "guid": "magnet:?xt=urn:btih:MS05"},
]
# The fake TVmaze, under /tvmaze/. Dates far from any real today keep the
# black-box CLI deterministic without injecting a clock.
TVMAZE_PATH = "/tvmaze/singlesearch/shows"
FUTURE, PAST = "2999-10-27", "2000-01-04"
TVMAZE_SHOWS = {
    "VisionQuest": {"name": "VisionQuest", "_embedded": {"episodes": [
        {"season": 1, "number": 4, "airdate": PAST},
        {"season": 1, "number": 5, "airdate": FUTURE},
        {"season": 1, "number": 6, "airdate": ""},
    ]}},
    # TVmaze's best match for a name can be another show: never trusted.
    "Mismatch Show": {"name": "Mismatch Show Revisited", "_embedded": {
        "episodes": [{"season": 1, "number": 5, "airdate": FUTURE}]}},
}

ENDPOINT = "/api/v1/search"
INDEXER_ENDPOINT = "/api/v1/indexer"
INDEXERS = [
    {"id": 1, "name": "The Pirate Bay", "enable": True, "protocol": "torrent"},
    {"id": 2, "name": "YTS", "enable": True, "protocol": "torrent"},
    {"id": 3, "name": "NZBGeek", "enable": True, "protocol": "usenet"},
    # Disabled: a search without --indexer must never fan out to it.
    {"id": 4, "name": "Dormant", "enable": False, "protocol": "torrent"},
]
ENABLED_IDS = [str(i["id"]) for i in INDEXERS if i["enable"]]

# Per-indexer failure fixtures, keyed by query. "partialfail" breaks YTS only;
# "allfail" breaks every enabled indexer, each a different way.
PARTIAL_FAIL_QUERY = "partialfail"
ALL_FAIL_QUERY = "allfail"
# Every enabled indexer's request must be in flight at once to pass this
# barrier; a sequential client times one request out and gets a 500.
CONCURRENT_QUERY = "concurrentfixture"
BARRIER = threading.Barrier(len(ENABLED_IDS), timeout=5)
LOG_LOCK = threading.Lock()


class H(BaseHTTPRequestHandler):
    def _log(self, kind, detail):
        with LOG_LOCK, open(LOG, "a") as f:
            f.write(f"{kind}\t{self.headers.get('X-Api-Key','')}\t{detail}\n")

    def _send(self, code, body):
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def _404(self, kind):
        # Serve only ENDPOINT so a wrong request path fails visibly.
        self._log(f"{kind}-BADPATH", self.path)
        self.send_response(404)
        self.send_header("Content-Length", "2")
        self.end_headers()
        self.wfile.write(b"{}")

    def do_GET(self):
        path, _, query = self.path.partition("?")
        wide = path.startswith("/wide/")
        if wide:
            path = path.removeprefix("/wide")
        mixed_intake = path.startswith("/intake/")
        path = path.removeprefix("/intake") if mixed_intake else path
        # /api/v1/indexer — some clients resolve an --indexer name server-side
        # before searching, which is stricter than filtering client-side because
        # a typo fails loudly. Without this endpoint that path is untestable and
        # its assertion fails for a fixture reason rather than a real one.
        if path == INDEXER_ENDPOINT:
            self._log("GETINDEXERS", path)
            rows = [*INDEXERS, {"name": "fixture-private-indexer"}] if mixed_intake else INDEXERS
            if wide:
                rows = [dict(INDEXERS[0], id=2**128 + 1)]
            body = json.dumps(rows).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if path == TVMAZE_PATH:
            # The key column must stay empty: TVmaze gets no credentials.
            params = parse_qs(query)
            show = params.get("q", [""])[0]
            self._log("TVMAZE", f"q={show}|embed={params.get('embed', [''])[0]}")
            if show == "Outage Show":
                return self._send(500, b"{}")
            if show not in TVMAZE_SHOWS:
                return self._send(404, b"{}")
            return self._send(200, json.dumps(TVMAZE_SHOWS[show]).encode())
        if path != ENDPOINT:
            return self._404("GET")
        # Log parsed parameter names, sorted. Exact key sets distinguish
        # `query` from `notquery`; raw-path substring greps cannot.
        # keep_blank_values, or --browse becomes untestable: it sends an empty
        # `query=`, and parse_qs DROPS blank values by default — the key would
        # vanish from both logs below and the assertions would be asserting a
        # fixture artifact ("browse omits query") rather than what the script
        # really sent ("browse sends query=").
        parsed = parse_qs(query, keep_blank_values=True)
        keys = ",".join(sorted(parsed.keys()))
        self._log("GETKEYS", keys)
        # Canonical name=value string checks exact values as well as keys;
        # a substring match would accept "query=movie-wrong".
        canon = "&".join(f"{k}={v[0]}" for k, v in sorted(parsed.items()))
        self._log("GETQS", canon)
        self._log("GET", self.path)
        wanted = parsed.get("query", [""])[0]
        if wanted.startswith("private-error-"):
            mode = wanted.removeprefix("private-error-")
            secret_url = "https://tracker.invalid/FAKE_PATH_SECRET?passkey=FAKE_TRACKER_SECRET"
            body = json.dumps({"message": secret_url}).encode()
            self.send_response({"http": 500, "json": 200, "redirect": 302}[mode])
            if mode == "json":
                body = secret_url.encode()
            if mode == "redirect":
                # A client that accidentally follows redirects must still
                # contact only this fixture, never resolve the decoy hostname.
                self.send_header("Location", secret_url.replace(
                    "https://tracker.invalid", f"http://127.0.0.1:{self.server.server_port}", 1))
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        # Prowlarr restricts a search to indexerIds; the fan-out sends one each.
        ids = parsed.get("indexerIds")
        if wanted == "Example Movie":
            rows = [dict(RELEASES[0], protocol="torrent"), None] if ids == ["1"] else []
            return self._send(200, json.dumps(rows).encode())
        if wanted == PARTIAL_FAIL_QUERY and ids == ["2"]:
            return self._send(500, b'{"message": "FAKE_TRACKER_SECRET"}')
        if wanted == ALL_FAIL_QUERY:
            if ids == ["1"]:
                return self._send(500, b'{"message": "FAKE_TRACKER_SECRET"}')
            return self._send(200, b"FAKE_TRACKER_SECRET not json")
        if wanted == CONCURRENT_QUERY:
            try:
                BARRIER.wait()
            except threading.BrokenBarrierError:
                return self._send(500, b"{}")
        if wanted == "mixed-intake" and ids == ["1"]:
            # This reply deliberately bypasses the fixture's indexer filtering.
            sensitive_target = dict(RELEASES[0], guid="fixture-private-untitled-guid")
            missing_title = {key: value for key, value in sensitive_target.items() if key != "title"}
            return self._send(200, json.dumps([
                dict(sensitive_target, title="Wrong indexer", indexerId=2),
                missing_title, dict(sensitive_target, title=" \t "),
                dict(sensitive_target, title="\x00\x1b"), dict(sensitive_target, title=12), None,
                dict(RELEASES[0], title="Named without GUID", guid=None, infoHash="NO-GUID"),
                dict(RELEASES[0], title="Fictional " + "long " * 104 + "full-title-marker",
                     guid="https://tracker.invalid/download?passkey=fixture-named-target",
                     seeders="unknown"),
                dict(RELEASES[0], title="Beyond displayed cap", infoHash="BEYOND"),
            ]).encode())
        if wanted in {"wide-grab", "huge-total", "radix-seed-floor"}:
            if ids != [str(2**128 + 1)]:
                return self._send(200, b"[]")
            # A large indexer ID alone must not prevent an unattended grab.
            rows = [dict(title="Wide ID", seeders=8, size=1 << 30, indexerId=2**128 + 1,
                         protocol="torrent", guid="wide-id")]
            if wanted == "radix-seed-floor":
                rows = [dict(rows[0], title="Usenet fixture", protocol="usenet")]
            if wanted == "huge-total":
                # Each row fits the oracle's formatter; the total does not.
                rows = [dict(rows[0], title=f"Part {i}", guid=f"part-{i}", size=10**29)
                        for i in (1, 2)]
            return self._send(200, json.dumps(rows).encode())
        if wanted == "wide-numbers":
            if ids != [str(2**128 + 1)]:
                return self._send(200, b"[]")
            rows = [
                dict(title="Smaller", seeders=2**128 + 2, size=10**40, indexerId=2**128 + 1),
                dict(title="Larger", seeders=2**128 + 1, size=10**40 + 1, indexerId=2**128 + 1),
                dict(title="Floating", seeders=5.0, size=5.0, indexerId=5.0),
            ]
            for row in rows:
                row.update(protocol="torrent", guid=row["title"])
            return self._send(200, json.dumps(rows).encode())
        if wanted == "usable-duplicate":
            body = json.dumps([
                dict(RELEASES[0], title="Unusable", seeders=100, guid=None),
                dict(RELEASES[2], title="Distinct", seeders=50),
                dict(RELEASES[0], title="Usable", seeders=10),
            ]).encode()
        elif wanted in {"shared-target", "shared-target-failure", "shared-target-lost"}:
            guid = f"{wanted}-guid"
            body = json.dumps([
                dict(RELEASES[0], title="Film A", protocol="torrent", seeders=90,
                     guid=guid, infoHash="AAAA"),
                dict(RELEASES[0], title="Film B", protocol="torrent", seeders=80,
                     guid=guid, infoHash=None),
                dict(RELEASES[0], title="Film C", protocol="torrent", seeders=70,
                     guid=guid, infoHash="CCCC", indexerId=2),
            ]).encode()
        elif wanted == "subtitlefixture":
            body = json.dumps([
                dict(RELEASES[0], title=f"The.Matrix.1999.{tag}.1080p-GRP",
                     infoHash=tag, guid=f"magnet:?xt=urn:btih:{tag}")
                for tag in ("VOSTFR", "SUBFRENCH", "NORDIC.Subs", "ITA.Subs",
                            "ENG.SUB.ITA", "SUB.ITA", "ENG.VOSTFR", "VOSE.Spanish")
            ]).encode()
        elif wanted == "resolutionfixture":
            body = json.dumps([
                dict(RELEASES[0], title=title, seeders=seeders,
                     infoHash=key, guid=f"magnet:?xt=urn:btih:{key}")
                for title, key, seeders in (
                    ("Fixture untagged", "RUNKNOWN", 999),
                    ("Fixture 2160p", "R2160", 500),
                    ("Fixture 1080p", "R1080", 10),
                    ("Fixture 720p", "R720", 5),
                )
            ]).encode()
        elif wanted == "kindfixture":
            body = json.dumps([
                dict(RELEASES[0], title=title, infoHash=key, guid=f"magnet:?xt=urn:btih:{key}")
                for title, key in (
                    ("Fixture S01E05 2160p", "KEP"),
                    ("Fixture S01-S03 1080p", "KPACK"),
                    ("Fixture Special 720p", "KUNKNOWN"),
                    ("Fixture S01E01-E07 720p", "KRUN"),
                )
            ]).encode()
        elif wanted == "languagefixture":
            body = json.dumps([
                dict(RELEASES[0], title=title, infoHash=key, guid=f"magnet:?xt=urn:btih:{key}")
                for title, key in (
                    ("Fixture.2024.2160p.ITA.Audio.Sub.ITA.ENG-GRP", "LANGHI"),
                    ("Fixture 2024 1080p ITA ENG-GRP", "LANGEN"),
                    ("Fixture 2024 720p MULTi-GRP", "LANGMULTI"),
                    ("Fixture 2024 720p DUAL-GRP", "LANGDUAL"),
                    ("Fixture 2024 720p-GRP", "LANGNONE"),
                )
            ]).encode()
        elif LONG_QUERY_MARKER in wanted:
            body = json.dumps(LONGTAIL_RELEASES).encode()
        elif QUALITY_QUERY_MARKER in wanted:
            body = json.dumps(QUALITY_RELEASES).encode()
        elif TV_QUERY_MARKER in wanted:
            body = json.dumps(TV_RELEASES).encode()
        elif any(marker in wanted for marker in SUSPECT_QUERY_MARKERS):
            body = json.dumps(SUSPECT_RELEASES).encode()
        else:
            body = json.dumps(RELEASES).encode()
        if ids is not None:
            body = json.dumps(
                [r for r in json.loads(body) if str(r.get("indexerId")) in ids]
            ).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        if self.path.partition("?")[0] not in {ENDPOINT, f"/intake{ENDPOINT}", f"/wide{ENDPOINT}"}:
            return self._404("POST")
        n = int(self.headers.get("Content-Length") or 0)
        payload = self.rfile.read(n).decode()
        # Log exact JSON keys and authentication; substring greps cannot
        # distinguish "guid" from "notguid".
        try:
            keys = ",".join(sorted(json.loads(payload).keys()))
        except ValueError:
            keys = "UNPARSEABLE"
        auth = "AUTH" if self.headers.get("X-Api-Key") else "NOAUTH"
        self._log("POSTKEYS", f"{keys}\t{auth}")
        # Exact values. "indexerId": 10 satisfies a grep for "indexerId": 1,
        # and a corrupted guid suffix satisfies a grep for its prefix.
        body = {}
        try:
            body = json.loads(payload)
            self._log("POSTVAL", f"guid={body.get('guid')}|indexerId={body.get('indexerId')}")
        except ValueError:
            self._log("POSTVAL", "UNPARSEABLE")
        self._log("POST", payload)
        # "" -> 200 (success), "404" -> 404 (expired search cache),
        # anything else -> 400 (rejected grab).
        mode = os.environ.get("FAKE_GRAB_FAIL", "")
        code = 200 if not mode else (404 if mode == "404" else 400)
        if body == {"guid": "shared-target-failure-guid", "indexerId": 1}:
            code = 500
        if body == {"guid": "shared-target-lost-guid", "indexerId": 1}:
            # The server saw the POST, but the client sees EOF before a reply.
            self.close_connection = True
            return
        self.send_response(code)
        self.send_header("Content-Length", "2")
        self.end_headers()
        self.wfile.write(b"{}")

    def log_message(self, *a):  # silence stderr access logging
        pass

def no_reverse_dns(*args):
    # getfqdn swallows OSError; fail rather than hide any lookup by the fixture.
    raise RuntimeError("loopback fixture attempted reverse DNS")


if __name__ == "__main__":
    # HTTPServer.server_bind uses getfqdn before listen(); never reverse-resolve.
    with mock.patch("socket.gethostbyaddr", no_reverse_dns), mock.patch("socket.getfqdn", lambda name="": name):
        with ThreadingHTTPServer(("127.0.0.1", 0), H) as server:
            print(server.server_port, flush=True)
            server.serve_forever()
