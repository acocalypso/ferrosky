# SPDX-License-Identifier: MPL-2.0
# Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
"""Build the plate-solving reference set in testdata/solve/.

For each field this queries Gaia DR3 through the ESA Gaia archive TAP service, propagates the
stars from epoch J2016.0 to J2000.0 with their proper motions and writes a compact star list
plus the exact TAN WCS (the truth) that the Rust test uses to render a 16-bit FITS frame at
test time. Run from the repository root:

    python tools/solve-fixtures/generate.py

Only the Python standard library is required. The output is deterministic for a given Gaia
release; the query order is by G magnitude.
"""

import csv
import io
import json
import math
import os
import sys
import urllib.parse
import urllib.request

# The ESA archive first, then the ARI Heidelberg mirror of the same Gaia DR3 table.
TAPS = [
    "https://gea.esac.esa.int/tap-server/tap/sync",
    "https://gaia.ari.uni-heidelberg.de/tap/sync",
]
OUT = os.path.join("testdata", "solve")
MAX_STARS = 1500
EPOCH_SHIFT_YR = 2000.0 - 2016.0

# name, ra, dec, scale arcsec/px, width, height, rotation deg, mirrored, fwhm px, G limit
FIELDS = [
    ("m31", 10.684, 41.269, 1.20, 1600, 1200, 0.0, False, 2.8, 17.0),
    ("ra-wrap-north", 359.92, 20.0, 2.00, 1600, 1200, 37.0, False, 3.0, 17.0),
    ("ncp", 45.0, 86.5, 1.50, 1500, 1000, 120.0, False, 2.6, 17.0),
    ("scp", 200.0, -85.0, 2.50, 1400, 1100, 250.0, False, 3.2, 17.0),
    ("cygnus", 305.0, 40.0, 0.90, 1280, 960, 10.0, False, 2.4, 16.0),
    ("anticenter", 90.0, 22.0, 1.40, 1600, 1100, 300.0, True, 2.7, 16.5),
    ("coma-ngp", 190.0, 27.0, 3.00, 2000, 1500, 65.0, False, 2.5, 17.5),
    ("hydra", 150.0, -30.0, 1.80, 1800, 1200, 300.0, True, 3.0, 17.0),
    ("reticulum", 60.0, -60.0, 2.20, 1600, 1200, 180.0, False, 2.9, 17.0),
    ("bulge", 270.0, -25.0, 0.80, 1000, 800, 45.0, False, 2.3, 15.5),
    ("monoceros", 120.0, 5.0, 1.40, 1600, 1200, 90.0, False, 2.8, 16.5),
    ("ursa-major", 220.0, 55.0, 2.80, 1800, 1300, 15.0, False, 2.6, 17.5),
    ("ra-wrap-south", 0.20, -5.0, 1.00, 1400, 1000, 200.0, False, 3.4, 19.0),
    ("grus", 330.0, -45.0, 1.60, 1600, 1200, 15.0, True, 3.1, 17.0),
    ("canis-major", 100.0, -20.0, 1.10, 1500, 1100, 135.0, False, 2.7, 16.5),
    ("hercules", 250.0, 10.0, 2.40, 2000, 1400, 200.0, False, 3.6, 17.0),
    ("cassiopeia", 30.0, 60.0, 0.95, 1300, 1000, 270.0, False, 2.5, 16.0),
    ("draco", 170.0, 70.0, 2.00, 1600, 1200, 330.0, False, 2.8, 17.0),
    ("lyra", 280.0, 35.0, 1.30, 1600, 1200, 75.0, True, 2.9, 16.5),
    ("sculptor", 15.0, -35.0, 2.60, 2400, 1600, 225.0, False, 3.0, 17.5),
]


