"""Run the installed trova against a disposable, loopback-only catalog."""

import argparse
import json
import os
import shutil
import subprocess
import sys
from datetime import datetime, timedelta, timezone
from http.server import BaseHTTPRequestHandler
from pathlib import Path
from socketserver import ThreadingTCPServer
from tempfile import TemporaryDirectory
from threading import Thread
from urllib.parse import parse_qs, urlsplit

INDEXER = {"id": 1, "name": "Local Demo", "enable": True}
# Fictional releases, deliberately including versions that fold together.
CATALOG = [
    ("Polar.Seas.2024.2160p.BluRay.DDP5.1.HEVC-PINE", 100, 10, 18),
    ("Polar.Seas.2024.1080p.WEB-DL.DDP5.1.HEVC-OAK", 70, 4, 24),
    ("Polar.Winds.2022.2160p.BluRay.DDP5.1.HEVC-PINE", 98, 8, 36),
    ("Polar.Winds.2022.1080p.BluRay.DDP5.1.HEVC-FJORD", 60, 5, 42),
    ("Polar.Light.2025.2160p.WEB-DL.DDP5.1.HEVC-PINE", 99, 9, 27),
    ("Polar.Voyage.2023.2160p.WEB-DL.DDP5.1.HEVC-PINE", 97, 7, 45),
    ("Polar.Coast.2024.1080p.BluRay.DDP5.1.HEVC-FJORD", 96, 5, 54),
    ("Polar.Nights.2025.1080p.WEB-DL.DDP5.1.HEVC-PINE", 95, 3, 63),
    ("Polar.Peaks.2021.1080p.WEB-DL.DDP5.1.HEVC-PINE", 94, 2, 72),
    ("Polar.Spring.2023.720p.WEB-DL.DDP5.1.HEVC-ICE", 93, 2, 81),
    ("Polar.Star.2020.720p.WEB-DL.DDP5.1.HEVC-ICE", 92, 1, 90),
    ("Polar.Tides.2025.720p.WEB-DL.DDP5.1.HEVC-ICE", 91, 1, 99),
]


def search(query):
    now = datetime.now(timezone.utc)
    return [
        {
            "title": title,
            "guid": f"demo-{i}",
            "indexerId": 1,
            "indexer": INDEXER["name"],
            "protocol": "torrent",
            "seeders": seeds,
            "leechers": i + 1,
            "size": gib << 30,
            "publishDate": (now - timedelta(hours=hours)).isoformat(),
        }
        for i, (title, seeds, gib, hours) in enumerate(CATALOG)
        if all(word in title.lower() for word in query.lower().split())
    ]


class Demo(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass  # Neither display nor store queries.

    def do_GET(self):
        url = urlsplit(self.path)
        if url.path == "/api/v1/indexer":
            rows = [INDEXER]
        elif url.path == "/api/v1/search":
            rows = search(parse_qs(url.query).get("query", [""])[0])
        else:
            return self.send_error(404)
        body = json.dumps(rows).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        # Acknowledge simulated grabs locally. There is no upstream or client.
        if self.path != "/api/v1/search":
            return self.send_error(404)
        length = self.headers.get("Content-Length", "")
        if not length.isdecimal() or len(length) > 3:
            return self.send_error(400)
        self.rfile.read(int(length))
        self.send_response(204)
        self.end_headers()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--bin", default="trova", help="trova executable (default: in PATH)"
    )
    args = parser.parse_args()
    binary = shutil.which(args.bin)
    if not binary:
        parser.error("install trova first or pass --bin /path/to/trova")
    mode = "--tui" if sys.stdin.isatty() and sys.stdout.isatty() else "--list-only"
    # Unlike HTTPServer, TCPServer does not reverse-resolve the bind address.
    with (
        TemporaryDirectory(prefix="trova-demo-") as home,
        ThreadingTCPServer(("127.0.0.1", 0), Demo) as server,
    ):
        server.daemon_threads = True
        Thread(target=server.serve_forever, daemon=True).start()
        env = {
            k: os.environ[k] for k in ("TERM", "LANG", "NO_COLOR") if k in os.environ
        }
        env.update(
            HOME=home,
            XDG_CONFIG_HOME=home,
            XDG_STATE_HOME=home,
            PROWLARR_URL=f"http://127.0.0.1:{server.server_address[1]}",
            PROWLARR_API_KEY="demo",
        )
        print(
            "Local demo: fictional listings and simulated grabs only.", file=sys.stderr
        )
        try:
            with subprocess.Popen(
                [Path(binary).absolute(), mode, "Polar"], cwd=home, env=env
            ) as app:
                try:
                    return app.wait()
                except KeyboardInterrupt:
                    # The same terminal interrupt reaches trova. Let it restore the display.
                    return app.wait()
        finally:
            server.shutdown()


if __name__ == "__main__":
    sys.exit(main())
