---
name: poratake-optimisation
description: 'Rules for performance, memory and media-pipeline changes in Poratake. Use before optimising anything, and before changing video encoding, decoding, export, preview, recording, replay, caches, thread pools or CI timing. Keywords: optimise, performance, slow, CPU, memory, benchmark, encoder, decoder, Media Foundation, bitrate, GOP, B-frames, prefetch, DXVA.'
---

# Optimising Poratake

A faster build that shows the wrong frame, or that breaks a platform you did not run, is a regression.

## Before changing code

1. Take an inventory. For each candidate give the file and line, what it costs today, how often it runs, and whether the cost is measured or estimated. Sort by value.
2. Show the list to the user and wait for their answer. If `main` is red, say so first: a baseline that already fails cannot prove anything.
3. Reproduce the cost with a benchmark. If it does not show up, drop the item and say so.

## Measuring

- Use a release build and realistic data on a quiet machine.
- Run old and new alternately, at least five times each. Record elapsed time, CPU time and peak memory.
- Keep a change only when the gain is larger than the spread between runs. Otherwise undo it and report it.

## Changing

- Make one change at a time, in its own commit. Do not mix optimisations with features or fixes: a mixed commit cannot be bisected or reverted.
- Behaviour stays the same. Compare complete outputs of the old and new code on the same input, and add a test for each edge case you find.
- Before changing a stored file, cache or protocol format, check what older versions do with the new data.
- Treat a failing test as a finding. Change its expectation only when the behaviour change is intended, and tell the user which expectation moved and why.

## Patterns that cost time or memory here

- Filling a new, empty `Pixmap` with a translucent colour: set `BlendMode::Source`. The default blends every pixel and took 86 ms at 4K.
- Requesting an animation frame to follow a background value: notify from a bounded channel when the visible value changes. `needs_frame` redraws at the display rate, up to 360 times a second.
- Streaming a request body with a fixed `Content-Length`: return an error if the source ends early. `ureq` spins forever on a short body.
- Passing an image through without re-encoding it: check the profile, bit depth, text chunks and DPI, because the re-encode used to normalise them.
- Holding decoded media in a function that then waits for another process: prepare it in its own function so the memory is freed first.

## Media pipeline

Your GPU hides failures. Media Foundation picks a hardware encoder and decoder when one exists. CI runners and some users get Microsoft's software ones, which react differently to the same attributes.

- Run the export and preview tests with hardware and with software encoding. For the software run, temporarily set `MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS` to 0 in `open_writer` in `src/main/app-gpui/src/video/encoder.rs`, then revert it. On a PC with an NVIDIA GPU, `camera_ranges_and_zoom_export_the_preview_across_a_cut` misses its colour limit in that mode (3.03 to 3.63 against 3.0), and did so before 21b87eb8. Compare it with the previous commit instead of raising the limit.
- When you set an H.264 profile, also set `CODECAPI_AVEncMPVDefaultBPictureCount` to 0. With High profile alone the software encoder emits B-frames and the first frame starts one frame late, so preview and export show the previous picture.
- After changing encoder attributes, check that the first timestamp is 0 and that there are no B-frames:

```bash
ffprobe -v error -select_streams v -show_entries stream=profile,has_b_frames,start_pts output.mp4
```

- Export and record 64×64 frames on a PC with a GPU as well. NVIDIA's H.264 encoder refuses frames narrower than 146 px or shorter than 50 px. When the writer has a D3D manager, Windows then picks Microsoft's own GPU encoder (`VEN_1414`), which accepts the format and fails on the first frame. `vendor_encoder_refused` detects this so the writer can be reopened without the manager. The software encoder then reads D3D textures on its own thread, so the device needs multithread protection. CI has no GPU and does not cover this.
- Preview and saved video must match, including zoom, trims, cuts and composited layers.
- Repeat a failing test under parallel load before calling it flaky.

## Other platforms

- Code used on one platform must compile without warnings on the others. An enum field read only by the Windows backend fails Clippy on macOS and Linux as dead code. Put the variant and its sender behind the same `cfg` as the reader.
- After changing shared code that has `cfg` branches, search every use of the changed item in each platform's `mod backend`.
- State which systems you could not check. Do not describe them as passing.

## Before handing over

1. Run the workspace tests with nextest, Clippy with `-D warnings` (also with `--features poratake-gpui/parity`), `cargo fmt --check` and `bun run checks`.
2. Remove temporary switches, and confirm that `git diff` contains only the intended change.
3. Report before, after, spread and number of runs for each change, what was tried and undone, which checks ran on which systems, and what was not tested.
4. Commit, push or open a pull request only when the user asks. After a push, a change is finished when every job in `.github/workflows/checks.yml` is green.
