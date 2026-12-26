# Plate-solving reference set

Twenty fields of real stars for the M4 acceptance check (T47): native ASTAP must solve every
frame within 2 arcseconds of the true center and 0.05 degrees of the true position angle.

## Contents

- `fields.json`: one entry per field with the exact TAN WCS used as the truth (`crval`,
  `crpix` at the image center, `cd` in degrees per pixel), the frame size, scale (0.8 to
  3.0 arcsec/px), rotation, whether the frame is mirrored, the star FWHM and the noise seed.
- `stars/NN-name.csv`: `ra,dec,g` for up to 1500 of the brightest Gaia DR3 stars in the
  circle around each frame, in degrees at epoch J2000.0 and Gaia G magnitude.

The fields cover both celestial poles, both sides of the RA wrap, dense Milky Way fields
(Cygnus, bulge, Cassiopeia) and sparse high-latitude fields. Four frames are mirrored.

The frames are not stored. The shared renderer in `crates/platesolve/tests/common/solve_fields.rs`
generates each one at test time: Gaussian stars at the WCS positions (G = 10.5 peaks near 45 000 ADU, so stars near
G = 17 are detected and the brightest saturate), a 900 ADU background, Poisson-like noise from
a seeded generator, written as unsigned 16-bit FITS (`BZERO = 32768`). Rendering is
deterministic, so a failure reproduces exactly.

```sh
cargo test -p ferrosky-platesolve --test astap_reference -- --ignored --nocapture
```

Set `FERROSKY_ASTAP` to the `astap_cli` executable when ASTAP is not installed in its default
location. Set `FERROSKY_SOLVE_KEEP` to an existing directory to keep the rendered frames.
The test passes a mount-like hint approximately 0.4 degrees from the true center with a
5 degree search radius and the true field height.

## Native solver comparison

The comparison uses Ferrosky's production adapters with ASTAP, Arcsec, and Skyshot on
Windows or the Raspberry Pi. Set the executable paths for the solvers installed on that
host, using `FERROSKY_ASTAP`, `FERROSKY_ARCSEC`, and `FERROSKY_SKYSHOT`. Set
`FERROSKY_SKYSHOT_INDEX` to the local Skyshot index. If Arcsec's catalogue is outside its
default location, set `FERROSKY_ARCSEC_CATALOG` to its directory. Set
`FERROSKY_SOLVER_BENCH_OUTPUT` to a JSON file in an existing directory.

```sh
cargo test --release --offline -p ferrosky-platesolve --test solver_comparison compare_local_plate_solvers -- --ignored --exact --nocapture
```

By default the harness runs one warm-up per solver followed by three measured passes
over the same 20 FITS files. It rotates solver order across frames and passes and runs
one process at a time. Timings cover Ferrosky's adapter and native process on each attempt.
They exclude FITS rendering, warm-up, and report writing. The report shows median, p95,
and maximum latency for all attempts, returned solutions, and correct solutions. Each
attempt records the center, position-angle and scale errors and parity match against
the fixture WCS. A correct solution meets the 2 arcsecond center and 0.05 degree angle
tolerances and matches parity. A returned WCS outside those limits counts as a false
solution. Failed invocations and timeouts are counted separately from returned WCS.

| Environment variable | Purpose |
|---|---|
| `FERROSKY_SOLVER_BENCH_WARMUP` | Untimed attempts per solver and mode, default 1 |
| `FERROSKY_SOLVER_BENCH_REPEATS` | Timed passes over the full corpus, default 3 |
| `FERROSKY_SOLVER_BENCH_TIMEOUT_SECS` | Native process limit per invocation, default 120 seconds |
| `FERROSKY_SOLVER_BENCH_BLIND=1` | Add a separate blind run without pointing or scale constraints |
| `FERROSKY_SOLVER_BENCH_MACHINE` | Hardware and OS details to include in the report |
| `FERROSKY_SOLVER_BENCH_INSTALLATIONS` | Solver versions and catalogue/index editions to include |

Hinted runs pass the same mount-like pointing, 5 degree search radius, and calibrated
field size to the adapters. ASTAP and Arcsec use the vertical field size. Skyshot's CLI
has no direct pointing hint, so its hinted runs use only the pixel-scale bounds
(`±10%` around the reference scale, expressed as the field of view of the longer axis).

The Skyshot solver linked into the daemon has its own check over the same fields. Set
`FERROSKY_SKYSHOT_INDEX` to an installed index (for example
`<data>/solvers/skyshot-full`); it reports median, p95 and maximum time for hinted and
blind solves:

```sh
cargo test --release --offline -p ferrosky-platesolve --test skyshot_native -- --ignored --nocapture
```

For byte-identical tests across hosts, set `FERROSKY_SOLVE_KEEP` to a dedicated directory
and export the FITS files once using the following command. Copy the directory to each
host and set `FERROSKY_SOLVER_BENCH_INPUT` to it before the comparison. The JSON report
includes a fingerprint for every FITS file so matched inputs can be verified.
When moving a compiled benchmark executable to another host, copy this fixture directory
as well and point `FERROSKY_SOLVE_FIXTURES` to it so the executable can read the WCS truth.

```sh
cargo test --release --offline -p ferrosky-platesolve --test solver_comparison export_solver_comparison_inputs -- --ignored --exact --nocapture
```

## Provenance

Generated by `tools/solve-fixtures/generate.py` from Gaia DR3 (`gaiadr3.gaia_source`) through
the ESA Gaia archive TAP service (<https://gea.esac.esa.int/tap-server/tap>). Positions were
propagated from J2016.0 to J2000.0 with the Gaia proper motions, matching the epoch of
ASTAP's Gaia-based star databases.

## Licence

The star lists are derived from Gaia data and are licensed under
[CC BY-SA 3.0 IGO](https://creativecommons.org/licenses/by-sa/3.0/igo/), separately from the
MPL-2.0 code. Required acknowledgement:

> This work has made use of data from the European Space Agency (ESA) mission Gaia
> (<https://www.cosmos.esa.int/gaia>), processed by the Gaia Data Processing and Analysis
> Consortium (DPAC, <https://www.cosmos.esa.int/web/gaia/dpac/consortium>). Funding for the
> DPAC has been provided by national institutions, in particular the institutions
> participating in the Gaia Multilateral Agreement.

Credit: ESA/Gaia/DPAC. Gaia Collaboration, Vallenari et al. (2023), A&A 674, A1.

## Last run

ASTAP CLI 2023.10.13 with the D80/D50 databases on Windows: 20/20 solved, center error
max 0.35″ (median 0.17″), position-angle error max 0.010° (median 0.002°), parity correct
for all frames, about 0.2 s per frame.
