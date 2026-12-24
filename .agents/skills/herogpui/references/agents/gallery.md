# Gallery and visual verification

Read this guide before changing `gallery`, capturing screenshots, driving a
component, or running route smoke. Gallery pages render lazily, so compilation
does not prove that a route draws without a GPUI panic.

## Build and smoke

After a component or gallery change, use:

```powershell
.shots/rebuild.ps1
.shots/smoke.ps1
```

Run the scripts in the current PowerShell session, not through
`powershell -File`. The rebuild script moves aside a recently used executable
before Cargo writes a new one; plain `cargo build` can fail with `Access is
denied` after a capture and leave the next screenshot using the old binary.

### Per-checkout launcher

Every driver launches `<repo>\target\gallery\herogpui-gallery.exe`, where
`<repo>` is the checkout that holds the script. `rebuild.ps1` runs
`cargo build --workspace` there into that checkout's own `target/`, even when
`CARGO_TARGET_DIR` names a shared folder, and **copies** the image to the
launcher. A copy cannot change when a later build replaces the image. `herogpui-gallery.stamp.json` beside it
records the repo root, git `HEAD`, a hash of the working-tree diff and untracked
files under `crates/ gallery/ examples/ Cargo.toml Cargo.lock`, and the build
time. `rebuild.ps1` stops only processes running this checkout's launcher.

Before launching, every driver (`smoke`, `drive`, `batch`, `capture`, `capture2`,
`refresh`, `capture-tiles`) calls `Assert-GalleryLauncher` from `control.ps1` and
refuses when:

1. the launcher is missing (run `.shots/rebuild.ps1`);
2. `herogpui-gallery.exe --build-info` (one JSON line: `source_dir`, `version`,
   `debug_assertions`; it exits before any window) names a source directory
   other than `<repo>\gallery`, or the stamp names another repo path. Neither
   can be overridden;
3. the stamp's `HEAD` or tree hash differs from the current tree, so the image
   is stale. `-AllowStale` runs it anyway and prints a warning.

A bare `cargo build` does not update the launcher, so rebuild before diagnosing
a stale render. Drivers never kill processes by name; they stop only the
processes they started, or (`rebuild.ps1`) this checkout's launcher image.

`smoke.ps1` uses one off-screen process and the `HEROGPUI_CONTROL` protocol to
walk every current route, then retries a suspected crash alone. Trust the
script's current route list and output rather than a copied page count. Both
shared and isolated runs require an acknowledgement of a rendered frame;
remaining alive for a fixed delay is not a passing smoke result.

When maintaining a driver, keep the GPUI window off-screen rather than
minimized; a minimized window may never render. The gallery is a
console-subsystem executable, so launch it with `CreateNoWindow = $true` by
constructing a `Process` and calling `Start()`. `Process::Start(psi)` can return
null in PowerShell here, while `Start-Process -WindowStyle Hidden` also hides the
GPUI window and leaves nothing to capture.

## Choose the least intrusive driver

Use `.shots/drive.ps1` for most interaction checks. It posts input to an
off-screen, unfocused gallery window and captures with `PrintWindow`, so it does
not take over the user's desktop.

```powershell
python .shots/sections.py Table
.shots/drive.ps1 -Page Table -Section Sorting `
  -Do "click:353,387 key:enter"
