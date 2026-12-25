# HeroGPUI and vendored GPUI policy

Poratake uses two different dependency models for its Rust UI stack. Treating
them the same causes fixes to land in the wrong repository or be lost during an
upgrade.

## Ownership model

| Dependency | Source of truth                  | How Poratake consumes it                                        |
| ---------- | -------------------------------- | --------------------------------------------------------------- |
| HeroGPUI   | `github.com/Porabuild/HeroGPUI`  | Exact crates.io pin `herogpui = "=0.17.1"`                      |
| GPUI       | `github.com/zed-industries/gpui` | Official crates.io release `0.3.0` with selected path overrides |

HeroGPUI is not vendored. Its component, theme, builder, test-support, and
facade behavior must be changed in the HeroGPUI repository. Never copy HeroGPUI
sources into Poratake to make a local correction.

Poratake vendors these published GPUI packages. The remaining support crates, including `gpui_platform`, come from crates.io.

- `vendor/gpui`
- `vendor/gpui_platform_apple`
- `vendor/gpui_platform_macos`
- `vendor/gpui_platform_windows`
- `vendor/gpui_renderer_d3d11`
- `vendor/gpui_renderer_wgpu`

Separate from the GPUI patchset, `src/main/Cargo.toml` also carries a
`[patch.crates-io]` path override for `vendor/rfd`, the native file-dialog
crate. That override is not part of the GPUI version alignment.

## Why the GPUI patchset exists

HeroGPUI pins GPUI exactly. Cargo package identity matters. Even two copies
built from identical sources can produce incompatible types. Poratake keeps
the published names and versions and substitutes the six packages above via
`[patch.crates-io]` in `src/main/Cargo.toml`.

That substitution applies to the entire dependency graph, including HeroGPUI.
It lets Poratake carry framework and platform corrections without waiting for
a new GPUI release or a HeroGPUI release, while keeping one GPUI type identity.

The vendored copies are a downstream patchset, not pristine crates. Every
intentional difference must be treated as a patch that has to survive the next
`gpui` refresh.

## Required workflow for fixes

1. Classify the root cause before editing:
   - HeroGPUI component, theme, or facade behavior belongs in HeroGPUI.
   - GPUI windowing, rendering, input, accessibility, platform, or framework
     behavior belongs in the vendored GPUI patchset.
   - Poratake capture, window lifecycle, state, or product behavior belongs in
     `src/main/app-gpui`.
2. For HeroGPUI bugs, fix and test in `Porabuild/HeroGPUI`, publish the release,
   then update the exact pin in Poratake. Keep the `gpui` version in
   `src/main/app-gpui/Cargo.toml` in lockstep with the GPUI version required by
   that HeroGPUI release.
3. For GPUI framework/platform bugs, fix the vendored crate directly. Do not
   add a Poratake-side wrapper that only hides the framework defect.
4. When the GPUI behavior is clearly wrong upstream, also prepare the equivalent
   patch against the upstream GPUI source. The
   vendored patch protects Poratake until a future `gpui` snapshot contains
   it.
5. Update the patch inventory in this document in the same commit as every new
   intentional vendored difference. Include the purpose, files, and upstream
   status. A future upgrader must be able to distinguish intentional patches
   from upstream drift.
6. Do not relax the exact `gpui` pin or mix versions. HeroGPUI, the direct
   `gpui` dependency, and the vendored crates must describe one coherent
   GPUI snapshot.

## Current base snapshot

HeroGPUI `0.17.1` uses GPUI `0.3.0` from
`zed-industries/gpui@531fd5df2f7fb9c6f8406f885c5254dfa5755ba9`.
The previous base was the unofficial `gpui-pre 0.3.11` snapshot of
`zed@f816e1f9263e3a8ef63c4baaa02e1441ce1c6038`.

