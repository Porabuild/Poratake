# Poratake on Omarchy 4.5

Omarchy 4.5 runs Arch Linux on Hyprland, on x86_64 and aarch64. Poratake ships
Linux x64 and arm64 archives for that session, starting with the first GPUI
release. Earlier releases have no Linux assets.

## Requirements

Omarchy 4.5 ships Hyprland, the ScreenCast portal, and the bar. Poratake also
uses `ffmpeg` for recording and export and `wl-clipboard` for clipboard file
handoff; the installer warns when either is missing. Install them with
`sudo pacman -S ffmpeg wl-clipboard`.

## Install

The installer downloads the latest release, verifies the SHA-512 published in
`latest-linux.yml`, installs under `~/.local/opt/poratake`, and adds a desktop
entry. It does not need root.

```sh
curl -fsSL https://raw.githubusercontent.com/Porabuild/Poratake/main/packaging/omarchy/install.sh -o install-poratake.sh
bash install-poratake.sh
```

To install a specific release or directory:

```sh
bash install-poratake.sh --version 1.0.6
bash install-poratake.sh --install-dir "$HOME/Applications/Poratake"
```

## Start on login

**Settings → General → Start on login** is on by default. On Hyprland the app
writes a managed block to `~/.config/hypr/autostart.conf`:

```conf
# >>> Poratake start on login
exec-once = uwsm-app -- /home/you/.local/opt/poratake/poratake-gpui
# <<< Poratake start on login
```

On Hyprland the app removes its XDG autostart entry and uses only this block,
so the session does not launch it twice. Disabling the setting removes the
block and leaves the rest of the file alone. The block needs an executable path
without spaces; the default install path satisfies that.

## Keybindings

When the desktop's XDG Desktop Portal exposes `org.freedesktop.portal.GlobalShortcuts`, Poratake registers its shortcut bindings directly through the portal session on Wayland. On compositors where `GlobalShortcuts` is unavailable (such as Hyprland without a portal shortcuts frontend), Poratake's shortcut recorder stays disabled; add bindings to `~/.config/hypr/bindings.conf` instead, then run `hyprctl reload`:

```conf
bindd = SUPER SHIFT, S, Poratake area capture, exec, /home/you/.local/opt/poratake/poratake-gpui --intent capture-area
bindd = SUPER SHIFT, A, Poratake all-in-one, exec, /home/you/.local/opt/poratake/poratake-gpui --intent all-in-one
bindd = SUPER SHIFT, H, Poratake history, exec, /home/you/.local/opt/poratake/poratake-gpui --intent history
bindd = SUPER SHIFT, P, Poratake settings, exec, /home/you/.local/opt/poratake/poratake-gpui --intent open-settings
```

The install command prints the same lines with the chosen install directory.
Other intent ids include `capture-screen`, `capture-window`, `capture-text`,
`scan-qr-code`, `timer-capture`, `scroll-capture`, `record-area`,
`record-screen`, `record-window`, `open-in-editor`, and `open-in-video-editor`.
An intent that the current session does not support shows a "Not available"
toast instead of failing silently.

## Wayland Capabilities

Screen and area screenshots were exercised on Omarchy 4.6.0-rc1 in a virtual
machine with one 1920×1200 output at scales 1, 1.25, and 2. Multi-monitor and
additional Wayland portal features are now wired cleanly and await final live
desktop verification:

- Screen and area screenshots through the ScreenCast portal across single or
  multiple `xdg_output` monitors
- Window screenshots (`capture-window`) on Hyprland and Sway via compositor IPC
  window discovery with ScreenCast fallback
- Display selector, timer capture, freeze screen, and color picker (backed by
  non-interactive `org.freedesktop.portal.Screenshot` with ScreenCast fallback)
- Screen, area, and window recording (`record-screen`, `record-area`,
  `record-window`) through PipeWire ScreenCast:
  - PipeWire DMA-BUF capture with DRM format modifier negotiation (direct linear
    `mmap` plus runtime-loaded EGL/GLES2 import for tiled and compressed GPU
    modifiers, falling back automatically to `MemFd` / `MemPtr` buffers)
  - Wayland window recording via the ScreenCast portal (`SourceKind::Window`,
    with compositor IPC window picking on Hyprland and Sway)
  - `SPA_META_Cursor` pointer tracking (`cursor.json` sidecar), live circular
    V4L2 camera preview (`camera-preview`) sharing the camera stream with
    `camera.mov` recording, click-through `wlr-layer-shell` recording outline
    overlay (`recording-overlay`), and PipeWire/V4L2 microphone and camera
    device discovery + level metering (`media-devices`)
