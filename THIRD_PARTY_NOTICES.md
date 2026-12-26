# Third-party notices

Ferrosky itself is MPL-2.0 (see `LICENSE`). This file lists code and data derived from other projects. The per-file list of ported sources is generated in `PORTS.md`.

Dependency licences (crates.io) are checked by `cargo deny` using `deny.toml`.

## MPL-2.0 sources (ports allowed)

Files that translate logic from these projects keep MPL-2.0 and the original copyright lines, and carry a `Ported-From` header.

- PI.N.S. (PINS): GuideEngine, INDI, MCP. MPL-2.0.
- N.I.N.A.: MPL-2.0.
- NINA Three Point Polar Alignment plugin (`nina.plugin.polaralignment`): MPL-2.0.
- MLAstro RPA plugin for N.I.N.A. (`nina.plugin.MLAstroRPA`) and its Linux version (`pins-mlastro-rpa`): MPL-2.0.

## PHD2 (BSD-3-Clause)

Parts of the PINS GuideEngine derive from PHD2 (Open PHD Guiding). Files with that lineage are `MPL-2.0 AND BSD-3-Clause`, keep the PHD2 copyright lines listed in their headers, and name the PHD2 source file.

```
BSD 3-Clause License

Copyright (c) the PHD2 authors, as listed in the header of each derived file
(including Craig Stark, Bret McKee and the Open PHD Guiding contributors).

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.

3. Neither the name of the copyright holder nor the names of its contributors
   may be used to endorse or promote products derived from this software
   without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

## Celestia Atlas (code: MIT)

Ferrosky ports Celestia Atlas's solar-system calculations, comet propagator,
sky projection, reference lines, landscape and survey geometry and renderer.
The web interface ports its survey tile addressing (`web/src/screens/targets/hips.ts`) and
bundles the viewer itself for its atlas: the npm package `@acocalypso/celestia-atlas` 9.0.0 at
`093bacb80efdcc7e7863cb1a3b500d09acfa0abf`, with its copy of Astronomy Engine (see below), the
procedural Milky Way, its 130 named bright stars and the comet elements of the IAU Minor Planet
Center (`data/comets.json`). Its other catalogues and its constellation lines are not bundled.
The procedural Milky Way and the cleared Touch'N'Stars meadow come from
the same repository at `679cb16d0e1d177ccf830db543d1245047f0674e`.
`crates/atlas/milky-way.png` is a 1024 by 512 conversion of `assets/milky-way.webp`.
`crates/app/assets/touchnstars.png` combines the twelve order-zero WebP tiles
from `assets/landscapes/touchnstars` at 256 pixels per side. These are visual
backgrounds. No DSS2 survey images or other landscape packs are bundled.
The source files carry the pinned provenance in their `Ported-From` headers.
[Celestia Atlas](https://github.com/acocalypso/celestia_atlas).

```
MIT License

Copyright (c) 2026 Christian Wöhrle

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

### Celestia Atlas catalogue data (separate licences)

The catalogue data has its own licences and is not covered by the MIT licence of the code or by the MPL-2.0 of Ferrosky. The data sets are licensed CC-BY-SA-4.0, ODbL-1.0, and (Stellarium supplement) GPL-2.0-or-later.

Rules:
- This data ships only as separate data packs, each with its own licence text, attribution and notice file.
- It is never relicensed, and never merged into Ferrosky source files.
- Each pack's notice is added here when the pack is created. The exact per-dataset attribution text is taken from the upstream repository at that time.

## astronomy-engine (MIT)