The switch to official crates separated the D3D11 renderer from Windows
windowing. GPUI now handles device invalidation, resize and path rendering
without the old multisample path textures. Retire the old per-renderer
path-texture allocation and reclamation patches. Use the upstream AccessKit
activation simulator, image eviction at frame boundaries and Metal binding
generation. Keep the existing image cropping and sampling changes on the new
clipped sprite geometry.

## Current downstream patch inventory

This inventory is grouped by behavior. When editing one of these areas, compare
the exact file diff before assuming every hunk still belongs to the group.

| Patch                                             | Main files                                                                                                                                                                                                                                                                            | Purpose                                                                                                                                                                                                                                                                                                                                                                                                                                                      | Upstream status                                                                               |
| ------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | --------------------------------------------------------------------------------------------- |
| Synchronous window creation                       | `gpui/src/app.rs`                                                                                                                                                                                                                                                                     | Expose GPUI's synchronous window constructor with the same shutdown guard for capture setup and registry updates                                                                                                                                                                                                                                                                                                                                             | Poratake integration                                                                          |
| Test observation                                  | `gpui/src/scene.rs`, `gpui/src/window.rs`, `gpui/src/app/headless_app_context.rs`, `gpui/src/platform/test/platform.rs`                                                                                                                                                               | Preserve logical quad bounds through renderer splitting and replay, advance scene animations before headless screenshots, inspect atlas entries and record revealed paths                                                                                                                                                                                                                                                                                    | Test support only                                                                             |
| Accessibility test hooks                          | `gpui/src/app/test_context.rs`, `gpui/src/platform/test/window.rs`                                                                                                                                                                                                                    | Expose AccessKit activation, tree updates, and actions to visual tests                                                                                                                                                                                                                                                                                                                                                                                       | Test-support enhancement; not yet upstream                                                    |
| Sprite and image edge correctness                 | `gpui/src/scene.rs`, `gpui/src/window.rs`, `gpui/src/elements/img.rs`, `gpui_platform_apple/src/shaders.metal`, `gpui_renderer_d3d11/src/shaders.hlsl`, `gpui_renderer_wgpu/src/shaders.wgsl`, `gpui_renderer_wgpu/src/shaders_webgl.wgsl`, `gpui_renderer_wgpu/src/wgpu_renderer.rs` | Skip empty images, preserve fractional source rectangles, clamp atlas sampling, and filter/premultiply image edges correctly for captures and previews across Metal, D3D11, and Linux wgpu                                                                                                                                                                                                                                                                   | Candidate for upstream after separating the platform-independent parts                        |
| Metal memory and parked-window lifecycle          | `gpui_platform_apple/src/metal_atlas.rs`, `metal_renderer.rs`, `gpui_platform_macos/src/window.rs`                                                                                                                                                                                    | Use two drawables, start non-image atlas pages at 512 × 512, stop hidden display links, and recreate the tiny Metal layer used by hidden parked windows                                                                                                                                                                                                                                                                                                      | Partly Poratake-specific parking behavior; memory pieces may be upstreamable                  |
| macOS popup mouse movement                        | `gpui_platform_macos/src/events.rs`, `gpui_platform_macos/src/window.rs`                                                                                                                                                                                                              | Deliver mouse-entered movement and enable mouse-moved events in popup panels so hover works                                                                                                                                                                                                                                                                                                                                                                  | Generic framework candidate                                                                   |
| macOS frameless window behavior                   | `gpui_platform_macos/src/window.rs`                                                                                                                                                                                                                                                   | Keep frameless windows resizable when requested and hide traffic-light controls when no titlebar exists                                                                                                                                                                                                                                                                                                                                                      | Generic framework candidate                                                                   |
| macOS application activation                      | `gpui_platform_macos/src/platform.rs`, `gpui_platform_macos/src/window.rs`                                                                                                                                                                                                            | Activate the owning application before making an explicitly activated window key, allowing accessory-app popup panels to become/resign key                                                                                                                                                                                                                                                                                                                   | Generic framework fix; Zed patch prepared at `docs/patches/zed-macos-window-activation.patch` |
| Windows clipboard image interoperability          | `gpui_platform_windows/src/clipboard.rs`                                                                                                                                                                                                                                              | Read and write image clipboard data through PNG/DIB/DIBV5 conversions, including `CF_DIBV5` output, stop clipboard enumeration on zero terminator, and pass the `HDROP` handle rather than the locked pointer to `DragQueryFileW`                                                                                                                                                                                                                            | Generic framework candidate                                                                   |
| Windows shell dialogs                             | `gpui_platform_windows/src/dialog.rs`, `platform.rs`, `util.rs`                                                                                                                                                                                                                       | Initialize COM on the dialog thread, balance apartment lifetime, and free `SIGDN_FILESYSPATH` strings in `file_open_dialog`/`file_save_dialog`                                                                                                                                                                                                                                                                                                               | Generic framework candidate                                                                   |
| Windows DirectX resilience and memory use         | `gpui_renderer_d3d11/src/directx_devices.rs`, `directx_atlas.rs`, `directx_renderer.rs`                                                                                                                                                                                               | Fall back to WARP at session creation, trim without clearing bound pipeline state, preserve DirectComposition across device-lost retries, reject mismatched upload buffers before allocation, pop `free_list` only after SRV creation, and allocate smaller atlas pages                                                                                                                                                                                      | Mixed generic fixes and Poratake-specific memory policy                                       |
| Windows hidden/staging window and frame lifecycle | `gpui_platform_windows/src/events.rs`, `platform.rs`, `window.rs`, `vsync.rs`, `dispatcher.rs`                                                                                                                                                                                        | Preserve initial placement, draw app-cloaked staging frames before reveal, skip redraws for hidden, minimized and shell-cloaked windows, resize on restore from minimized, defer re-entrant device-lost recovery, reset `wake_posted` on `PostMessageW` error, and guard `retrieve_duration` and `resolve_dwm_interval` against zero, degenerate, or Hz-scale refresh denominators                                                                           | Mixed generic fixes and Poratake-specific warm-window behavior                                |
| Windows popup input and activation                | `gpui_platform_windows/src/events.rs`, `window.rs`                                                                                                                                                                                                                                    | Restore popup hover/outside-click behavior, support resizable popups, avoid spurious Alt input when normal foreground activation succeeds, clear hover on pointer exit, and guard and clamp IME composition length/alignment/cursor queries against negative or truncated `ImmGetCompositionStringW` results                                                                                                                                                 | Mostly generic framework candidates                                                           |
| Windows window destruction safety                 | `gpui_platform_windows/src/window.rs`, `events.rs`, `platform.rs`                                                                                                                                                                                                                     | Use weak drag-drop references, gate `DragOver`/`DragLeave`/`Drop` on accepted `DragEnter`, guard partial window initialization (HWND, drag-drop, modal parent enablement), revoke drag-drop on external `WM_DESTROY`, validate `TYMED_HGLOBAL` and always release `STGMEDIUM` in `DragEnter` with `DROPEFFECT_NONE` on failure, drop COM/DXGI helpers before `OleUninitialize`, clear callbacks on drop, and avoid destroying already-invalid window handles | Generic framework candidate                                                                   |
| Nested scroll chaining and smooth wheel scrolling | `gpui/src/elements/mod.rs`, `smooth_scroll.rs`, `div.rs`, `list.rs`, `uniform_list.rs`                                                                                                                                                                                                | Consume scroll events with `prevent_default` only when a container scrolls so nested containers chain inner-first, and smoothly interpolate discrete pointer wheel events                                                                                                                                                                                                                                                                                    | Generic framework fix; upstream patch at `docs/patches/gpui-nested-and-smooth-scroll.patch`   |
| Stale hover state clearing                        | `gpui/src/elements/div.rs`                                                                                                                                                                                                                                                            | Clear `InteractiveElementState::hover_state` fields when `hover_style` or `group_hover_style` is removed so re-attaching hover never leaks stale text color until mouse move                                                                                                                                                                                                                                                                                 | Generic framework fix; upstream patch at `docs/patches/gpui-clear-stale-hover-state.patch`    |
| Streaming in-place image updates                  | `gpui/src/assets.rs`, `gpui/src/platform.rs`, `gpui/src/window.rs`, `gpui_renderer_d3d11/src/directx_atlas.rs`, `gpui_renderer_wgpu/src/wgpu_atlas.rs`, `gpui_renderer_wgpu/src/wgpu_renderer.rs`, `gpui_platform_apple/src/metal_atlas.rs`                                           | Reuse dedicated GPU atlas textures in place via `AtlasBackend::insert_streaming` (including below 512px, with Metal ping-pong tracking upcoming frame ids on insert/update/bind; direct `queue.write_texture` uploads, validated buffer sizes, 512px non-image / 1024px image packed pages, bounded swizzle scratch shrinking on dedicated removal, and no dead `before_frame` call on wgpu) for streaming BGRA video previews                               | Poratake performance enhancement; generic upstream candidate                                  |
| Apple test asset fallback                         | `gpui_platform_apple/src/text_system.rs`                                                                                                                                                                                                                                              | Load the optional Zed monorepo `Lilex-Regular.ttf` font at runtime in tests so `gpui_platform_apple` unit tests (including `metal_atlas::tests`) compile and run in crates.io/vendored workspaces without bundling extra font assets                                                                                                                                                                                                                         | Test support only                                                                             |

