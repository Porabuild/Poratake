# Third-Party Notices

Poratake includes third-party open source software. Complete license texts for bundled dependencies are distributed in the app's `licenses` resources directory.

This file must list every third-party component that ships inside a Poratake release — native binaries, fonts, icons, sounds, and models — together with its license. Update it in the same change that adds, removes, or upgrades a bundled component.

## Geist fonts

Poratake bundles Geist Sans and Geist Mono from the [Geist font project](https://github.com/vercel/geist-font), copyright 2024 The Geist Project Authors and licensed under the SIL Open Font License 1.1. The full license text ships with the app at `licenses/Geist-OFL-1.1.txt`. Poratake embeds static TrueType instances generated from the upstream variable fonts. Geist is embedded at weights 400, 500, 600 and 700, and Geist Mono at 400 and 500, under `src/main/app-gpui/fonts/`. These are Modified Versions under the same license. The Geist copyright notice specifies no Reserved Font Name, so the instances keep the original family names.

## FFmpeg

On macOS, Poratake bundles an FFmpeg binary built from the unmodified FFmpeg 9.0.1 release archive with SHA-256 `cf38e0e28c7e5605942c4a77755349b0145804a397af37eb1fb4c77cb237f635`, configured LGPL-only (`--disable-gpl --disable-nonfree`). FFmpeg is licensed under the GNU Lesser General Public License v2.1; the full license text ships with the app at `licenses/FFmpeg-LGPL-2.1.txt`. The exact corresponding source is the official release archive at <https://ffmpeg.org/releases/ffmpeg-9.0.1.tar.xz>, and the complete build configuration is `scripts/build-ffmpeg.sh` in the Poratake source repository. Windows packages contain no FFmpeg binary; the license text ships with them because this notices file describes every platform's components.

## whisper.cpp

Poratake bundles a `whisper-cli` binary built from [whisper.cpp](https://github.com/ggml-org/whisper.cpp) v1.9.2 at commit `306c88f4d1286aec1bf96e544632897886af5501` using `scripts/build-whisper.sh` and `scripts/build-whisper-win.ps1`. On Linux, `scripts/build-whisper.sh` builds a CPU-only binary for the host architecture with OpenMP disabled, and statically links the GNU C++ runtime (`libstdc++` and `libgcc` from GCC), which is licensed under the GNU General Public License v3 with the GCC Runtime Library Exception 3.1; the exception permits distributing the compiled binary under the terms of its own license. When Vulkan SDK/headers and `glslc` are available during the build, `scripts/build-whisper.sh` and `scripts/build-whisper-win.ps1` also build an optional `whisper-vulkan` sidecar binary (`-DGGML_VULKAN=ON`) from the same MIT-licensed `whisper.cpp` source, and the shell automatically falls back to the CPU `whisper` binary if GPU execution fails. Speech-recognition models are not distributed with Poratake; they are downloaded from Hugging Face at the user's request.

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

Licensed under the MIT License (text below), some dual-licensed with Apache-2.0 with MIT elected here: `allocator-api2`, `base64`, `equivalent`, `g2p`, `g2poly`, `hashbrown`, `itoa`, `lru` (Copyright (c) 2016 Jerome Froelich), `memchr` (Copyright (c) 2015 Andrew Gallant), `rqrr` (Copyright 2019 Moritz Wanzenböck), `serde`, `serde_core`, `serde_json`, `zmij`, and the Microsoft `windows` crates used by the Windows daemon: `windows`, `windows-collections`, `windows-core`, `windows-future`, `windows-link`, `windows-numerics`, `windows-result`, `windows-strings`, `windows-threading` (Copyright (c) Microsoft Corporation).

MIT License

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

rqrr additionally contains code derived from quirc under the ISC License:

Copyright (C) 2010-2012 Daniel Beer &lt;dlbeer@gmail.com&gt;

Permission to use, copy, modify, and/or distribute this software for any purpose with or without fee is hereby granted, provided that the above copyright notice and this permission notice appear in all copies. THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.

The shared QR decoder's local thresholding is adapted from [ZXing's HybridBinarizer](https://github.com/zxing/zxing/blob/56b8a9a7b53392097891463023a26c406b422225/core/src/main/java/com/google/zxing/common/HybridBinarizer.java) at commit `56b8a9a7b53392097891463023a26c406b422225`, Copyright 2009 ZXing authors, licensed Apache-2.0. Poratake translated the algorithm to Rust in 2026. The unmodified upstream license is bundled as `licenses/ZXing-LICENSE.txt`. The regression fixture `src/main/daemon-win/tests/fixtures/qr-window.png` is a grayscale Poratake window capture displaying ZXing's [QR photograph](https://github.com/zxing/zxing/blob/56b8a9a7b53392097891463023a26c406b422225/core/src/test/resources/blackbox/qrcode-1/1.png) from the same revision and license. The test-only `qr-uneven-light.png` is a grayscale conversion of [another photograph](https://github.com/zxing/zxing/blob/56b8a9a7b53392097891463023a26c406b422225/core/src/test/resources/blackbox/qrcode-1/15.png) from that revision. The test-only `qr-small-block.png` and `qr-large-block.png` are framed grayscale adaptations of [9.png](https://github.com/zxing/zxing/blob/56b8a9a7b53392097891463023a26c406b422225/core/src/test/resources/blackbox/qrcode-1/9.png) and [15.png](https://github.com/zxing/zxing/blob/56b8a9a7b53392097891463023a26c406b422225/core/src/test/resources/blackbox/qrcode-1/15.png), respectively, from the same revision and license. The test-only `qr-region-histogram.png`, `qr-region-original.png` and `qr-region-framed.png` are grayscale adaptations of [14.png](https://github.com/zxing/zxing/blob/56b8a9a7b53392097891463023a26c406b422225/core/src/test/resources/blackbox/qrcode-1/14.png), [16.png](https://github.com/zxing/zxing/blob/56b8a9a7b53392097891463023a26c406b422225/core/src/test/resources/blackbox/qrcode-1/16.png) and [17.png](https://github.com/zxing/zxing/blob/56b8a9a7b53392097891463023a26c406b422225/core/src/test/resources/blackbox/qrcode-1/17.png), respectively, from the same revision and license. The test-only `qr-region-coarse.png` and `qr-region-medium.png` are framed grayscale adaptations of [19.png](https://github.com/zxing/zxing/blob/56b8a9a7b53392097891463023a26c406b422225/core/src/test/resources/blackbox/qrcode-1/19.png) and [20.png](https://github.com/zxing/zxing/blob/56b8a9a7b53392097891463023a26c406b422225/core/src/test/resources/blackbox/qrcode-1/20.png), respectively, from the same revision and license.

`foldhash` is licensed under the Zlib License (Copyright (c) 2024 Orson Peters).

Build-time-only tools that do not ship in the binary (proc macros and code generation): `g2gen`, `proc-macro2`, `quote`, `serde_derive`, `syn`, `unicode-ident`, `windows-implement`, `windows-interface` — all MIT OR Apache-2.0 (unicode-ident additionally Unicode-3.0).

## Poratake GPUI shell and Rust daemon crates (src/main/app-gpui, src/main/daemon-common, src/main/daemon-linux)

The Poratake GPUI shell and Rust daemon crates directly depend on the following crates. Exact versions and the complete transitive dependency closure are pinned in `src/main/Cargo.lock`, and the license strings below are taken from each crate's Cargo manifest at that version.

The GPUI image pipeline also uses `moxcms` 0.8.1 (BSD-3-Clause OR Apache-2.0) and `png` 0.18.1 (MIT OR Apache-2.0), both already bundled through `image`.

| Crate                      |         Version | License                                                                 |
| -------------------------- | --------------: | ----------------------------------------------------------------------- |
| `anyhow`                   |         1.0.104 | MIT OR Apache-2.0                                                       |
| `ashpd`                    |          0.14.3 | MIT                                                                     |
| `async-io`                 |           2.6.0 | Apache-2.0 OR MIT                                                       |
| `base64`                   |          0.23.1 | MIT OR Apache-2.0                                                       |
| `chrono`                   |          0.4.45 | MIT OR Apache-2.0                                                       |
| `cocoa`                    |          0.26.0 | MIT OR Apache-2.0                                                       |
| `block2`                   |           0.6.2 | MIT                                                                     |
| `dbus`                     |          0.9.12 | Apache-2.0 OR MIT                                                       |
| `dirs`                     |           6.0.0 | MIT OR Apache-2.0                                                       |
| `fontdue`                  |           0.9.4 | MIT OR Apache-2.0 OR Zlib                                               |
| `glib`                     |          0.18.5 | MIT                                                                     |
| `global-hotkey`            |           0.8.0 | Apache-2.0 OR MIT                                                       |
| `gpui`                     |           0.3.0 | Apache-2.0                                                              |
| `herogpui`                 |          0.17.1 | Apache-2.0                                                              |
| `gtk`                      |          0.18.2 | MIT                                                                     |
| `hmac`                     |          0.13.0 | MIT OR Apache-2.0                                                       |
| `image`                    |         0.25.10 | MIT OR Apache-2.0                                                       |
| `libc`                     |         0.2.192 | MIT OR Apache-2.0                                                       |
| `md-5`                     |          0.11.0 | MIT OR Apache-2.0                                                       |
| `objc`                     |           0.2.7 | MIT                                                                     |
| `objc2`                    |           0.6.4 | MIT                                                                     |
| `objc2-foundation`         |           0.3.2 | MIT                                                                     |
| `objc2-user-notifications` |           0.3.2 | Zlib OR Apache-2.0 OR MIT                                               |
| `parking_lot`              |          0.12.5 | MIT OR Apache-2.0                                                       |
| `pipewire`                 |           0.9.2 | MIT                                                                     |
| `raw-window-handle`        |           0.6.2 | MIT OR Apache-2.0 OR Zlib                                               |
| `resvg`                    |          0.49.0 | Apache-2.0 OR MIT                                                       |
| `rfd`                      |          0.15.4 | MIT                                                                     |
| `rodio`                    |          0.22.2 | MIT OR Apache-2.0                                                       |
| `rqrr`                     |          0.10.1 | MIT                                                                     |
| `rusty-opus`               |           1.2.1 | BSD-3-Clause                                                            |
| `rusty_vp9`                |           0.4.0 | Apache-2.0                                                              |
| `sha2`                     |          0.11.0 | MIT OR Apache-2.0                                                       |
| `smallvec`                 |          1.15.2 | MIT OR Apache-2.0                                                       |
| `smol`                     |           2.0.2 | Apache-2.0 OR MIT                                                       |
| `tiny-skia`                |          0.12.0 | BSD-3-Clause                                                            |
| `tray-icon`                |          0.24.2 | MIT OR Apache-2.0                                                       |
| `ureq`                     |           3.4.0 | MIT OR Apache-2.0                                                       |
| `usvg`                     |          0.49.0 | Apache-2.0 OR MIT                                                       |
| `velopack`                 | 1.3.39-g8d2844f | MIT                                                                     |
| `wayland-client`           |         0.31.15 | MIT                                                                     |
| `wayland-protocols`        |         0.32.13 | MIT                                                                     |
| `windows`                  |          0.62.2 | MIT OR Apache-2.0                                                       |
| `xcb`                      |           1.7.1 | MIT                                                                     |
| `zenwebp`                  |           0.5.0 | (AGPL-3.0-only OR LicenseRef-Imazen-Commercial) AND (MIT OR Apache-2.0) |
| `serde`                    |         1.0.230 | MIT OR Apache-2.0                                                       |
| `serde_json`               |         1.0.157 | MIT OR Apache-2.0                                                       |

[HeroGPUI](https://github.com/Porabuild/HeroGPUI) supplies the native shell's shared controls, theme provider, and embedded control icons. `herogpui`, `herogpui-components`, `herogpui-core`, and `herogpui-theme` use the published 0.17.1 crates.io release ([release source](https://github.com/Porabuild/HeroGPUI/tree/v0.17.1), revision `204298dd140522ac5621812a6a609b6f7374cb88`); their registry checksums are locked in `src/main/Cargo.lock`. This revision replaces Poratake's former component patches for focus-ring gutters, accessibility actions, and keyboard press ownership. Poratake no longer vendors or modifies the HeroGPUI crates. The separate GPUI 0.3.0 patches (core, Apple, macOS, Windows, Direct3D 11, and WGPU) remain necessary. `herogpui`, `herogpui-core`, and `herogpui-theme` are licensed Apache-2.0, and `herogpui-components` is licensed Apache-2.0 AND ISC AND MIT because it embeds Lucide icons. The unmodified Apache-2.0 license is bundled as `licenses/HeroGPUI-Apache-2.0.txt`. All four crates ship the same NOTICE file, reproduced here:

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

The Apache-2.0 GPUI family comes from [zed-industries/gpui](https://github.com/zed-industries/gpui/tree/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9) release 0.3.0. The locked crates are `gpui`, `gpui-macros`, `gpui_bench_metrics`, `gpui_derive_refineable`, `gpui_http_client`, `gpui_platform`, `gpui_platform_apple`, `gpui_platform_ios`, `gpui_platform_linux`, `gpui_platform_macos`, `gpui_platform_web`, `gpui_platform_windows`, `gpui_refineable`, `gpui_renderer_d3d11`, `gpui_renderer_wgpu`, `gpui_scheduler`, `gpui_shared_string`, `gpui_sum_tree`, `gpui_util`. Platform-specific crates are linked only for their respective targets. GPUI itself links ICU4X `icu_segmenter` and `icu_segmenter_data` 2.4.0 (Unicode-3.0). On macOS the GPUI crates also link `mach2` 0.6.0 (BSD-2-Clause OR MIT OR Apache-2.0) and `objc2-core-text`, `objc2-core-video`, `objc2-metal`, `objc2-quartz-core`, `objc2-security`, and `objc2-uniform-type-identifiers` 0.3.2 (Zlib OR Apache-2.0 OR MIT).

Poratake retains the upstream copyright and `LICENSE-APACHE` in each of these modified GPUI packages. The SHA-256 values identify the original crates.io archives.

| Vendored package               | Archive SHA-256                                                    | Poratake modifications                                                                                                                                                                                                                                                                                                                                 |
| ------------------------------ | ------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `vendor/gpui`                  | `92c8921628e3982138048a3f759d156040a440ca299c99977a8472e4c311035c` | Preserve fractional image crops, one-pixel images, nested/smooth wheel scrolling, stale hover clearing, streaming in-place image updates, synchronous window creation, and test inspection of logical quads, revealed paths, and accessibility.                                                                                                        |
| `vendor/gpui_platform_apple`   | `40c66e5c761edd470af0006b280667165bc660767e4baf1f426eed6315ee7c52` | Clamp Metal image sampling to atlas tiles, interpolate in premultiplied alpha, support ping-pong in-place streaming texture updates with accurate frame tracking, use compact UI atlas pages, and release parked drawables.                                                                                                                            |
| `vendor/gpui_platform_macos`   | `c824aeadb7d718d6407c7cb61912844a89e948085419446b641af737657d3afd` | Deliver popup mouse movement and entry, support frameless resize, hide standard buttons, activate the app on explicit focus, and park hidden windows.                                                                                                                                                                                                  |
| `vendor/gpui_platform_windows` | `95287a8a84146797f782a341fabb59650cb433cb24c5b02711406c3a5b30b700` | Support PNG and bitmap clipboard formats, dialog COM lifetime, hidden windows, frame scheduling, resize and pointer handling, activation, and safe destruction.                                                                                                                                                                                        |
| `vendor/gpui_renderer_d3d11`   | `45d177a9bb51b2ce8ec40209b89bee463d9571e4cb6844546ee8455512e07447` | Clamp Direct3D image sampling, interpolate in premultiplied alpha, support in-place streaming texture updates, reduce atlas allocation, trim idle resources, and fall back to WARP.                                                                                                                                                                    |
| `vendor/gpui_renderer_wgpu`    | `4e18c61ed6fc8c58788a14d847138a601f80e35298c7a51c03e5063624ab1a60` | Preserve fractional sprite source bounds, clamp and premultiply-interpolate atlas sampling in WGSL, upload in-place streaming textures directly via `queue.write_texture` with validated upload sizes and a bounded reusable swizzle scratch buffer, split 512px non-image / 1024px image packed atlas pages, and remove the dead `before_frame` hook. |

The GPUI migration also changes these transitive packages in the locked graph, including target-specific and test dependencies.

- Apache-2.0 — `borsh-derive` 1.9.0.
- Apache-2.0 WITH LLVM-exception OR MIT OR Apache-2.0 — `rustix` 1.1.6.
- BSD-3-Clause — `tiny-skia` 0.12.0, `tiny-skia-path` 0.12.0.
- MIT — `ashpd` 0.14.3, `fontdb` 0.24.0, `harfrust` 0.12.0, `imagesize` 0.15.0, `mio` 1.2.4, `oo7` 0.7.3, `taffy` 0.16.1, `tokio` 1.54.2, `wayland-client` 0.31.15, `wayland-protocols` 0.32.13, `zbus` 6.9.0, `zbus_macros` 6.10.0, `zbus_utils` 6.2.1, `zed-scap` 0.3.0, `zed-xim` 0.3.0, `zed-xim-ctext` 0.3.0, `zed-xim-parser` 0.3.0, `zgvariant` 2.0.0, `zgvariant_derive` 2.0.0, `zocket` 0.2.3, `zoter` 0.3.0, `zruntime` 0.2.5.
- MIT OR Apache-2.0 — `aes` 0.9.4, `async-task` 4.8.0, `bit-set` 0.11.1, `bit-vec` 0.10.2, `bitflags` 2.13.2, `block-padding` 0.4.2, `borsh` 1.9.0, `cbc` 0.2.1, `cipher` 0.5.2, `core_detect` 1.0.0, `cpubits` 0.1.1, `hkdf` 0.13.0, `inout` 0.2.6, `naga` 31.0.1, `naga-types` 31.0.1, `pastey` 0.2.3, `pbkdf2` 0.13.0, `proptest` 1.12.0, `proptest-macro` 0.6.0, `rand_xorshift` 0.5.0, `resvg` 0.49.0, `socket2` 0.6.5, `unicode-properties` 0.1.3, `usvg` 0.49.0, `wgpu` 31.0.1, `wgpu-core` 31.0.1, `wgpu-core-deps-apple` 31.0.1, `wgpu-core-deps-emscripten` 31.0.1, `wgpu-core-deps-linux-android-bsd` 31.0.1, `wgpu-core-deps-wasm` 31.0.1, `wgpu-core-deps-windows` 31.0.1, `wgpu-hal` 31.0.1, `wgpu-naga-bridge` 31.0.1, `wgpu-sync` 31.0.1, `wgpu-types` 31.0.1, `zed-font-kit` 0.3.0.
- MIT OR Apache-2.0 OR Zlib — `glow` 0.18.0, `macro_rules_attribute` 0.2.3, `macro_rules_attribute-proc_macro` 0.2.3.

`rfd` is vendored as `vendor/rfd` from the published 0.15.4 archive (SHA-256 `ef2bee61e6cffa4635c72d7d81a84294e28f0930db0ddcb0f66d10244674ebed`). Poratake corrects the macOS dialog's starting-directory URL so the suggested filename is set separately, and presents panels windowlessly via `beginWithCompletionHandler` when no visible parent window exists instead of attaching sheets to hidden off-screen windows. The original MIT license is retained in `vendor/rfd/LICENSE`.

HeroGPUI also introduces ICU4X calendar and date/time components and compiled locale data: `icu_calendar` 2.4.0, `icu_calendar_data`, `icu_datetime`, `icu_datetime_data`, `icu_decimal`, `icu_decimal_data`, `icu_locale`, `icu_locale_data`, `icu_locale_fallback`, `icu_locale_fallback_data`, `icu_plurals`, `icu_plurals_data`, `icu_time` 2.4.0, `icu_time_data` 2.4.0, and `icu_pattern` 0.5.1 (Unicode-3.0). Local time and locale detection use `jiff`/`jiff-static` 0.2.35, `jiff-core` 0.1.0, `jiff-tzdb` 0.1.8, and `jiff-tzdb-platform` 0.1.3 (MIT OR Unlicense).

`tray-icon` pulls in `dpi` 0.1.2 (Apache-2.0 AND MIT).

On Linux, `tray-icon` uses its GTK/AppIndicator backend. The locked runtime closure adds `atk`/`atk-sys` 0.18.2, `cairo-rs` 0.18.5/`cairo-sys-rs` 0.18.2, `gdk`/`gdk-sys` 0.18.2, `gdk-pixbuf` 0.18.5/`gdk-pixbuf-sys` 0.18.0, `gio` 0.18.4/`gio-sys` 0.18.1, `glib` 0.18.5/`glib-sys` 0.18.1, `gobject-sys` 0.18.0, `gtk`/`gtk-sys` 0.18.2, and `pango` 0.18.3/`pango-sys` 0.18.0 (all MIT); `libappindicator`/`libappindicator-sys` 0.9.0 (Apache-2.0 OR MIT); and `libloading` 0.7.4 (ISC). Its build-only closure adds `cfg-expr` 0.15.8, `field-offset` 0.3.6, `proc-macro-crate` 1.3.1 and 2.0.0, `proc-macro-error`/`proc-macro-error-attr` 1.0.4, `system-deps` 6.2.2, and `toml_edit` 0.19.15 and 0.20.7 (MIT OR Apache-2.0); `gtk3-macros` 0.18.2 and `glib-macros` 0.18.5 (MIT); `target-lexicon` 0.12.16 (Apache-2.0 WITH LLVM-exception); and `version-compare` 0.2.1 and `winnow` 0.5.40 (MIT).

On Linux, `poratake-daemon-linux` captures and presents exact physical X11 frames through `xcb`, captures Wayland through its own ScreenCast portal client and PipeWire stream, reads Wayland output geometry and draws click-through recording outlines through `wayland-client` 0.31.15, `wayland-protocols` 0.32.13, and `wayland-protocols-wlr` 0.3.12 (MIT), and uses an event-driven GTK runtime for timer control, camera preview, and printing. The portal client uses `ashpd` 0.14.3 with its `async-io` backend and the `zbus` 6.9.0 D-Bus stack. The Wayland runtime closure adds `pipewire`/`pipewire-sys`/`libspa`/`libspa-sys` 0.9.2 (MIT), `cookie-factory` 0.3.3 (MIT), and `nix` 0.30.1 (MIT). Its build closure adds `annotate-snippets` 0.11.5 (Apache-2.0 OR MIT), `bindgen` 0.72.1 (BSD-3-Clause), `cfg-expr` 0.20.11 (MIT OR Apache-2.0), `convert_case` 0.8.0 / 0.10.0 / 0.11.0 (MIT), `itertools` 0.13.0 / 0.14.0 (MIT OR Apache-2.0), `system-deps` 7.0.8 (MIT OR Apache-2.0), `target-lexicon` 0.13.5 (Apache-2.0 WITH LLVM-exception), and `unicode-width` 0.2.2 (MIT OR Apache-2.0).

The application requests PNG, JPEG, WebP, and GIF codecs from `image`, while GPUI (`gpui` 0.3.0) also enables its BMP, DDS, OpenEXR, Farbfeld, Radiance HDR, ICO, PNM, QOI, TGA, TIFF, and WebP codecs. The locked closure therefore includes `exr` 1.74.2 (BSD-3-Clause), `image-webp` 0.2.4 (MIT OR Apache-2.0), `qoi` 0.4.1 (MIT OR Apache-2.0), and `tiff` 0.11.3 (MIT). The GIF codec pulls in `gif` 0.14.2 and `weezl` 0.1.12 (both MIT OR Apache-2.0) and `color_quant` 1.1.0 (MIT).

On Linux, the GPUI shell reads the compositor's logical output geometry through `wayland-client` 0.31.15 (MIT) with the `xdg-output` unstable protocol from `wayland-protocols` 0.32.13 (MIT).

`tiny-skia` is the shell's software rasterizer. The image editor's export and the video editor's frame composition draw through it, which is what keeps a saved file identical to the on-screen preview. It pulls in `tiny-skia-path` 0.12.0 (BSD-3-Clause), `strict-num` 0.1.1 (MIT) and `arrayref` 0.3.9 (BSD-2-Clause). `usvg`/`resvg` render the recorded pointer, whose artwork is the same SVG markup the renderer draws; they pull in `svgtypes` 0.16.1, `simplecss` 0.2.2, `roxmltree` 0.21.1 and `kurbo` 0.13.1 (all Apache-2.0 OR MIT) plus `fontdb` 0.24.0, `harfrust` 0.12.0 and `imagesize` 0.15.0 (all MIT).

`ureq` performs the cloud uploads. It is built with `--no-default-features --features rustls`, which pulls in `ureq-proto` 0.6.1 (MIT OR Apache-2.0), `rustls` 0.23.46 (Apache-2.0 OR ISC OR MIT) with its `ring` 0.17.14 crypto provider (Apache-2.0 AND ISC) and `rustls-webpki` 0.103.16 (ISC), and the `webpki-roots` 1.0.11 trust store (CDLA-Permissive-2.0). `hmac` and `sha2` implement the AWS Signature Version 4 signing the S3-compatible provider requires; uploads go only to the user's own storage, never to Capty infrastructure.

`fontdue` rasterizes the editor's text annotations, the video captions and the keyboard overlay for export. No font is bundled: it loads the platform UI font already installed on the machine (Segoe UI, Georgia, Consolas or Comic Sans MS on Windows; the San Francisco, Georgia, Menlo and Comic Sans MS equivalents on macOS; DejaVu on other systems), so the exported image matches the on-screen preview without redistributing any typeface.

On Windows, the GPUI shell decodes and encodes video with the operating system's own Media Foundation, reached through the `windows` crate. On macOS, the GPUI shell uses the LGPL-configured FFmpeg binary described above. The Linux shell uses FFmpeg and the Linux daemon handles X11 recording. See [Linux support](docs/omarchy.md) for Wayland limitations.

Poratake embeds Lucide v1.32.0 icon paths in `src/main/app-gpui/src/ui/icons_data.rs`. The app also embeds its tray artwork derived from Lucide in `public/tray-icon.png` and `src/main/app-gpui/src/system/tray/recording-icon.png`. The Lucide and Feather licenses are reproduced above.

## Sounds

Poratake synthesizes all bundled sound effects procedurally without external samples using only the Python standard library: `public/sounds/capture.wav` (PCM mono, 44,100 Hz, 16-bit signed WAV, 240 ms) via `scripts/generate-capture-sound.py`, and the twelve mechanical keyboard switch WAV recordings under `public/sounds/keyboard/` (`cherry-blue/press-1.wav` through `press-4.wav`, `cherry-brown/press-1.wav` through `press-4.wav`, and `cherry-red/press-1.wav` through `press-4.wav`, PCM mono, 48,000 Hz, 16-bit signed WAV) via `scripts/generate-keyboard-sounds.py`. These generator scripts (maintained as the preferred source form) and generated WAV files are first-party Poratake assets distributed under the repository license (GNU AGPL-3.0-only, `LICENSE`) and bundled in macOS, Windows, and Linux packages.