def query(ra, dec, radius, g_limit):
    # Sorting on the server is slow on some mirrors; sort and cap locally instead.
    adql = (
        "SELECT ra, dec, pmra, pmdec, phot_g_mean_mag FROM gaiadr3.gaia_source "
        "WHERE 1=CONTAINS(POINT('ICRS',ra,dec), CIRCLE('ICRS',{ra},{dec},{r})) "
        "AND phot_g_mean_mag < {g}"
    ).format(ra=ra, dec=dec, r=radius, g=g_limit)
    body = urllib.parse.urlencode(
        {"REQUEST": "doQuery", "LANG": "ADQL", "FORMAT": "csv", "QUERY": adql}
    ).encode()
    for tap in TAPS:
        request = urllib.request.Request(tap, data=body, headers={"User-Agent": "solve-fixtures"})
        try:
            with urllib.request.urlopen(request, timeout=900) as response:
                rows = list(csv.DictReader(io.StringIO(response.read().decode())))
        except OSError as error:
            print(f"{tap}: {error}", file=sys.stderr)
            continue
        if rows and "dec" in rows[0]:
            rows.sort(key=lambda row: float(row["phot_g_mean_mag"]))
            return rows[:MAX_STARS]
        print(f"{tap}: unexpected response", file=sys.stderr)
    raise RuntimeError("no Gaia TAP service answered")


def number(value):
    try:
        result = float(value)
    except (TypeError, ValueError):
        return 0.0
    return result if math.isfinite(result) else 0.0


def main():
    """Regenerate all fields, or only the fields named on the command line."""
    os.makedirs(os.path.join(OUT, "stars"), exist_ok=True)
    only = set(sys.argv[1:])
    index_path = os.path.join(OUT, "fields.json")
    previous = {}
    if only and os.path.exists(index_path):
        with open(index_path) as file:
            previous = {field["name"]: field for field in json.load(file)["fields"]}
    fields = []
    for index, (name, ra, dec, scale, width, height, rotation, mirrored, fwhm, g_limit) in enumerate(
        FIELDS
    ):
        if only and name not in only:
            fields.append(previous[name])
            continue
        half_diagonal = math.hypot(width, height) / 2 * scale / 3600
        rows = query(ra, dec, round(half_diagonal * 1.02, 5), g_limit)
        stars = []
        cos_dec = math.cos(math.radians(dec))
        for row in rows:
            star_dec = float(row["dec"])
            pm_ra = number(row["pmra"]) / 3.6e6  # mas/yr (includes cos dec) to deg/yr
            pm_dec = number(row["pmdec"]) / 3.6e6
            cos_star = max(math.cos(math.radians(star_dec)), 1e-6)
            stars.append(
                (
                    (float(row["ra"]) + pm_ra / cos_star * EPOCH_SHIFT_YR) % 360.0,
                    star_dec + pm_dec * EPOCH_SHIFT_YR,
                    float(row["phot_g_mean_mag"]),
                )
            )
        path = os.path.join("stars", f"{index + 1:02}-{name}.csv")
        with open(os.path.join(OUT, path), "w", newline="\n") as file:
            file.write("ra,dec,g\n")
            for star_ra, star_dec, g in stars:
                file.write(f"{star_ra:.7f},{star_dec:.7f},{g:.2f}\n")
        theta = math.radians(rotation)
        s = scale / 3600
        parity = -1.0 if mirrored else 1.0
        cd = [
            [-s * math.cos(theta) * parity, s * math.sin(theta)],
            [s * math.sin(theta) * parity, s * math.cos(theta)],
        ]
        fields.append(
            {
                "name": name,
                "stars": path.replace("\\", "/"),
                "starCount": len(stars),
                "width": width,
                "height": height,
                "crval": [ra, dec],
                "crpix": [(width + 1) / 2, (height + 1) / 2],
                "cd": cd,
                "scaleArcsecPerPx": scale,
                "rotationDeg": rotation,
                "mirrored": mirrored,
                "fwhmPx": fwhm,
                "gLimit": g_limit,
                "seed": index + 1,
            }
        )
        print(f"{name}: {len(stars)} stars", file=sys.stderr)
    with open(os.path.join(OUT, "fields.json"), "w", newline="\n") as file:
        json.dump(
            {
                "source": "Gaia DR3 (gaiadr3.gaia_source) via the ESA Gaia archive TAP service "
                "or its ARI Heidelberg mirror",
                "epoch": "J2000.0 (propagated from J2016.0 with Gaia proper motions)",
                "projection": "TAN; CRPIX at the image center; FITS pixel coordinates are 1-based",
                "fields": fields,
            },
            file,
            indent=2,
        )
        file.write("\n")


if __name__ == "__main__":
    main()