Ferrosky ports the astronomical models used by Celestia Atlas from
[Astronomy Engine](https://github.com/cosinekitty/astronomy) 2.1.19. The source files
carry the pinned provenance in their `Ported-From` headers.

> Copyright (c) 2019-2023 Don Cross <cosinekitty@gmail.com>
>
> Permission is hereby granted, free of charge, to any person obtaining a copy
> of this software and associated documentation files (the "Software"), to deal
> in the Software without restriction, including without limitation the rights
> to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
> copies of the Software, and to permit persons to whom the Software is
> furnished to do so, subject to the following conditions:
>
> The above copyright notice and this permission notice shall be included in all
> copies or substantial portions of the Software.
>
> THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
> IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
> FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
> AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
> LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
> OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
> SOFTWARE.

## Wanderer and Nitecrawler SDKs (MIT)

`ferrosky-dev-serial` ports the serial protocols of
[WandererCoverSDK](https://github.com/nitr57/WandererCoverSDK),
[WandererRotatorSDK](https://github.com/nitr57/WandererRotatorSDK) and
[NitecrawlerSDK](https://github.com/nitr57/NitecrawlerSDK). The files that contain ported code are
`MPL-2.0 AND MIT`.

> MIT License
>
> Copyright (c) 2025-2026 Nico Trost
>
> Permission is hereby granted, free of charge, to any person obtaining a copy
> of this software and associated documentation files (the "Software"), to deal
> in the Software without restriction, including without limitation the rights
> to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
> copies of the Software, and to permit persons to whom the Software is
> furnished to do so, subject to the following conditions:
>
> The above copyright notice and this permission notice shall be included in all
> copies or substantial portions of the Software.
>
> THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
> IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
> FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
> AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
> LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
> OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
> SOFTWARE.

## AAPA firmware and controller plugin (MIT)

`crates/polar-adjust/src/aapa` follows the serial protocol of the
[AAPA firmware](https://github.com/AstrophilosLab/AAPA) and the correction rules of the
[AAPA Controller Plugin](https://github.com/Blayzer-Astro/AAPA-Controller-Plugin) for N.I.N.A.

> Copyright (c) 2026 Astrophilos
> Copyright (c) 2026 Blayzer-Astro
>
> Permission is hereby granted, free of charge, to any person obtaining a copy
> of this software and associated documentation files (the "Software"), to deal
> in the Software without restriction, including without limitation the rights
> to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
> copies of the Software, and to permit persons to whom the Software is
> furnished to do so, subject to the following conditions:
>
> The above copyright notice and this permission notice shall be included in all
> copies or substantial portions of the Software.
>
> THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
> IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
> FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
> AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
> LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
> OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
> SOFTWARE.

## .NET runtime (MIT)

`crates/guide-engine/src/simulation/dotnet_random.rs` (`DotnetRandom`) ports the seeded
`System.Random` algorithm (`Net5CompatSeedImpl`, Knuth's subtractive generator) from
[dotnet/runtime](https://github.com/dotnet/runtime) v8.0.0
(`src/libraries/System.Private.CoreLib/src/System/Random.Net5CompatImpl.cs` and `Random.cs`), so
that the guide engine reproduces the random sequences the PINS C# code and its tests depend on.
That file is `MPL-2.0 AND MIT`.

> The MIT License (MIT)
>
> Copyright (c) .NET Foundation and Contributors
>
> All rights reserved.
>
> Permission is hereby granted, free of charge, to any person obtaining a copy
> of this software and associated documentation files (the "Software"), to deal
> in the Software without restriction, including without limitation the rights
> to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
> copies of the Software, and to permit persons to whom the Software is
> furnished to do so, subject to the following conditions:
>
> The above copyright notice and this permission notice shall be included in all
> copies or substantial portions of the Software.
>
> THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
> IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
> FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
> AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
> LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
> OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
> SOFTWARE.

## AsyncAPI JSON Schema (Apache-2.0)

The schema used by `cargo xtask asyncapi --check` is an unmodified copy from the
AsyncAPI Initiative. The pinned upstream revision, checksum, Apache-2.0 license, and
upstream copyright notice are in [xtask/schemas](xtask/schemas/README.md).

## Skyshot Solver (Apache-2.0)

`ferrosky-platesolve` links the Skyshot solver library as an unmodified git dependency
([ashtree74/skyshot-solver](https://github.com/ashtree74/skyshot-solver) at commit
`76f01812fe0fc0fcdcbeba1ab89b339b19e1bc9e`, cargo feature `skyshot`), licensed under the
Apache License 2.0. Its NOTICE reads:

> Skyshot Solver
> Copyright 2026 Adam Jesionkiewicz

The Skyshot index data is not part of Ferrosky. It is licensed separately by its publisher
for non-commercial use and is downloaded from skyshot.app only when a user starts the
installation.

## Scalar API Reference (MIT)

Ferrosky embeds the unmodified Scalar API Reference 1.81.0 standalone browser
bundle, SHA-256 `78f2fdbfa9c73a0b0407f3603ff5b058268fe9fd0b484ebc8ef4f935e55b59ca`.
The source is the `dist/browser/standalone.js` member of the published npm
package. [Scalar API Reference 1.81.0](https://www.npmjs.com/package/@scalar/api-reference/v/1.81.0)

The upstream licence and dependency notices are served with the reference and
included in the documentation export. [Scalar MIT licence](assets/vendor/scalar/LICENSE.txt) ·
[Bundled dependency notices](assets/vendor/scalar/THIRD_PARTY_LICENSES.txt)

## egui default fonts (OFL-1.1, Ubuntu Font Licence 1.0)

`ferrosky-gui` embeds the default fonts shipped by the `epaint_default_fonts` crate
(egui 0.33): Ubuntu-Light (Ubuntu Font Licence 1.0), Hack (MIT/Bitstream Vera),
Noto Emoji (SIL Open Font License 1.1) and emoji-icon-font (SIL Open Font License 1.1).
The fonts are redistributed unmodified inside the binary. Licence texts:
https://ubuntu.com/legal/font-licence and https://openfontlicense.org/open-font-license-official-text/.
The fonts are not sold separately and their reserved font names are not used for Ferrosky.

## IBM Plex Sans and IBM Plex Mono (OFL-1.1)

`ferrosky-gui` embeds IBM Plex Sans (Regular, Medium, Bold) and IBM Plex Mono (Regular, Medium),
Copyright 2017 IBM Corp. with Reserved Font Name "Plex", licensed under the SIL Open Font License,
Version 1.1. The static TTF files come unmodified from https://github.com/IBM/plex
(`packages/plex-sans/fonts/complete/ttf`, `packages/plex-mono/fonts/complete/ttf`) and are stored in
`bins/ferrosky-gui/assets/fonts/` together with the licence text (`OFL.txt`). They are redistributed
unmodified inside the binary, are not sold by themselves, and the reserved font name is not used for
Ferrosky or for any modified font.

## Reference-only (no code used)

KStars (GPL-2.0-or-later), the Touch-N-Stars app (GPL-3.0) and the Touch-N-Stars NINA plugin (GPL-3.0) are studied for features only. No code from them is copied or translated into Ferrosky. ninaAPI (MPL) is likewise not ported.
