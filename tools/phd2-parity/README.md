<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<!-- Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/tools/phd2-parity/README.md -->

# PHD2 parity harness

Compares `Star::find` / `GuideStar::auto_find` of `ferrosky-guide-engine` with PHD2's own
implementation on identical frames.

* `build.sh` copies PHD2's **unmodified** `src/star.cpp`, `src/star.h`, `src/point.h` and the
  `Median3` section of `src/image_math.cpp` (extracted verbatim) into `gen/`, and compiles them with
  `src/main.cpp` in a `gcc:14` container into the static binary `bin/phd2-parity`.
  PHD2 source: `$PHD2_SRC` if set, otherwise a clone of `OpenPHDGuiding/phd2` at commit
  `a6c027227c3dcbc2978185c8abf3979ac1d39d32` cached in `.cache/phd2`.
* `stub/phd.h` replaces PHD2's `phd.h`: minimal `wxString`/`wxRect`/`wxSize`, a no-op debug log, a
  minimal `usImage`, and stand-ins for `pFrame->pGuider` (AutoFind downsample, HFD limits, min SNR),
  `pFrame->GetCameraPixelScale()` and `pCamera` (saturation by ADU) whose values come from each
  request. Nothing algorithmic is stubbed.
* The integration test `crates/guide-engine/tests/parity_phd2_parity.rs` renders synthetic frames,
  runs both implementations and compares result codes, centroids, mass, SNR, HFD, peak values, the
  AutoFind primary and the multi-star list. It is skipped unless `PHD2_PARITY_CLI` names the binary.

```sh
PHD2_SRC=/path/to/phd2 tools/phd2-parity/build.sh   # or without PHD2_SRC to clone
PHD2_PARITY_CLI=$PWD/tools/phd2-parity/bin/phd2-parity \
  CARGO_TARGET_DIR=target/agents cargo test -p ferrosky-guide-engine --test parity_phd2_parity -- --nocapture
```

CLI job format: see the header of `src/main.cpp`.

On Windows, where the Linux binary cannot run, `container-test.sh` builds the tool and runs the
test inside one `gcc:14` container (see its header for the `docker run` line). Last run
(2026-11-24, PHD2 `a6c02722`): `Star::find` 404 finds on 43 frames and AutoFind on 16 fields,
all differences exactly 0.

