# SPDX-License-Identifier: MPL-2.0
# Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
"""Generate crates/astrometry/tests/data/astropy_accuracy.csv and astropy_events.csv.

Needs astropy, numpy, pyerfa (offline: bundled IERS-B tables, dates stay within 1990-2024).

astropy_accuracy.csv rows
  precnut,utc,ra_j2000_deg,dec_j2000_deg,ra_true_of_date_deg,dec_true_of_date_deg
      ERFA pnm06a (IAU 2006/2000A bias-precession-nutation), the T47 0.05 arcsec criterion.
  observed,utc,dut1_s,xp_arcsec,yp_arcsec,lon,lat,elev_m,hpa,temp_c,rh,wl_um,ra_deg,dec_deg,alt_deg,az_deg
      ERFA c2i06a + apio13 + atioq (CIO based, with real UT1-UTC and polar motion from IERS,
      refraction from refco, diurnal aberration) for altitudes of at least 15 degrees. The
      source direction is the unaberrated J2000/ICRS vector, which is what the mount pipeline
      transforms (annual aberration and light deflection are deliberately not modelled there).

astropy_events.csv rows: body,site_lat,site_lon,site_elev,window_start_unix,threshold_deg,direction,unix
      Sun (twilight and rise/set) and Moon rise/set crossings from astropy get_body (builtin
      ephemeris, topocentric, no refraction), refined with a one-second bisection.
"""
import csv
import math
from pathlib import Path

import erfa
import numpy as np
from astropy import units as u
from astropy.coordinates import AltAz, EarthLocation, get_body, solar_system_ephemeris
from astropy.time import Time
from astropy.utils import iers

iers.conf.auto_download = False
solar_system_ephemeris.set("builtin")
OUT = Path(__file__).parent / "data"
rng = np.random.default_rng(20261122)

LEAP_DAYS = {"06-30", "12-31"}


def random_utc(start_year, end_year):
    while True:
        unix = int(rng.integers(
            int(np.datetime64(f"{start_year}-01-01", "s").astype(int)),
            int(np.datetime64(f"{end_year}-01-01", "s").astype(int)),
        ))
        text = str(np.datetime64(unix, "s"))
        if text[5:10] not in LEAP_DAYS:
            return text + "Z"


def fmt(value):
    return f"{value:.12f}"


def random_sky():
    ra = rng.uniform(0, 360)
    dec = math.degrees(math.asin(rng.uniform(-1, 1)))
    return ra, dec


def main():
    rows = []
    # Precession and nutation, 1950-2100.
    for _ in range(600):
        utc = random_utc(1950, 2100)
        t = Time(utc.rstrip("Z"), scale="utc")
        ra, dec = random_sky()
        rnpb = erfa.pnm06a(t.tt.jd1, t.tt.jd2)
        v = erfa.s2c(math.radians(ra), math.radians(dec))
        theta, phi = erfa.c2s(erfa.rxp(rnpb, v))
        rows.append(["precnut", utc, fmt(ra), fmt(dec), fmt(math.degrees(theta) % 360), fmt(math.degrees(phi))])

    # Topocentric position with refraction, at least 15 degrees above the horizon.
    kept = 0
    while kept < 600:
        utc = random_utc(1990, 2024)
        t = Time(utc.rstrip("Z"), scale="utc")
        dut1 = float(t.delta_ut1_utc)
        xp, yp = (float(v.to_value(u.rad)) for v in iers.earth_orientation_table.get().pm_xy(t))
        lon = rng.uniform(-180, 180)
        lat = math.degrees(math.asin(rng.uniform(-0.99, 0.99)))
        elev = rng.uniform(0, 4500)
        hpa = 1013.25 * math.exp(-elev / 8400.0) * rng.uniform(0.97, 1.03)
        temp = rng.uniform(-25, 30)
        rh = rng.uniform(0.05, 0.95)
        wl = rng.uniform(0.4, 1.0)
        ra, dec = random_sky()
        astrom = erfa.apio13(
            t.utc.jd1, t.utc.jd2, dut1, math.radians(lon), math.radians(lat), elev,
            xp, yp, hpa, temp, rh, wl,
        )
        c2i = erfa.c2i06a(t.tt.jd1, t.tt.jd2)
        ri, di = erfa.c2s(erfa.rxp(c2i, erfa.s2c(math.radians(ra), math.radians(dec))))
        aob, zob, _, _, _ = erfa.atioq(ri, di, astrom)
        alt = 90.0 - math.degrees(zob)
        if alt < 15.0:
            continue
        rows.append(["observed", utc, f"{dut1:.6f}", f"{xp * 206264.806247:.6f}", f"{yp * 206264.806247:.6f}",
                     fmt(lon), fmt(lat), f"{elev:.3f}", f"{hpa:.3f}", f"{temp:.3f}", f"{rh:.4f}", f"{wl:.4f}",
                     fmt(ra), fmt(dec), fmt(alt), fmt(math.degrees(aob))])
        kept += 1
    with open(OUT / "astropy_accuracy.csv", "w", newline="") as handle:
        writer = csv.writer(handle, lineterminator="\n")
        writer.writerow(["kind", "utc", "v1", "v2", "v3", "v4", "v5", "v6", "v7", "v8", "v9", "v10", "v11", "v12", "v13", "v14"])
        for row in rows:
            writer.writerow(row + [""] * (16 - len(row)))

    events()


SITES = [
    (52.52, 13.405, 34.0),
    (-23.0, -67.75, 2400.0),
    (19.82, -155.47, 4200.0),
    (-33.87, 151.21, 20.0),
    (64.15, -21.94, 10.0),
    (34.05, -118.25, 89.0),
]
DATES = ["1995-03-20", "2003-06-21", "2012-09-22", "2018-12-21", "2022-04-10", "2024-08-15"]
SCAN = 300


def events():
    out = []
    for lat, lon, elev in SITES:
        location = EarthLocation(lat=lat * u.deg, lon=lon * u.deg, height=elev * u.m)
        for date in DATES:
            noon = int(np.datetime64(date + "T12:00:00", "s").astype(int))
            offset = round(lon * 240)
            start = (noon + offset - 43200) // 86400 * 86400 + 43200 - offset
            for body, thresholds in (("sun", [-0.8333, -6.0, -12.0, -18.0]), ("moon", [-0.8333])):
                def altitude(unix):
                    t = Time(unix, format="unix", scale="utc")
                    coord = get_body(body, t, location)
                    return float(coord.transform_to(AltAz(obstime=t, location=location)).alt.deg)

                times = list(range(start, start + 86400 + 1, SCAN))
                grid = [altitude(x) for x in times]
                for threshold in thresholds:
                    for i in range(len(times) - 1):
                        a, b = grid[i] - threshold, grid[i + 1] - threshold
                        if a == 0 or (a > 0) == (b > 0):
                            continue
                        lo, hi = times[i], times[i + 1]
                        while hi - lo > 1:
                            mid = (lo + hi) // 2
                            if (altitude(mid) - threshold > 0) == (a > 0):
                                lo = mid
                            else:
                                hi = mid
                        out.append([body, lat, lon, elev, start, threshold, 1 if b > 0 else -1, hi])
    with open(OUT / "astropy_events.csv", "w", newline="") as handle:
        writer = csv.writer(handle, lineterminator="\n")
        writer.writerow(["body", "lat", "lon", "elev", "window_start", "threshold", "direction", "unix"])
        writer.writerows(out)
    print(len(out), "events")


if __name__ == "__main__":
    main()
