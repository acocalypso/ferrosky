#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
# Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
"""Generate crates/astrometry/tests/data/astropy_m1.csv (needs astropy, numpy).

UT1 is taken equal to UTC (no IERS data), matching the crate. Leap-second days are avoided.
Rows: kind,unix_s,lon_deg,lat_deg,ra_deg,dec_deg,out1,out2
  lst: out1 = apparent sidereal time (deg) at lon        (astropy, IAU2006A)
  pre: J2000 (ra,dec) -> true equator/equinox of date     (erfa pnm06a)
  hor: J2000 (ra,dec) -> alt,az (no refraction/aberration) (erfa pnm06a + hd2ae)
"""
import sys, numpy as np, erfa
from astropy.time import Time
import astropy.units as u

rng = np.random.default_rng(20260101)
rows = []

def mk(unix):
    iso = np.datetime64(int(unix), "s").astype("datetime64[s]").astype(str)
    t = Time(iso, scale="utc")
    t.delta_ut1_utc = 0.0
    return t

def rand_time():
    while True:
        unix = int(rng.integers(946684800, 2208988800 - 60 * 365 * 86400 + 40 * 365 * 86400))
        s = np.datetime64(unix, "s").astype(str)
        if s[5:10] in ("06-30", "12-31"):
            continue
        return unix

def bpn(t):
    return erfa.pnm06a(t.tt.jd1, t.tt.jd2)

def jnow(t, ra, dec):
    v = erfa.s2c(np.radians(ra), np.radians(dec))
    w = erfa.rxp(bpn(t), v)
    a, d = erfa.c2s(w)
    return np.degrees(erfa.anp(a)), np.degrees(d)

for _ in range(80):
    unix = rand_time(); t = mk(unix)
    lon = rng.uniform(-180, 180)
    lst = t.sidereal_time("apparent", longitude=lon * u.deg).deg
    rows.append(("lst", unix, lon, 0.0, 0.0, 0.0, lst, 0.0))
for _ in range(80):
    unix = rand_time(); t = mk(unix)
    ra = rng.uniform(0, 360); dec = np.degrees(np.arcsin(rng.uniform(-1, 1)))
    r, d = jnow(t, ra, dec)
    rows.append(("pre", unix, 0.0, 0.0, ra, dec, r, d))
for _ in range(90):
    unix = rand_time(); t = mk(unix)
    lon = rng.uniform(-180, 180); lat = rng.uniform(-80, 80)
    ra = rng.uniform(0, 360); dec = np.degrees(np.arcsin(rng.uniform(-1, 1)))
    r, d = jnow(t, ra, dec)
    lst = t.sidereal_time("apparent", longitude=lon * u.deg).deg
    ha = np.radians(lst - r)
    az, el = erfa.hd2ae(ha, np.radians(d), np.radians(lat))
    rows.append(("hor", unix, lon, lat, ra, dec, np.degrees(el), np.degrees(erfa.anp(az))))

out = sys.argv[1] if len(sys.argv) > 1 else "crates/astrometry/tests/data/astropy_m1.csv"
with open(out, "w", newline="\n") as f:
    f.write("kind,unix_s,lon_deg,lat_deg,ra_deg,dec_deg,out1,out2\n")
    for r in rows:
        f.write(f"{r[0]},{r[1]}," + ",".join(f"{x:.12f}" for x in r[2:]) + "\n")
print(len(rows), "rows")