The exact current delta is authoritative. Before upgrading,
generate the real diff as described below and reconcile every hunk.

## Upgrading GPUI

Do not upgrade GPUI merely because a newer `gpui` exists. HeroGPUI must
first support and pin that version. Once a coherent target version exists:

1. Record the old version, target version, and matching source revisions from
   the packages’ `.cargo_vcs_info.json` files.
2. Download pristine copies of the old crates:

   ```bash
   base=0.3.0
   rm -rf /tmp/gpui-pristine-$base
   mkdir -p /tmp/gpui-pristine-$base
   for crate in gpui gpui_platform_apple gpui_platform_macos gpui_platform_windows gpui_renderer_d3d11 gpui_renderer_wgpu; do
     mkdir -p "/tmp/gpui-pristine-$base/$crate"
     curl -L --fail "https://crates.io/api/v1/crates/$crate/$base/download" \
       -o "/tmp/gpui-pristine-$base/$crate.crate"
     tar -xzf "/tmp/gpui-pristine-$base/$crate.crate" \
       -C "/tmp/gpui-pristine-$base/$crate" --strip-components=1
   done
   ```

3. Diff each vendored crate against the pristine old crate:

   ```bash
   for crate in gpui gpui_platform_apple gpui_platform_macos gpui_platform_windows gpui_renderer_d3d11 gpui_renderer_wgpu; do
     git diff --no-index --stat \
       "/tmp/gpui-pristine-$base/$crate/src" "vendor/$crate/src"
   done
   ```

4. Reconcile every hunk with the inventory above. Drop hunks that were merged
   upstream, forward-port hunks still needed, and update the inventory for any
   changed upstream status.
5. Replace the vendored crate contents with the target snapshot and reapply the
   surviving intentional patches. Do not copy generated `.crate` metadata or
   unrelated files blindly.
6. Update the exact pins in `src/main/Cargo.toml`, `src/main/app-gpui/Cargo.toml`,
   and the lockfile through Cargo. Keep HeroGPUI's required GPUI version exact.
7. Run formatting, clippy, and the full GPUI test suite. Then run platform smoke
   tests for tray menus, capture overlay reuse, window activation, clipboard
   images, and memory idle behavior on macOS and Windows.

## Preparing an upstream patch

Check the repository and source path in the published crate metadata. Patch
the original sources and keep normalized Cargo manifests out of upstream
diffs. Use the equivalent Zed source for older snapshots. Keep patches minimal
and include regression tests where possible. Store unsubmitted patches in
`docs/patches/` and link them from the inventory.
