# SPDX-License-Identifier: MPL-2.0
# Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

"""Regenerate the self-contained UT1/refraction golden vectors with Astropy and PyERFA."""

import csv
import math
from pathlib import Path

from astropy.time import Time
from astropy.utils import iers
import erfa

iers.conf.auto_download = False

# UTC, UT1-UTC, longitude, latitude, elevation, hPa, degrees C, RH, wavelength µm.
SITES = [
    ("2001-02-13T13:57:33.123456", -0.83, 18.3, -33.9, 15, 1006, 8.0, 0.51, 0.45),
    ("2012-07-04T01:18:12.032549", 0.28, -155.5, 19.8, 4195, 620, -5.0, 0.10, 0.65),
    ("2021-11-17T07:01:24.903624", -0.06, 13.4, 52.5, 43, 1013, -9.0, 0.81, 1.60),
    ("2026-06-21T22:29:17.415392", 0.76, -70.4, -24.6, 2635, 747, 14.0, 0.37, 0.70),
    ("2006-05-02T17:24:14.795297", -0.27, 16.4, 78.9, 460, 947, -27.0, 0.70, 3200),
    ("2026-01-28T11:20:03.290811", 0.51, 173.4, -43.6, 113, 1001, 30.0, 0.96, 1.25),
    ("2024-06-12T09:37:10.203132", -0.74, -17.9, 28.7, 2326, 0, 2.0, 0.10, 0.55),
]
ALTITUDES = [15.0, 15.2, 19.5, 25.4, 31.2, 44.3, 52.6, 64.2, 76.7, 85.0, 88.3, 89.9]
AZIMUTHS = [7.2, 52.8, 119.4, 175.1, 238.4, 278.0, 359.9]


def vectors():
    for site_index, site in enumerate(SITES):
        utc, dut1, longitude, latitude, elevation, pressure, temp, humidity, wavelength = site
        time = Time(utc, scale="utc")
        time.delta_ut1_utc = dut1
        lon, lat = map(math.radians, (longitude, latitude))
        gast = erfa.gst06a(time.ut1.jd1, time.ut1.jd2, time.tt.jd1, time.tt.jd2)
        refa, refb = erfa.refco(pressure, temp, humidity, wavelength)
        # Equinox-based observing context with no polar motion or diurnal aberration.
        # This isolates precisely the Earth rotation and refraction implemented here.
        observer = erfa.apio(0.0, gast, lon, lat, elevation, 0.0, 0.0, refa, refb)
        observer["diurab"] = 0.0
        bias_precession_nutation = erfa.pnm06a(time.tt.jd1, time.tt.jd2)
        for i, altitude in enumerate(ALTITUDES):
            azimuth = AZIMUTHS[(i + site_index) % len(AZIMUTHS)]
            hour_angle, dec = erfa.ae2hd(math.radians(azimuth), math.radians(altitude), lat)
            ra = erfa.anp(gast + lon - hour_angle)
            _, zenith_distance, *_ = erfa.atioq(ra, dec, observer)
            expected_alt = 90.0 - math.degrees(zenith_distance)
            epoch = "JNow"
            if i % 2 == 0:
                epoch = "J2000"
                vector = erfa.trxp(bias_precession_nutation, erfa.s2c(ra, dec))
                ra, dec = erfa.c2s(vector)
            yield (
                utc + "Z", dut1, longitude, latitude, elevation, pressure, temp,
                humidity, wavelength, epoch, f"{math.degrees(erfa.anp(ra)):.12f}",
                f"{math.degrees(dec):.12f}", altitude, azimuth, f"{expected_alt:.12f}",
            )


if __name__ == "__main__":
    path = Path(__file__).with_name("data") / "astropy_observed.csv"
    with path.open("w", encoding="ascii", newline="") as file:
        writer = csv.writer(file, lineterminator="\n")
        writer.writerow([
            "utc", "dut1_s", "longitude_deg", "latitude_deg", "elevation_m",
            "pressure_hpa", "temperature_c", "relative_humidity", "wavelength_um",
            "epoch", "ra_deg", "dec_deg", "vacuum_alt_deg", "az_deg", "observed_alt_deg",
        ])
        writer.writerows(vectors())