```

Supported steps include `click:X,Y`, `dblclick:X,Y`, `drag:X,Y>X,Y`,
`key:tab`, `key:down*15`, `type:hello_world`, `wheel:N` (at `-WheelX,-WheelY`),
and `wait:400`. Drive waits `-SettleMs` (default 500) after the steps before
capturing; batch steps accept `wheelat='x,y'` and `settle=<ms>` for the same
wheel point and pre-capture delay.

Two kinds of step go through the gallery's in-process control `input=` request
(see below) instead of posted Win32 input, and both drivers choose that path
for the whole step list when one appears: an `@id` or `@role=...` target
(`click:@role=Button&name=Show_suggestions`) and a modifier chord (`key:shift+tab`,
`key:ctrl+a`; `+` and `-` both work). Plain coordinate steps stay posted.
`dblclick` and `drag` are converted (two clicks, a press-move-release);
coordinates are still the PNG pixels. `drive.ps1 -State <path>` and a batch
step's `state='<path>'` save the painted-control dump described below.

Use `.shots/batch.ps1` when several checks can share one process:

```powershell
.shots/batch.ps1 -Steps @(
    @{ page='Table'; section='Sorting'; do='click:353,387 key:enter' },
    @{ page='Switch'; section='Usage'; out="$env:TEMP\switch.png" }
)
```

Use `.shots/capture2.ps1` only when real foreground input is necessary, such as
modifier chords or hover/focus-sensitive states. It moves the real cursor,
raises the gallery, and can interrupt the user.

```powershell
.shots/capture2.ps1 -PageList "Button,Calendar"
.shots/capture2.ps1 -PageList Tooltip -HoverX 455 -HoverY 544
```

[`native_capture.py`](../../.shots/native_capture.py) records native evidence on
both hosts with one output contract (PNG plus provenance JSON). On macOS it
reads the hidden window through GPUI Metal (default, `--input` supported) or
`--method window` (`screencapture -l<window-id>`). On Windows the default
`--method printwindow` rebuilds and validates this checkout's stamped launcher
(`rebuild.ps1`, `Assert-GalleryLauncher`), drives it off-screen over
`HEROGPUI_CONTROL` and reads the client area with
`PrintWindow(PW_RENDERFULLCONTENT)`; foreground, frame traces and `--release`
are macOS-only. The JSON records `capture.platform`, `method` and
`baseline_key`; compare pixels only within one key (`baseline_key()` /
`comparable()`), since rasterisation and DPI differ between hosts. See
[`native_capture.md`](../../.shots/native_capture.md).

Start from the [feature map](feature-map.json): for each component it lists the
gallery page and sections, a ready `drive.ps1` command, source and
reference-metadata files, test modules with their suite binary, and the audits
naming it. It is generated by `.shots/feature_map.py` (`bash .shots/regen.sh
--only feature-map`) and checked in CI; do not edit it.

## Deep links and environment controls

- `HEROGPUI_PAGE` selects a route.
- `HEROGPUI_SECTION` filters the page to matching section titles. Prefer this
  over fragile wheel counts for long pages.
- `HEROGPUI_THEME=dark` selects dark appearance.
- `HEROGPUI_OPEN_OVERLAYS=1` starts overlay demos open.
- `HEROGPUI_UNFOCUSED=1` stops the app activating itself. A script must also
  set `CreateNoWindow`, or the console window takes the user's focus.
- `HEROGPUI_REDUCE_MOTION=1` substitutes for an OS preference GPUI does not
  expose. The gallery maps it onto `set_reduce_motion`; the library itself
  reads no environment variable.
- `HEROGPUI_THEME_DIR=<dir>` loads every theme JSON file in `<dir>`,
  activates the first, and reloads edits live (`herogpui-theme`'s `watch`
  feature; native only).
- The web bootstrap accepts `v=<artifact-hash-prefix>` on a deep link. The
  value is forwarded to both `herogpui_web.js` and `herogpui_web_bg.wasm`, so
  the documentation iframe can invalidate the glue and binary together after a
  gallery rebuild.
- The web bootstrap also accepts `overlays=1` (or `overlays=true`) on a deep
  link: the browser spelling of `HEROGPUI_OPEN_OVERLAYS`. In component-preview
  mode the constructed example's overlay starts open; in the full gallery the
  same demos the native variable seeds start open. Any other value is ignored,
  like an unknown `?theme=`.
- `HEROGPUI_CONTROL=<file>` selects page, section, specimen, theme, overlay and
  reset state in a running process, and runs `input=` steps and `state=1` dumps. A `specimen` is a stable key claimed by one
  live example in component-preview mode; an unknown key is rejected after the
  rendered-frame check. The sibling result files replace the input extension:
  `control.txt` produces `control.ack` or `control.error`.

Publish complete UTF-8 control requests by atomic replacement with a new,
nonempty `seq` for every request. The PowerShell 7 drivers share
[control.ps1](../../.shots/control.ps1), whose writer uses a sibling temporary
file and [.NET's replacing move](https://learn.microsoft.com/en-us/dotnet/api/system.io.file.move).
Do not write directly to the live control file: a reader could observe a new
sequence number before its page and options have been written.

```text
seq=1
page=Select
section=Usage
theme=light
overlays=0
reset=1
preview=component
motion=reduce
specimen=btn-v-DangerSoft
input=click:@role=Button&name=Show_suggestions wait:200 key:shift-tab
state=1
```

`page` uses the exact navigation title, such as `Combo Box`. `section` retains
the case-insensitive substring/CSV filter; every requested filter must match
rendered content. In component-preview mode only the first matching example is
constructed, so request one example at a time. `specimen` narrows that preview
to one explicitly keyed example and requires `preview=component`; omit it to
clear the previous key. Unknown pages, unmatched filters,
duplicate keys and invalid option values report an error instead of acknowledging
the previous page or a blank preview.

Omitting `section`, `theme` and `overlays` means all sections, light theme and the
existing closed-overlay switch. Omitting `page`, `preview` or `motion` preserves
that setting. `reset=1` creates a fresh gallery root and retires its previous
demo state, focus, toasts and shared validation record. Late callbacks belonging
to the old root cannot update the new root. The gallery retains the tasks from
its promise demos and cancels them before clearing toasts, so an old upload
cannot repopulate the reset queue. `reset=0` or omission preserves demo
values. `preview` accepts `gallery` or `component`; `motion` accepts `full` or
`reduce`.

`input=` is a space-separated list run after the view draws, through
`Window::dispatch_event` so hover, press and keyboard modality follow real
input: `move`, `down`, `up`, `click` (`:x,y` in window points), `drag:x,y`
(move with the button held), `scroll:x,y,dy`, `scroll-x:x,y,dx`,
`key:<keystroke>` (GPUI syntax with modifier chords: `shift-tab`, `ctrl-a`),
`type:<text>` (`_` is a space), `exit` and `wait:<ms>`. A request holding only
`seq`, `input` and `state` continues the current view instead of re-applying it.

**Element-id targets.** `move`, `down`, `up` and `click` accept `@<id>` in place
of `x,y`, and `scroll`/`scroll-x` accept `@<id>,<delta>`. The gallery installs
the semantic observer (`herogpui_components::a11y::observer`) only while a
control file is active and keeps the controls painted in the last frame. The
rule: an id is the last _named_ segment of a control's element-id path (string
ids and name-plus-integer ids; view, integer, focus and `module::Type` segments
do not count), compared exactly and case-sensitively. `@a/b` matches when the
named segments end with `a`, `b`, which separates helpers that share a leaf id.
The action lands on the center of the control's bounds. Zero matches or more than
one is an error in `.error` listing up to ten candidate paths, never an
acknowledgement. Some ids embed an entity number (`combobox-4294967310-trigger`)
and change between runs; for scripts, docs and bug reports use a semantic
selector instead. Installing the observer is covered by a test that compares the
painted quads and underlines with and without it.

**Semantic selectors.** `@role=<Role>&name=<Name>[&within=<id>][&nth=<n>]`
targets a control by its stable accessible role and name, the `role` and `name`
of the state dump (`@role=Button&name=Show_suggestions`, `@role=ListBoxOption&name=Cat`,
or just `@name=Cat`). Fields join with `&`, never whitespace or comma, so a
selector survives the whitespace-separated `-Do` list and the `scroll:@sel,delta`
form. In a value `_` is a space and `%XX` a literal byte (`%5F` for `_`, `%26`
for `&`, `%2C` for `,`, `%25` for `%`). `role` is the AccessKit role name,
`role` and `name` compare exactly and case-sensitively, `within=<id>` keeps
controls whose named path contains that id, and `nth` (1-based, paint order)
picks among what remains. Resolution uses the same last-frame control list and
the same rules as `@id`: zero or several matches is an `.error` listing up to ten
candidates as `Role | Name (path)`, never an acknowledgement. Every `state=1`
control carries a ready `selector` (with `nth` only when role and name repeat);
paste it after the verb: `click:@role=Button&name=Show_suggestions`.

**State dump.** `state=1` writes `<control-stem>.state.json` (temp file plus
rename) after the acknowledged frame and any input steps settle, and before
`.ack`:

```json
{
  "seq": "3",
  "page": "Combo Box",
  "section": "usage",
  "theme": "light",
  "focused": ["content", "combobox-1-field", "input-1"],
  "controls": [
    {
      "id": "combobox-1-trigger",
      "path": ["content", "combobox-1-field", "input-1", "combobox-1-trigger"],
      "role": "Button",
      "name": "Show suggestions",
      "selector": "@role=Button&name=Show_suggestions",
      "bounds": [704, 615, 20, 20],
      "focused": false,
      "expanded": false,
      "haspopup": "listbox"
    }
  ]
}
```

`section` is the lowercased filter list, `bounds` is `[x, y, width, height]`
in client points (a `drive.ps1` PNG adds the title-bar and frame offset), and `role`/`name` come from the AccessKit node. `selector` is the stable
form of the control (see above). Optional fields appear only when set: `description`, `value`, `disabled`, `readonly`,
`required`, `invalid`, `expanded`, `selected`, `toggled`, `haspopup`,
`valuenow`, `valuemin`, `valuemax`.

Wait for the case-sensitive matching sequence in `.ack`, or surface the matching `seq`/`error`
record in `.error`. The acknowledgement is scheduled from the requested render
and delivered on a subsequent frame; a fixed timer does not establish that
ordering. It proves one rendered frame, not asset completion, settled motion,
correct pixels or the success of subsequent input. Keep the screenshot and
behavior checks below. Run `.shots/test-control.ps1` for the protocol helpers;
CI runs it on Windows, including a failed-publication case with a locked file.
Batch and smoke own their process cleanup in `finally`: stop and wait for the
child before deleting result files. Their environment overrides belong to the
child's `ProcessStartInfo`, leaving the caller's environment intact.

Window sizing differs between the foreground capture path and the off-screen
driver, which creates its window at the requested size. Prefer a section deep
link for a stable subject, and trust the driver's reported/captured dimensions
rather than assuming a requested height was honored.

## Input limitations

- Posted input does not carry Windows modifier state. Chords (`key:shift+tab`,
  `key:ctrl+a`) therefore go through the in-process `input=` path that
  `drive.ps1` and `batch.ps1` select automatically, with no foreground needed.
  Capitals and shifted symbols in `type:` are still posted unshifted; use
  chords (`key:shift+a`) or `capture2.ps1` when they matter.
- Coordinates cannot name a control; use `@id` steps rather than guessing
  pixels from a screenshot. An id that is unknown or ambiguous fails the
  request with candidates instead of clicking something else.
- GPUI derives characters from the key event it handles; a posted `WM_CHAR`
  alone does not type.
- A click may first establish hover and be swallowed. When testing a click
  handler, send two clicks if necessary and assert on the effect rather than
  assuming the first press reached it.
- Pointer clicks focus a control without enabling `:focus-visible`. To capture a
  focus-only surface, click it and then send a key so the root records keyboard
  modality.
- Coordinates are bitmap/client coordinates used by the driver (scaled to
  window points for in-process steps). Verify the target visually before
  concluding that a handler is broken.

PowerShell variable names are case-insensitive. In driver scripts, a local `$vk`
would overwrite a `$VK` key-code table; choose names that cannot collide.

## Screenshot integrity

Capture the window, never the monitor. `Graphics.CopyFromScreen` can save the
user's foreground app when Windows refuses a focus steal. The scripts use
`PrintWindow(hwnd, hdc, 2)` (`PW_RENDERFULLCONTENT`) because GPUI presents via
DirectComposition.

For every new or refreshed image:

1. Check the captured frame is not uniform or blank.
2. Open it and verify the requested route and section are visible.
3. Verify the intended theme, overlay, hover, focus, or post-action state.
4. Treat a correctly rendered wrong page as a failed capture.

Use `.shots/refresh.ps1` only when a broad reference refresh is requested.
Focused appearance changes should update only the relevant screenshots.

[`docs/parity-sweep.md`](../parity-sweep.md) records the last two-image
comparison for every component route, with the goldens that are stale against
intentional changes and the states that could not be observed. Check it before
re-judging a component or refreshing a golden.

## Behavioral proof

A screenshot proves what was drawn, not whether a control responds. For state,
focus, keyboard, overlay, or drag changes:

1. Run the focused headless component test.
2. Rebuild with `.shots/rebuild.ps1`.
3. Drive the exact gallery path, preferably off-screen.
4. Assert on the resulting visible state or callback effect.

Use dark and reduced-motion/open-overlay smokes when tokens, overlays, or motion
change. Do not claim those variants from a default route smoke.

## Interaction sweep

`gallery/src/interaction_sweep/` mounts every component example headlessly in
component-preview mode, finds the controls that react to the pointer, then
hovers and presses each one. A finding fails the sweep when:

1. the frame does not return to rest after the pointer leaves (stuck
   highlights, translucent fills painted twice);
2. leaving a control mid-fade moves its colours away from rest (a fade that
   snaps to the hover colour before fading out);
3. a fill added on hover or press paints over text (a fill appended after its
   label);
4. redraws never settle (hover feedback that resizes its own hitbox);
5. the settled frame still changes a second later.

It reads `Window::painted_quads` and `painted_underlines`, and the preview
root underlines all text during the sweep so every text run leaves a
primitive. Glyphs, SVG icons and shadows are not observable, so the text
check sees only those underlines. Examples that animate on their own are
swept under reduced motion.

```bash
cargo test -p herogpui-gallery --lib interaction_sweep
HEROGPUI_SWEEP_PAGE=Tabs HEROGPUI_SWEEP_SECTION="Wrapping Labels" \
    cargo test -p herogpui-gallery --lib interaction_sweep -- --nocapture
