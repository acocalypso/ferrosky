# SPDX-License-Identifier: MPL-2.0
# Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
"""Releases for the update test: feed.py <packages> <version>... writes one feed per version,
feed.py serve <packages> offers them on port 8099 like GitHub does.

Files in /tmp change the behaviour: `latest` names the latest version, `cut` ends a package in the
middle, `bad` changes one byte of it, `slow` sends it slowly."""

import hashlib
import http.server
import json
import pathlib
import sys
import time

ADDRESS = "http://127.0.0.1:8099"
FEED = "ferrosky-release.json"


def write(folder, versions):
    for version in versions:
        names = {f"ferrosky_{version}_amd64.deb": "deb", f"ferrosky-{version}-1-x86_64.pkg.tar.zst": "pacman"}
        packages = []
        for name, kind in names.items():
            data = (folder / name).read_bytes()
            packages.append({
                "component": "ferrosky", "os": "linux", "arch": "x86_64", "format": kind, "name": name,
                "url": f"{ADDRESS}/download/v{version}/{name}",
                "size": len(data), "sha256": hashlib.sha256(data).hexdigest(),
            })
        feed = {
            "schemaVersion": 1, "version": version, "published": "2026-12-23T00:00:00Z",
            "changes": [{"version": version, "notes": "- test"}], "packages": packages,
        }
        target = folder / f"v{version}"
        target.mkdir(exist_ok=True)
        (target / FEED).write_text(json.dumps(feed))


class Releases(http.server.BaseHTTPRequestHandler):
    folder = pathlib.Path()

    def do_GET(self):
        flag = lambda name: pathlib.Path("/tmp", name).exists()
        name = self.path.rsplit("/", 1)[-1]
        version = self.path.split("/")[-2].removeprefix("v")
        if self.path.startswith("/latest/"):
            version = pathlib.Path("/tmp/latest").read_text().strip()
        feed = name.startswith(FEED)
        file = self.folder / f"v{version}" / name if feed else self.folder / name
        if not file.is_file():
            self.send_error(404)
            return
        data = file.read_bytes()
        self.send_response(200)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        if not feed and flag("bad"):
            data = data[:-1] + bytes([data[-1] ^ 1])
        if not feed and flag("cut"):
            data = data[: len(data) // 2]
        for start in range(0, len(data), 1 << 20):
            self.wfile.write(data[start : start + (1 << 20)])
            if not feed and flag("slow"):
                time.sleep(1)


if __name__ == "__main__":
    if sys.argv[1] == "serve":
        Releases.folder = pathlib.Path(sys.argv[2])
        http.server.ThreadingHTTPServer(("127.0.0.1", 8099), Releases).serve_forever()
    write(pathlib.Path(sys.argv[1]), sys.argv[2:])
