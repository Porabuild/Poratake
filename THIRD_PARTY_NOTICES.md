# Third-Party Notices

Poratake includes third-party open source software. Complete license texts for bundled dependencies are distributed in the app's `licenses` resources directory.

This file must list every third-party component that ships inside a Poratake release — native binaries, fonts, icons, sounds, and models — together with its license. Update it in the same change that adds, removes, or upgrades a bundled component.

## Geist fonts

Poratake bundles Geist Sans and Geist Mono from the [Geist font project](https://github.com/vercel/geist-font), copyright 2024 The Geist Project Authors and licensed under the SIL Open Font License 1.1. The full license text ships with the app at `licenses/Geist-OFL-1.1.txt`. Poratake embeds static TrueType instances generated from the upstream variable fonts. Geist is embedded at weights 400, 500, 600 and 700, and Geist Mono at 400 and 500, under `src/main/app-gpui/fonts/`. These are Modified Versions under the same license. The Geist copyright notice specifies no Reserved Font Name, so the instances keep the original family names.

## FFmpeg

Poratake bundles an FFmpeg binary built from the unmodified FFmpeg 9.0.1 release archive with SHA-256 `cf38e0e28c7e5605942c4a77755349b0145804a397af37eb1fb4c77cb237f635`, configured LGPL-only (`--disable-gpl --disable-nonfree`). FFmpeg is licensed under the GNU Lesser General Public License v2.1; the full license text ships with the app at `licenses/FFmpeg-LGPL-2.1.txt`. The exact corresponding source is the official release archive at <https://ffmpeg.org/releases/ffmpeg-9.0.1.tar.xz>, and the complete platform build configurations are `scripts/build-ffmpeg.sh` and `scripts/build-ffmpeg-win.sh` in the Poratake source repository.

## whisper.cpp

Poratake bundles a `whisper-cli` binary built from [whisper.cpp](https://github.com/ggml-org/whisper.cpp) v1.9.2 at commit `306c88f4d1286aec1bf96e544632897886af5501` using `scripts/build-whisper.sh` and `scripts/build-whisper-win.ps1`. On Linux, `scripts/build-whisper.sh` builds a CPU-only binary for the host architecture with OpenMP disabled, and statically links the GNU C++ runtime (`libstdc++` and `libgcc` from GCC), which is licensed under the GNU General Public License v3 with the GCC Runtime Library Exception 3.1; the exception permits distributing the compiled binary under the terms of its own license. Speech-recognition models are not distributed with Poratake; they are downloaded from Hugging Face at the user's request.

MIT License

Copyright (c) 2023-2026 The ggml authors

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

## Tesseract OCR

Linux builds bundle a `tesseract` binary built from the unmodified [Tesseract](https://github.com/tesseract-ocr/tesseract) 5.5.5 release archive with SHA-256 `b02cf6f37cfc95be5bf7e4b2d39e51997b1ac41f7beb4e2bd16777bb67561c79`, using `scripts/build-tesseract.sh`. Tesseract is licensed under Apache-2.0; the full license text ships with Linux packages at `licenses/Tesseract-Apache-2.0.txt`. The binary statically links the GNU C++ runtime (`libstdc++` and `libgcc` from GCC), licensed under the GNU General Public License v3 with the GCC Runtime Library Exception 3.1; the exception permits distributing the compiled binary under the terms of its own license.

The same binary statically links [Leptonica](https://github.com/DanBloomberg/leptonica) 1.87.0, built from the unmodified release archive with SHA-256 `c73363397f96eb1295602bf44d708a994ad42046c791bf03ea0505d829bdb6a7` and all external image libraries disabled. Leptonica is licensed under the BSD 2-Clause License; the full license text ships with Linux packages at `licenses/Leptonica-BSD-2-Clause.txt`.

Linux builds also bundle the unmodified `eng.traineddata` English model from [tessdata_fast](https://github.com/tesseract-ocr/tessdata_fast) 4.1.0 with SHA-256 `7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2`, licensed under Apache-2.0. No other OCR language models are distributed with Poratake.

## SuperFastHash

The GPUI shell adapts Paul Hsieh’s SuperFastHash, as used by Chromium 150.0.7871.224, to identify Windows displays consistently with Electron.

Paul Hsieh OLD BSD license

Copyright (c) 2010, Paul Hsieh
All rights reserved.

Redistribution and use in source and binary forms, with or without modification,
are permitted provided that the following conditions are met:

- Redistributions of source code must retain the above copyright notice, this
  list of conditions and the following disclaimer.
- Redistributions in binary form must reproduce the above copyright notice, this
  list of conditions and the following disclaimer in the documentation and/or
  other materials provided with the distribution.
- Neither my name, Paul Hsieh, nor the names of any other contributors to the
  code use may not be used to endorse or promote products derived from this
  software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND
ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT OWNER OR CONTRIBUTORS BE LIABLE FOR
ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
(INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES;
LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON
ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

## Native daemons

The macOS Swift daemon uses only Apple system frameworks and has no third-party dependencies.

The Windows and Linux Rust daemons share the protocol and QR-decoding crates listed below. The Windows daemon additionally links the Microsoft `windows` crates. Exact versions are pinned in `src/main/Cargo.lock`, and each crate's full license text is included in its published source at that version.

Licensed under the MIT License (text below), some dual-licensed with Apache-2.0 with MIT elected here: allocator-api2, base64, equivalent, g2p, g2poly, hashbrown, itoa, lru (Copyright (c) 2016 Jerome Froelich), memchr (Copyright (c) 2015 Andrew Gallant), rqrr (Copyright 2019 Moritz Wanzenböck), serde, serde_core, serde_json, zmij, and the Microsoft `windows` crates used by the Windows daemon: windows, windows-collections, windows-core, windows-future, windows-link, windows-numerics, windows-result, windows-strings, windows-threading (Copyright (c) Microsoft Corporation).

MIT License

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

rqrr additionally contains code derived from quirc under the ISC License:

Copyright (C) 2010-2012 Daniel Beer &lt;dlbeer@gmail.com&gt;

Permission to use, copy, modify, and/or distribute this software for any purpose with or without fee is hereby granted, provided that the above copyright notice and this permission notice appear in all copies. THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.

The shared QR decoder's local thresholding is adapted from [ZXing's HybridBinarizer](https://github.com/zxing/zxing/blob/56b8a9a7b53392097891463023a26c406b422225/core/src/main/java/com/google/zxing/common/HybridBinarizer.java) at commit `56b8a9a7b53392097891463023a26c406b422225`, Copyright 2009 ZXing authors, licensed Apache-2.0. Poratake translated the algorithm to Rust in 2026. The unmodified upstream license is bundled as `licenses/ZXing-LICENSE.txt`. The regression fixture `src/main/daemon-win/tests/fixtures/qr-window.png` is a grayscale Poratake window capture displaying ZXing's [QR photograph](https://github.com/zxing/zxing/blob/56b8a9a7b53392097891463023a26c406b422225/core/src/test/resources/blackbox/qrcode-1/1.png) from the same revision and license. The test-only `qr-uneven-light.png` is a grayscale conversion of [another photograph](https://github.com/zxing/zxing/blob/56b8a9a7b53392097891463023a26c406b422225/core/src/test/resources/blackbox/qrcode-1/15.png) from that revision. The test-only `qr-small-block.png` and `qr-large-block.png` are framed grayscale adaptations of [9.png](https://github.com/zxing/zxing/blob/56b8a9a7b53392097891463023a26c406b422225/core/src/test/resources/blackbox/qrcode-1/9.png) and [15.png](https://github.com/zxing/zxing/blob/56b8a9a7b53392097891463023a26c406b422225/core/src/test/resources/blackbox/qrcode-1/15.png), respectively, from the same revision and license. The test-only `qr-region-histogram.png`, `qr-region-original.png` and `qr-region-framed.png` are grayscale adaptations of [14.png](https://github.com/zxing/zxing/blob/56b8a9a7b53392097891463023a26c406b422225/core/src/test/resources/blackbox/qrcode-1/14.png), [16.png](https://github.com/zxing/zxing/blob/56b8a9a7b53392097891463023a26c406b422225/core/src/test/resources/blackbox/qrcode-1/16.png) and [17.png](https://github.com/zxing/zxing/blob/56b8a9a7b53392097891463023a26c406b422225/core/src/test/resources/blackbox/qrcode-1/17.png), respectively, from the same revision and license. The test-only `qr-region-coarse.png` and `qr-region-medium.png` are framed grayscale adaptations of [19.png](https://github.com/zxing/zxing/blob/56b8a9a7b53392097891463023a26c406b422225/core/src/test/resources/blackbox/qrcode-1/19.png) and [20.png](https://github.com/zxing/zxing/blob/56b8a9a7b53392097891463023a26c406b422225/core/src/test/resources/blackbox/qrcode-1/20.png), respectively, from the same revision and license.

foldhash is licensed under the Zlib License (Copyright (c) 2024 Orson Peters).

Build-time-only tools that do not ship in the binary (proc macros and code generation): g2gen, proc-macro2, quote, serde_derive, syn, unicode-ident, windows-implement, windows-interface — all MIT OR Apache-2.0 (unicode-ident additionally Unicode-3.0).

## Poratake GPUI shell and Rust daemon crates (src/main/app-gpui, src/main/daemon-common, src/main/daemon-linux)

The Poratake GPUI shell and Rust daemon crates directly depend on the following crates. Exact versions and the complete transitive dependency closure are pinned in `src/main/Cargo.lock`, and the license strings below are taken from each crate's Cargo manifest at that version.

The GPUI image pipeline also uses `moxcms` 0.8.1 (BSD-3-Clause OR Apache-2.0) and `png` 0.18.1 (MIT OR Apache-2.0), both already bundled through `image`.

| Crate                      |         Version | License                   |
| -------------------------- | --------------: | ------------------------- |
| `anyhow`                   |         1.0.104 | MIT OR Apache-2.0         |
| `ashpd`                    |         0.13.13 | MIT                       |
| `async-io`                 |           2.6.0 | Apache-2.0 OR MIT         |
| `base64`                   |          0.23.1 | MIT OR Apache-2.0         |
| `chrono`                   |          0.4.45 | MIT OR Apache-2.0         |
| `cocoa`                    |          0.26.0 | MIT OR Apache-2.0         |
| `block2`                   |           0.6.2 | MIT                       |
| `dbus`                     |          0.9.12 | Apache-2.0 OR MIT         |
| `dirs`                     |           6.0.0 | MIT OR Apache-2.0         |
| `fontdue`                  |           0.9.4 | MIT OR Apache-2.0 OR Zlib |
| `glib`                     |          0.18.5 | MIT                       |
| `global-hotkey`            |           0.8.0 | Apache-2.0 OR MIT         |
| `gpui-pre`                 |          0.3.11 | Apache-2.0                |
| `herogpui`                 |          0.15.5 | Apache-2.0                |
| `gtk`                      |          0.18.2 | MIT                       |
| `hmac`                     |          0.13.0 | MIT OR Apache-2.0         |
| `image`                    |         0.25.10 | MIT OR Apache-2.0         |
| `libc`                     |         0.2.189 | MIT OR Apache-2.0         |
| `lyon`                     |          1.0.19 | MIT OR Apache-2.0         |
| `md-5`                     |          0.11.0 | MIT OR Apache-2.0         |
| `objc`                     |           0.2.7 | MIT                       |
| `objc2`                    |           0.6.4 | MIT                       |
| `objc2-foundation`         |           0.3.2 | MIT                       |
| `objc2-user-notifications` |           0.3.2 | Zlib OR Apache-2.0 OR MIT |
| `parking_lot`              |          0.12.5 | MIT OR Apache-2.0         |
| `pipewire`                 |           0.8.0 | MIT                       |
| `raw-window-handle`        |           0.6.2 | MIT OR Apache-2.0 OR Zlib |
| `resvg`                    |          0.45.1 | Apache-2.0 OR MIT         |
| `rfd`                      |          0.15.4 | MIT                       |
| `rodio`                    |          0.22.2 | MIT OR Apache-2.0         |
| `rqrr`                     |          0.10.1 | MIT                       |
| `sha2`                     |          0.11.0 | MIT OR Apache-2.0         |
| `smallvec`                 |          1.15.2 | MIT OR Apache-2.0         |
| `smol`                     |           2.0.2 | Apache-2.0 OR MIT         |
| `tiny-skia`                |          0.11.4 | BSD-3-Clause              |
| `tray-icon`                |          0.24.2 | MIT OR Apache-2.0         |
| `ureq`                     |           3.4.0 | MIT OR Apache-2.0         |
| `usvg`                     |          0.45.1 | Apache-2.0 OR MIT         |
| `velopack`                 | 1.3.39-g8d2844f | MIT                       |
| `windows`                  |          0.61.3 | MIT OR Apache-2.0         |
| `xcb`                      |           1.7.1 | MIT                       |
| `serde`                    |         1.0.229 | MIT OR Apache-2.0         |
| `serde_json`               |         1.0.151 | MIT OR Apache-2.0         |

[HeroGPUI](https://github.com/Porabuild/HeroGPUI) supplies the native shell's shared controls, theme provider, and embedded control icons. `herogpui`, `herogpui-components`, `herogpui-core`, and `herogpui-theme` use the published 0.15.5 crates.io release ([release source](https://github.com/Porabuild/HeroGPUI/tree/v0.15.5), revision `30fad022e1c3d3ae1a92bffba938e596f3cbecfe`); their registry checksums are locked in `src/main/Cargo.lock`. This revision replaces Poratake's former component patches for focus-ring gutters, accessibility actions, and keyboard press ownership. Poratake no longer vendors or modifies the HeroGPUI crates. The separate GPUI 0.3.11 Windows backend patch remains necessary. `herogpui`, `herogpui-core`, and `herogpui-theme` are licensed Apache-2.0, and `herogpui-components` is licensed Apache-2.0 AND ISC AND MIT because it embeds Lucide icons. The unmodified Apache-2.0 license is bundled as `licenses/HeroGPUI-Apache-2.0.txt`. All four crates ship the same NOTICE file, reproduced here:

```text
HeroGPUI
Copyright 2026 HeroGPUI contributors

This product is a Rust/GPUI port derived from HeroUI v3.
HeroUI is Copyright 2025 NextUI Inc. and is licensed under the Apache License,
Version 2.0.

HeroGPUI includes modified and translated implementations of HeroUI component
behavior, design tokens, styles, and documentation structure.

This product includes icons from Lucide (https://lucide.dev), copied from the
lucide-static 1.31.0 release into crates/herogpui-components/assets/lucide/.
Lucide is Copyright (c) 2026 Lucide Icons and Contributors and is licensed
under the ISC License. The Lucide icons derived from the Feather project are
Copyright (c) 2013-present Cole Bemis and are licensed under the MIT License.
The full license text, including the list of Feather-derived icons, is in
crates/herogpui-components/assets/lucide/LICENSE.
```

The Lucide and Feather licenses, reproduced from the `herogpui-components` crate's `assets/lucide/LICENSE`:

```text
ISC License

Copyright (c) 2026 Lucide Icons and Contributors

Permission to use, copy, modify, and/or distribute this software for any
purpose with or without fee is hereby granted, provided that the above
copyright notice and this permission notice appear in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.

---

The following Lucide icons are derived from the Feather project:

airplay, alert-circle, alert-octagon, alert-triangle, aperture, arrow-down-circle, arrow-down-left, arrow-down-right, arrow-down, arrow-left-circle, arrow-left, arrow-right-circle, arrow-right, arrow-up-circle, arrow-up-left, arrow-up-right, arrow-up, at-sign, calendar, cast, check, chevron-down, chevron-left, chevron-right, chevron-up, chevrons-down, chevrons-left, chevrons-right, chevrons-up, circle, clipboard, clock, code, columns, command, compass, corner-down-left, corner-down-right, corner-left-down, corner-left-up, corner-right-down, corner-right-up, corner-up-left, corner-up-right, crosshair, database, divide-circle, divide-square, dollar-sign, download, external-link, feather, frown, hash, headphones, help-circle, info, italic, key, layout, life-buoy, link-2, link, loader, lock, log-in, log-out, maximize, meh, minimize, minimize-2, minus-circle, minus-square, minus, monitor, moon, more-horizontal, more-vertical, move, music, navigation-2, navigation, octagon, pause-circle, percent, plus-circle, plus-square, plus, power, radio, rss, search, server, share, shopping-bag, sidebar, smartphone, smile, square, table-2, tablet, target, terminal, trash-2, trash, triangle, tv, type, upload, x-circle, x-octagon, x-square, x, zoom-in, zoom-out

The MIT License (MIT) (for the icons listed above)

Copyright (c) 2013-present Cole Bemis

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

The GPUI implementation is the Apache-2.0 `gpui-pre` 0.3.11 family, replacing `gpui` 0.2.2: `gpui-pre`, `gpui-pre-apple`, `gpui-pre-bench-metrics`, `gpui-pre-collections`, `gpui-pre-derive-refineable`, `gpui-pre-http-client`, `gpui-pre-ios`, `gpui-pre-linux`, `gpui-pre-macos`, `gpui-pre-macros`, `gpui-pre-platform`, `gpui-pre-refineable`, `gpui-pre-scheduler`, `gpui-pre-shared-string`, `gpui-pre-sum-tree`, `gpui-pre-util`, `gpui-pre-web`, `gpui-pre-wgpu`, `gpui-pre-windows`, `gpui-pre-ztracing`, and `gpui-pre-ztracing-macro`. Platform-specific crates are linked only for their respective targets. GPUI itself links ICU4X `icu_segmenter` and `icu_segmenter_data` 2.4.0 (Unicode-3.0). On macOS the GPUI crates also link `mach2` 0.6.0 (BSD-2-Clause OR MIT OR Apache-2.0) and `objc2-core-text`, `objc2-core-video`, `objc2-metal`, `objc2-quartz-core`, `objc2-security`, and `objc2-uniform-type-identifiers` 0.3.2 (Zlib OR Apache-2.0 OR MIT).

The GPUI core is vendored as `vendor/gpui-pre` from the published `gpui-pre` 0.3.11 archive (SHA-256 `9303c771abf2acff2a96d706f69d9a82088c4770173a07cce88f0002431d887d`, Zed revision `f816e1f9263e3a8ef63c4baaa02e1441ce1c6038`). Poratake modifies `src/window.rs` to preserve one-pixel image dimensions when cropping and skip empty images; on Apple platforms it retains fractional crop coordinates and the original atlas allocation in polychrome sprites. It also adds headless test-window accessibility hooks in `src/platform/test/window.rs` and `src/app/test_context.rs` so accessibility action tests run directly in the workspace test suite. The original copyright and Apache-2.0 license are retained in `vendor/gpui-pre/LICENSE-APACHE`.

The Windows backend is vendored as `vendor/gpui-pre-windows` from the published `gpui-pre-windows` 0.3.11 archive (SHA-256 `5141a3db59bab761a16ab19529fe4117a86e91922e8fc00af6dfc4829cb1744d`, Zed revision `f816e1f9263e3a8ef63c4baaa02e1441ce1c6038`). Poratake modifies `src/shaders.hlsl` to clamp image sampling to each atlas tile's texel centers (preventing neighboring images from bleeding into scaled captures) and interpolate translucent images in premultiplied-alpha space. It also modifies `src/clipboard.rs` to provide a Windows bitmap alongside PNG and correctly read bitmap headers with embedded color masks. In `src/window.rs` and `src/events.rs`, mouse-leave handling updates GPUI's pointer position and dispatches mouse-exit input so hover handlers clear correctly across client and nonclient boundaries, and resizable popup windows receive `WS_THICKFRAME` with non-client resize hit-testing and mouse-down passthrough. The original copyright and Apache-2.0 license are retained in `vendor/gpui-pre-windows/LICENSE-APACHE`.

The Apple renderer is vendored as `vendor/gpui-pre-apple` from the published `gpui-pre-apple` 0.3.11 archive (SHA-256 `8c0bea8ffa563d3a1ada533e148bb55be7fb873c178979e889a3d1204f8e1b91`, Zed revision `f816e1f9263e3a8ef63c4baaa02e1441ce1c6038`). Poratake modifies `src/shaders.metal` and the vendored shader bindings to sample fractional crop coordinates within the original atlas tile and interpolate translucent images in premultiplied-alpha space. The original copyright and Apache-2.0 license are retained in `vendor/gpui-pre-apple/LICENSE-APACHE`.

The macOS backend is vendored as `vendor/gpui-pre-macos` from the published `gpui-pre-macos` 0.3.11 archive (SHA-256 `d7410cfdaa1fa55a414346cc492d18ce340e3a8b6d0ac3213b984ed690c82b92`, Zed revision `f816e1f9263e3a8ef63c4baaa02e1441ce1c6038`). Poratake forwards AppKit mouse-enter events as pointer movement to GPUI, opts popup windows into unpressed mouse-move events, and honors `is_resizable` on titlebarless windows while keeping standard window buttons hidden. The original copyright and Apache-2.0 license are retained in `vendor/gpui-pre-macos/LICENSE-APACHE`.

`rfd` is vendored as `vendor/rfd` from the published 0.15.4 archive (SHA-256 `ef2bee61e6cffa4635c72d7d81a84294e28f0930db0ddcb0f66d10244674ebed`). Poratake corrects the macOS dialog's starting-directory URL so the suggested filename is set separately. The original MIT license is retained in `vendor/rfd/LICENSE`.

HeroGPUI also introduces ICU4X calendar and date/time components and compiled locale data: `icu_calendar` 2.4.0, `icu_calendar_data`, `icu_datetime`, `icu_datetime_data`, `icu_decimal`, `icu_decimal_data`, `icu_locale`, `icu_locale_data`, `icu_locale_fallback`, `icu_locale_fallback_data`, `icu_plurals`, `icu_plurals_data`, `icu_time` 2.4.0, `icu_time_data` 2.4.0, and `icu_pattern` 0.5.1 (Unicode-3.0). Local time and locale detection use `jiff`/`jiff-static` 0.2.35, `jiff-core` 0.1.0, `jiff-tzdb` 0.1.8, and `jiff-tzdb-platform` 0.1.3 (MIT OR Unlicense).

`tray-icon` pulls in `dpi` 0.1.2 (Apache-2.0 AND MIT).

On Linux, `tray-icon` uses its GTK/AppIndicator backend. The locked runtime closure adds `atk`/`atk-sys` 0.18.2, `cairo-rs` 0.18.5/`cairo-sys-rs` 0.18.2, `gdk`/`gdk-sys` 0.18.2, `gdk-pixbuf` 0.18.5/`gdk-pixbuf-sys` 0.18.0, `gio` 0.18.4/`gio-sys` 0.18.1, `glib` 0.18.5/`glib-sys` 0.18.1, `gobject-sys` 0.18.0, `gtk`/`gtk-sys` 0.18.2, and `pango` 0.18.3/`pango-sys` 0.18.0 (all MIT); `libappindicator`/`libappindicator-sys` 0.9.0 (Apache-2.0 OR MIT); and `libloading` 0.7.4 (ISC). Its build-only closure adds `cfg-expr` 0.15.8, `field-offset` 0.3.6, `proc-macro-crate` 1.3.1 and 2.0.0, `proc-macro-error`/`proc-macro-error-attr` 1.0.4, `system-deps` 6.2.2, and `toml_edit` 0.19.15 and 0.20.7 (MIT OR Apache-2.0); `gtk3-macros` 0.18.2 and `glib-macros` 0.18.5 (MIT); `target-lexicon` 0.12.16 (Apache-2.0 WITH LLVM-exception); and `version-compare` 0.2.1 and `winnow` 0.5.40 (MIT).

On Linux, `poratake-daemon-linux` captures and presents exact physical X11 frames through `xcb`, captures Wayland through its own ScreenCast portal client and PipeWire stream, and uses an event-driven GTK runtime for timer control and printing. The portal client uses `ashpd` 0.13.13 with its `async-io` backend, the same `zbus` 5.19.0 D-Bus stack the GPUI Linux backend already ships. The Wayland runtime closure adds `pipewire`/`pipewire-sys`/`libspa`/`libspa-sys` 0.8.0 (MIT), `cookie-factory` 0.3.3 (MIT), and `nix` 0.27.1 (MIT). Its build closure adds `annotate-snippets` 0.9.2 (Apache-2.0 OR MIT), `bindgen` 0.69.5 (BSD-3-Clause), `convert_case` 0.6.0 (MIT), `itertools` 0.12.1 (MIT OR Apache-2.0), `lazycell` 1.3.0 (MIT OR Apache-2.0), `unicode-width` 0.1.14 (MIT OR Apache-2.0), and `yansi-term` 0.1.2 (MIT).

The application requests only the PNG, JPEG, and GIF codecs from `image`, but GPUI (`gpui-pre` 0.3.11) also enables its BMP, DDS, OpenEXR, Farbfeld, Radiance HDR, ICO, PNM, QOI, TGA, TIFF, and WebP codecs. The locked closure therefore includes `exr` 1.74.2 (BSD-3-Clause), `image-webp` 0.2.4 (MIT OR Apache-2.0), `qoi` 0.4.1 (MIT OR Apache-2.0), and `tiff` 0.11.3 (MIT). The GIF codec pulls in `gif` 0.14.2 and `weezl` 0.1.12 (both MIT OR Apache-2.0) and `color_quant` 1.1.0 (MIT).

On Linux, the GPUI shell reads the compositor's logical output geometry through `wayland-client` 0.31.15 (MIT) with the `xdg-output` unstable protocol from `wayland-protocols` 0.32.13 (MIT).

`tiny-skia` is the shell's software rasterizer. The image editor's export and the video editor's frame composition draw through it, which is what keeps a saved file identical to the on-screen preview. It pulls in `tiny-skia-path` 0.11.4 (BSD-3-Clause), `strict-num` 0.1.1 (MIT) and `arrayref` 0.3.9 (BSD-2-Clause). `usvg`/`resvg` render the recorded pointer, whose artwork is the same SVG markup the renderer draws; they pull in `svgtypes` 0.15.3, `simplecss` 0.2.2, `roxmltree` 0.20.0 and `kurbo` 0.11.3 (all Apache-2.0 OR MIT) plus `fontdb` 0.23.0, `rustybuzz` 0.20.1 and `imagesize` 0.13.0 (all MIT).

`ureq` performs the cloud uploads. It is built with `--no-default-features --features rustls`, which pulls in `ureq-proto` 0.6.1 (MIT OR Apache-2.0), `rustls` 0.23.46 (Apache-2.0 OR ISC OR MIT) with its `ring` 0.17.14 crypto provider (Apache-2.0 AND ISC) and `rustls-webpki` 0.103.16 (ISC), and the `webpki-roots` 1.0.11 trust store (CDLA-Permissive-2.0). `hmac` and `sha2` implement the AWS Signature Version 4 signing the S3-compatible provider requires; uploads go only to the user's own storage, never to Capty infrastructure.

`fontdue` rasterizes the editor's text annotations, the video captions and the keyboard overlay for export. No font is bundled: it loads the platform UI font already installed on the machine (Segoe UI, Georgia, Consolas or Comic Sans MS on Windows; the San Francisco, Georgia, Menlo and Comic Sans MS equivalents on macOS; DejaVu on other systems), so the exported image matches the on-screen preview without redistributing any typeface.

On Windows, the GPUI shell decodes and encodes video with the operating system's own Media Foundation, reached through the `windows` crate. On macOS, the GPUI shell uses the LGPL-configured FFmpeg binary described above. The Linux shell uses FFmpeg and the Linux daemon handles X11 recording. See [Linux support](docs/omarchy.md) for Wayland limitations.

Poratake embeds Lucide v1.32.0 icon paths in `src/main/app-gpui/src/ui/icons_data.rs`. The app also embeds its tray artwork derived from Lucide in `public/tray-icon.png` and `src/main/app-gpui/src/system/tray/recording-icon.png`. The Lucide and Feather licenses are reproduced above.

## Sounds

Poratake synthesizes `public/sounds/capture.wav` (PCM mono, 44,100 Hz, 16-bit signed WAV, 240 ms) procedurally without external samples via `scripts/generate-capture-sound.py` using only the Python standard library. Both `scripts/generate-capture-sound.py` (maintained as the preferred source form) and `public/sounds/capture.wav` are first-party Poratake assets distributed under the repository license (GNU AGPL-3.0-only, `LICENSE`) and bundled in macOS, Windows, and Linux packages.

The twelve keyboard switch MP3 recordings under `public/sounds/keyboard/` (`cherry-blue/press-1.mp3` through `press-4.mp3`, `cherry-brown/press-1.mp3` through `press-4.mp3`, and `cherry-red/press-1.mp3` through `press-4.mp3`) are unchanged from the upstream Capty source tree at local initial commit `17682580a65612b06da03e6722d814029556f6e5` (`17682580`). These inherited assets ship in macOS and Windows packages and are omitted from Linux packages (which formerly copied all of `public/sounds/`); neither the upstream tree nor their embedded metadata (each file contains only an FFmpeg `Lavf` `TSSE` encoder tag) identifies per-recording authors, original sources, or standalone license terms.