```

`HEROGPUI_SWEEP_PAGE` takes an exact navigation title and
`HEROGPUI_SWEEP_SECTION` an exact example heading; `HEROGPUI_SWEEP_DEBUG=1`
prints each probe. A finding triaged as correct behaviour goes into
`EXPECTED` with the evidence for that verdict. An entry that no longer
matches fails the sweep, so an exemption cannot outlive the behaviour it
excuses.

## Web gallery smoke

The browser build has its own input path: a hidden IME textarea, the
browser's wheel events, its bundled fonts only. `web/scripts/gallery-smoke.mjs`
boots the wasm gallery in headless Chrome over the DevTools protocol and:

- renders every example in light, and each page's first example in dark.
  Each must differ from the blank stage (and its dark render from its light
  one), with no page error or wasm panic;
- types into Input, TextField, TextArea, SearchField and NumberField. That
  covers `insertText`, Backspace, an IME composition commit and the
  platform select-all chord. The typed text must reach the hidden textarea
  and the field must paint it;
- wheels the gallery page vertically, and a Table and a ScrollShadow
  horizontally: once with a horizontal delta, once with shift+wheel.

```bash
cd web
pnpm run gallery:fetch                       # or: bash ../.shots/build-wasm.sh --no-opt
node scripts/gallery-smoke.mjs --record ../target/wasm-smoke.json --shots ../target/wasm-smoke
node scripts/gallery-smoke.mjs --only table,input --skip-dark
```

CI runs it (`wasm-smoke`) whenever `wasm` builds (on pull requests touching
wasm inputs, and on pushes, dispatches, and tags) against the artifact the
`wasm` job just built, and uploads the run record and one PNG per example.
It needs Chrome or Chromium (`--chrome <path>` or `$CHROME` otherwise); it
launches with extensions disabled, because a developer profile's external
extensions inject overlays that take the focus. `EXPECTED_BLANK` lists
examples that legitimately render nothing at rest, each with its reason; an
entry that renders something fails as stale.