- Native in-process PipeWire audio capture (48 kHz stereo PCM, with automatic
  FFmpeg PulseAudio fallback) supporting glitch-free pause/resume, muxed audio
  in Direct mode, separate `system.m4a` / `mic.m4a` / `camera.mov` tracks in
  Studio mode, and live mid-recording system-audio, microphone, and camera
  toggles
- Multi-codec hardware recording (`AV1`, `HEVC`, and `H.264` via `NVENC`,
  `VA-API`, `Vulkan`, or `QSV`, with automatic `libx264` software fallback) and
  both **Direct** (ready-to-share `MP4` or `MKV` with muxed audio) and
  **Studio** (multi-track `.poratake` project bundle) recording modes from the
  recording toolbar's Video settings modal
- Instant Replay (`instant-replay`), including `active-window` tracking on
  Hyprland and Sway via background compositor IPC polling and PipeWire
  ScreenCast crop/letterboxing
- The screenshot editor, all-in-one panel, history (with native FFmpeg video
  thumbnails), pin, print, and video editor
- Application-level global shortcuts when the desktop exposes
  `org.freedesktop.portal.GlobalShortcuts` (or Hyprland bindings otherwise)
- Single instance, file handoff, cloud upload, and theme following
- aarch64 and x86_64 builds

The optional capture sound uses local audio playback on Wayland. The Linux
package includes `sounds/capture.wav`.

Local transcription runs in the video editor on files already on disk, so it
does not need the ScreenCast portal. Releases bundle CPU `whisper` and optional
GPU-accelerated `whisper-vulkan` (with automatic CPU fallback) for x86_64 and
aarch64; speech models are downloaded on first use. OCR uses the bundled
Tesseract engine with English included and downloads missing `tessdata_fast`
4.1.0 language files on demand into `~/.config/poratake/tessdata/`.

## Notes & X11 Capabilities

- **Sharing prompt:** the first ScreenCast capture or window recording shows the
  desktop's sharing prompt. Answer it within a minute; otherwise the capture
  fails and the prompt stays open, so close it and capture again. Poratake asks
  the portal to remember the choice and stores restore tokens in
  `screencast-monitor.token` and `screencast-window.token` in its config
  directory, so later captures skip the prompt when the desktop's portal
  supports restoring it. Deleting those files brings the prompt back.
- **Still X11-only:** scroll capture, desktop wallpaper (`desktop-wallpaper`),
  and the desktop-icons toggle. On Wayland compositors without
  `zwlr_layer_shell_v1` (such as GNOME), `recording-overlay` falls back to
  `visible: false`; interactive window discovery (`capture-window`,
  `record-window`, and `active-window` instant replay) currently requires
  Hyprland or Sway IPC.

X11 sessions keep the full Linux feature set (minus the desktop-icons toggle),
including window capture and recording, scroll capture, click-through GTK
recording border overlays, and desktop wallpaper. X11 recording uses MIT-SHM
shared-memory capture (`xcb::shm::GetImage` with automatic `GetImage` fallback)
to avoid per-frame UNIX-socket payload copies, fast bilinear window scaling with
centered letterboxing, native PipeWire audio capture with live mid-recording
system-audio/mic/camera toggles, multi-codec hardware recording (`AV1`, `HEVC`,
`H.264` via `NVENC`/`VA-API`/`Vulkan`/`QSV` with `libx264` fallback), and
Direct/Studio recording modes.

## Uninstall

```sh
rm -rf "${PORATAKE_INSTALL_DIR:-$HOME/.local/opt/poratake}"
rm -f "${XDG_BIN_HOME:-$HOME/.local/bin}/poratake-gpui"
rm -f "${XDG_DATA_HOME:-$HOME/.local/share}/applications/com.porabuild.poratake.desktop"
rm -f "${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/256x256/apps/poratake.png"
rm -f "${XDG_CONFIG_HOME:-$HOME/.config}/autostart/com.porabuild.poratake-gpui.desktop"
rm -f "$HOME/.config/poratake/screencast-"*.token
```

Remove the managed block from `~/.config/hypr/autostart.conf` if it is still
present. The block starts with `# >>> Poratake start on login` and ends with
`# <<< Poratake start on login`.
