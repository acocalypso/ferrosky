#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
# Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
"""Reference values for the S1 scheduler sky tests, computed with astropy.

Provenance: astropy 8.0.3 / pyerfa (built-in ERFA moon98 and solar ephemerides), geometric
altitudes without refraction, UT1-UTC taken as 0 (IERS auto download off). Run:

    python tools/scheduler-reference/reference.py > crates/scheduler/tests/fixtures/reference_night.json

Only the JSON output is committed. Nothing here is copied from the Target Scheduler plugin;
the observing night is the local-mean-noon window used by `ferrosky_astrometry::night`.
"""
import json
import warnings
import math
import sys

import astropy
import numpy as np
from astropy import units as u
from astropy.coordinates import (
    AltAz,
    EarthLocation,
    SkyCoord,
    get_body,
    get_sun,
)
from astropy.time import Time
from astropy.utils import iers

warnings.simplefilter("ignore")
iers.conf.auto_download = False
iers.conf.iers_degraded_accuracy = "ignore"

LAT, LON, ELEV = 48.137, 11.575, 520.0
SITE = EarthLocation(lat=LAT * u.deg, lon=LON * u.deg, height=ELEV * u.m)
NIGHTS = ["2027-01-15", "2027-03-20", "2027-06-21"]
TARGETS = {
    "M42": (83.8221, -5.3911),
    "M51": (202.4696, 47.1952),
    "M81": (148.8882, 69.0653),
    "M57": (283.3963, 33.0286),
    "NGC7000": (314.6833, 44.3167),
    "circumpolar": (37.9546, 89.2641),
}
LEVELS = {"horizon": -0.8333, "civil": -6.0, "nautical": -12.0, "astronomical": -18.0}
SIDEREAL_DAY = 86164.0905
MOON_D, MOON_W, SYNODIC = 60.0, 7.0, 29.53
SAMPLE_COARSE = 1800  # seconds between Moon samples
SAMPLE_ALT = 300  # seconds between altitude samples


def night_window(date):
    at = Time(f"{date}T22:00:00", scale="utc").unix
    off = round(LON * 240.0)
    start = math.floor((at + off - 43200) / 86400) * 86400 + 43200 - off
    return start, start + 86400


def times(start, end, step):
    t = Time(start + np.arange(0, (end - start) // step + 1) * step, format="unix", scale="utc")
    t.delta_ut1_utc = np.zeros(len(t))  # UT1-UTC = 0, as in the Rust code without an IERS cache
    return t


def crossings(t_unix, values, threshold):
    out = []
    s = values - threshold
    for i in range(len(s) - 1):
        if s[i] == 0.0 or s[i] * s[i + 1] >= 0.0:
            continue
        frac = s[i] / (s[i] - s[i + 1])
        out.append(
            {
                "unix": float(t_unix[i] + frac * (t_unix[i + 1] - t_unix[i])),
                "dir": "rising" if s[i + 1] > s[i] else "falling",
            }
        )
    return out


def altaz(obj, t):
    return obj.transform_to(AltAz(obstime=t, location=SITE))


def lorentz(age):
    x = (0.5 - age / SYNODIC) / (MOON_W / SYNODIC)
    return MOON_D / (1.0 + x * x)


def main():
    result = {
        "meta": {
            "astropy": astropy.__version__,
            "site": {"latDeg": LAT, "lonDeg": LON, "elevM": ELEV},
            "moonAvoidance": {"separationDeg": MOON_D, "widthDays": MOON_W},
            "moonStepS": SAMPLE_COARSE,
            "altitudeStepS": SAMPLE_ALT,
            "levelsDeg": LEVELS,
            "notes": "geometric altitude, no refraction, UT1-UTC = 0; unix seconds UTC",
        },
        "nights": [],
    }
    for date in NIGHTS:
        start, end = night_window(date)
        fine = times(start, end, 30)
        sun_alt = altaz(get_sun(fine), fine).alt.deg
        night = {"date": date, "startUnix": start, "endUnix": end, "sun": {}}
        for name, level in LEVELS.items():
            night["sun"][name] = {
                "aboveAtStart": bool(sun_alt[0] > level),
                "crossings": crossings(fine.unix, sun_alt, level),
            }
        coarse = times(start, end, SAMPLE_COARSE)
        moon_topo = get_body("moon", coarse, SITE)
        moon_geo = get_body("moon", coarse)
        sun_geo = get_sun(coarse)
        elong = sun_geo.separation(moon_geo).rad
        lon_m = moon_geo.geocentrictrueecliptic.lon.deg
        lon_s = sun_geo.geocentrictrueecliptic.lon.deg
        age = ((lon_m - lon_s) % 360.0) / 360.0 * 29.530588
        d_m = moon_geo.distance.to(u.AU).value
        d_s = sun_geo.distance.to(u.AU).value
        phase_angle = np.arctan2(d_s * np.sin(elong), d_m - d_s * np.cos(elong))
        illum = (1.0 + np.cos(phase_angle)) / 2.0
        moon_alt = altaz(moon_topo, coarse).alt.deg
        night["moon"] = {
            "unix": [float(x) for x in coarse.unix],
            "altDeg": [round(float(x), 4) for x in moon_alt],
            "ageDays": [round(float(x), 4) for x in age],
            "illumination": [round(float(x), 4) for x in illum],
            "requiredSeparationDeg": [round(float(lorentz(a)), 4) for a in age],
        }
        night["targets"] = {}
        alt_times = times(start, end, SAMPLE_ALT)
        for name, (ra, dec) in TARGETS.items():
            sky = SkyCoord(ra=ra * u.deg, dec=dec * u.deg, frame="icrs")
            alt = altaz(sky, alt_times).alt.deg
            sep = moon_topo.separation(sky).deg
            # Transit: local apparent sidereal time equals the apparent RA; sampled finely.
            ha_t = times(start, end, 30)
            lst = ha_t.sidereal_time("apparent", longitude=LON * u.deg).deg
            cirs_ra = sky.transform_to(
                __import__("astropy.coordinates", fromlist=["TETE"]).TETE(obstime=ha_t)
            ).ra.deg
            ha = (lst - cirs_ra + 180.0) % 360.0 - 180.0
            transits = []
            for i in range(len(ha) - 1):
                if ha[i] < 0.0 <= ha[i + 1] and abs(ha[i + 1] - ha[i]) < 1.0:
                    frac = -ha[i] / (ha[i + 1] - ha[i])
                    transits.append(float(ha_t.unix[i] + frac * 30.0))
            night["targets"][name] = {
                "raDeg": ra,
                "decDeg": dec,
                "altDeg": [round(float(x), 4) for x in alt],
                "crossings30": crossings(alt_times.unix, alt, 30.0),
                "aboveAtStart30": bool(alt[0] > 30.0),
                "transitsUnix": transits,
                "moonSeparationDeg": [round(float(x), 4) for x in sep],
            }
        result["nights"].append(night)
    json.dump(result, sys.stdout, separators=(",", ":"))
    sys.stdout.write("\n")


if __name__ == "__main__":
    main()
