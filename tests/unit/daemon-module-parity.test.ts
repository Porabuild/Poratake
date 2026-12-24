import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { describe, expect, it } from 'vitest';

interface ContractModule {
  platforms: string[];
  shared: string[];
  linux: string[];
  events?: Record<string, string[]>;
  methodRequests?: Record<string, string>;
  requestSchemas?: Record<string, Record<string, unknown>>;
  errors?: string[];
  imageRequest?: Record<string, unknown>;
  showRequest?: Record<string, unknown>;
}

interface NeutralContract {
  geometry: Record<string, Record<string, number>>;
  records: Record<string, Record<string, unknown>>;
  modules: Record<string, ContractModule>;
}

function contract(): NeutralContract {
  return JSON.parse(
    fs.readFileSync(
      path.join(process.cwd(), 'src/types/daemon-contract.json'),
      'utf8'
    )
  ) as NeutralContract;
}

function sourceFiles(root: string, extension: string): string[] {
  return fs
    .readdirSync(root, { withFileTypes: true })
    .filter(entry => entry.isFile() && entry.name.endsWith(extension))
    .map(entry => path.join(root, entry.name));
}

describe('native daemon contract', () => {
  it('keeps every generated artifact current', () => {
    const result = spawnSync(
      'bun',
      ['scripts/generate-daemon-contract.mjs', '--check'],
      {
        cwd: process.cwd(),
        encoding: 'utf8',
        shell: process.platform === 'win32',
      }
    );

    expect(result.status).toBe(0);
  });

  it('keeps platform module inventories aligned', () => {
    const value = contract();

    expect(value.modules).not.toHaveProperty('area-selector');
    expect(value.modules).not.toHaveProperty('display-selector');

    expect(
      Object.entries(value.modules)
        .filter(([, module]) => module.platforms.includes('macos'))
        .map(([name]) => name)
        .toSorted()
    ).toEqual(
      Object.entries(value.modules)
        .filter(([, module]) => module.platforms.includes('windows'))
        .map(([name]) => name)
        .toSorted()
    );
    expect(
      Object.entries(value.modules)
        .filter(([, module]) => module.platforms.includes('linux'))
        .map(([name]) => name)
        .toSorted()
    ).toEqual([
      'camera-preview',
      'desktop-wallpaper',
      'freeze-screen',
      'instant-replay',
      'media-devices',
      'ocr',
      'print',
      'qrcode',
      'recording-overlay',
      'screen-recorder',
      'screenshot',
      'scroll-capture',
      'timer-control',
      'window-selector',
    ]);
  });

  it('keeps instant-replay methods, events, and request schemas in the contract', () => {
    const replay = contract().modules['instant-replay'];

    expect(replay.platforms).toEqual(['macos', 'windows', 'linux']);
    expect(replay.shared).toEqual([
      'start',
      'stop',
      'save',
      'status',
      'configure',
      'setHud',
    ]);
    expect(replay.linux).toEqual([]);
    expect(replay.events).toEqual({
      shared: [
        'instant-replay:saved',
        'instant-replay:error',
        'instant-replay:state',
      ],
    });
    expect(replay.methodRequests).toEqual({
      start: 'start',
      save: 'save',
      configure: 'configure',
      setHud: 'hud',
    });
    expect(replay.requestSchemas?.start).toMatchObject({
      required: [],
      invariants: [
        'output-width-height-both-or-neither',
        'output-width-height-positive-when-present',
      ],
      fields: [
        'displayId',
        'captureMode',
        'excludedPids',
        'frameRate',
        'codec',
        'container',
        'bitrateKbps',
        'qualityLevel',
        'qualityPreset',
        'outputWidth',
        'outputHeight',
        'includeAudio',
        'micEnabled',
        'micDeviceId',
        'micDeviceName',
        'captureCursor',
        'bufferDurationSeconds',
        'maxRamMb',
        'diskSpillEnabled',
        'hudMode',
        'hudCorner',
        'dark',
        'accentColor',
      ],
      types: expect.objectContaining({
        captureMode: 'optional-display-or-active-window',
        excludedPids: 'optional-unsigned-integer-array',
        qualityPreset: 'optional-low-or-medium-or-high',
        bufferDurationSeconds: 'optional-integer-15-through-1200',
        maxRamMb: 'optional-integer-128-through-8192',
        hudMode: 'optional-pill-and-toast-or-toast-only-or-sound-only-or-off',
        hudCorner:
          'optional-top-left-or-top-right-or-bottom-left-or-bottom-right',
        accentColor: 'optional-six-digit-hex',
      }),
    });
    expect(replay.requestSchemas?.save).toMatchObject({
      fields: ['outputPath', 'durationSeconds'],
      required: ['outputPath'],
    });
    expect(replay.requestSchemas?.configure).toMatchObject({
      fields: [
        'bufferDurationSeconds',
        'maxRamMb',
        'diskSpillEnabled',
        'hudMode',
        'hudCorner',
        'dark',
        'accentColor',
        'includeAudio',
        'micEnabled',
        'micDeviceId',
        'micDeviceName',
      ],
      required: [],
    });
    expect(replay.requestSchemas?.hud).toMatchObject({
      fields: [
        'visible',
        'hudMode',
        'hudCorner',
        'label',
        'savedFlash',
        'dark',
        'accentColor',
      ],
      required: ['visible'],
    });
  });

  it('keeps capture and recorder request invariants language-neutral', () => {
    const value = contract();

    expect(value.records.displayCaptureContext).toEqual({
      fields: [
        'x',
        'y',
        'width',
        'height',
        'scaleFactor',
        'displayOriginX',
        'displayOriginY',
        'displayId',
        'fullDisplay',
      ],
      required: ['x', 'y', 'width', 'height'],
      types: {
        x: 'integer',
        y: 'integer',
        width: 'positive-integer',
        height: 'positive-integer',
        scaleFactor: 'number-0.25-through-8',
        displayOriginX: 'integer',
        displayOriginY: 'integer',
        displayId: 'optional-unsigned-integer',
        fullDisplay: 'boolean',
      },
      defaults: {
        scaleFactor: 1,
        displayOriginX: 0,
        displayOriginY: 0,
        fullDisplay: false,
      },
    });

    expect(value.modules.screenshot.methodRequests).toEqual({
      'capture-area': 'captureArea',
      'capture-window': 'captureWindow',
    });
    expect(value.modules.screenshot.requestSchemas?.captureArea).toMatchObject({
      captureContext: 'displayCaptureContext',
      fields: ['path', 'cached', 'windowId'],
      required: ['path'],
    });
    expect(value.modules.screenshot.requestSchemas?.captureWindow).toEqual({
      fields: ['windowId', 'path'],
      required: ['windowId', 'path'],
      types: { windowId: 'integer', path: 'path' },
    });

    const recorder = value.modules['screen-recorder'];
    expect(recorder.shared).toContain('capabilities');
    expect(recorder.methodRequests).toEqual({
      start: 'start',
      setMicrophone: 'microphone',
      setSystemAudio: 'toggle',
      setCamera: 'toggle',
    });
    expect(recorder.requestSchemas?.start).toMatchObject({
      required: ['outputPath'],
      invariants: [
        'x-y-width-height-all-or-none',
        'width-height-positive-when-present',
        'output-width-height-both-or-neither',
        'output-width-height-positive-when-present',
      ],
      types: expect.objectContaining({
        excludedWindowIds: 'optional-integer-array',
        mode: 'optional-direct-or-studio',
        container: 'optional-mp4-or-mkv-or-mov',
        codec: 'optional-auto-or-h264-or-hevc-or-av1-or-prores',
        rateControl: 'optional-vbr-or-cbr-or-cq',
        bitrateKbps: 'optional-integer-500-through-200000',
        qualityLevel: 'optional-integer-0-through-51',
        qualityPreset: 'optional-low-or-medium-or-high',
        outputWidth: 'optional-positive-integer',
        outputHeight: 'optional-positive-integer',
        muxAudio: 'optional-boolean',
        captureCursor: 'optional-boolean',
        trackCursor: 'optional-boolean',
        fragmented: 'optional-boolean',
      }),
    });
    expect(recorder.requestSchemas?.microphone).toMatchObject({
      fields: ['enabled', 'deviceId', 'deviceName'],
      required: ['enabled'],
      types: {
        enabled: 'boolean',
        deviceId: 'nullable-string',
        deviceName: 'nullable-string',
      },
    });
  });

  it('keeps OCR language selection optional and Linux-only', () => {
    const ocr = contract().modules.ocr;

    expect(ocr.platforms).toEqual(['macos', 'windows', 'linux']);
    expect(ocr.requestSchemas?.recognize).toEqual({
      fields: ['imagePath', 'languages'],
      required: ['imagePath'],
      types: {
        imagePath: 'path',
        languages: 'tesseract-language-code-array-linux-only',
      },
    });
    expect(ocr.errors).toEqual([
      'INVALID_PARAMS',
      'FILE_NOT_FOUND',
      'OCR_FAILED',
    ]);
  });

  it('keeps shared scroll and timer behavior in the schema', () => {
    const value = contract();
    const scroll = value.modules['scroll-capture'];

    expect(scroll.requestSchemas?.start).toMatchObject({
      captureContext: 'displayCaptureContext',
      platformDefaults: {
        macos: { nativeControls: false },
        windows: { nativeControls: true },
        linux: { nativeControls: false },
      },
    });
    expect(scroll.events).toEqual({
      shared: ['scroll-capture:done', 'scroll-capture:cancelled'],
      macos: [
        'scroll-capture:started',
        'scroll-capture:frame',
        'scroll-capture:auto-scroll',
        'scroll-capture:cursor',
        'scroll-capture:scroll-ended',
      ],
      windows: ['scroll-capture:frame-captured', 'scroll-capture:scroll-ended'],
      linux: ['scroll-capture:frame-captured', 'scroll-capture:scroll-ended'],
    });
    expect(value.modules['recording-overlay'].events).toEqual({
      macos: ['recording-overlay:target-closed'],
    });
    expect(value.geometry.timerControl).toEqual({
      width: 140,
      height: 52,
      topMargin: 20,
    });
    expect(value.modules['timer-control'].showRequest).toMatchObject({
      required: ['x', 'y', 'duration', 'color', 'foregroundColor'],
      coordinateSpace: 'platform-screen',
      colors: 'six-digit-hex',
    });
  });

  it('keeps native dispatch free of handwritten method switches', () => {
    const rustModules = [
      ...sourceFiles(
        path.join(process.cwd(), 'src/main/daemon-win/src/modules'),
        '.rs'
      ),
      ...sourceFiles(
        path.join(process.cwd(), 'src/main/daemon-linux/src'),
        '.rs'
      ),
    ];
    for (const file of rustModules) {
      expect(fs.readFileSync(file, 'utf8')).not.toContain(
        'match request.method.as_str()'
      );
    }

    const swiftModules = sourceFiles(
      path.join(process.cwd(), 'src/main/daemon/Modules'),
      '.swift'
    );
    for (const file of swiftModules) {
      const source = fs.readFileSync(file, 'utf8');
      expect(source).not.toMatch(/^\s*case\s+"/m);
      expect(source).toMatch(/DaemonContract\.\w+\.Method\(rawValue: method\)/);
      expect(source).not.toMatch(/^\s*default:\s*$/m);
    }
  });

  it('round-trips macOS top-left display coordinates', () => {
    const primaryHeight = 1080;
    const screens = [
      { id: 1, x: 0, y: 0, width: 1920, height: 1080 },
      { id: 2, x: 1920, y: 180, width: 1440, height: 900 },
      { id: 3, x: -1280, y: 56, width: 1280, height: 1024 },
      { id: 4, x: 0, y: 1080, width: 1920, height: 1080 },
      { id: 5, x: 0, y: -900, width: 1440, height: 900 },
    ];
    const topLeftScreens = screens.map(screen => ({
      ...screen,
      topLeftY: primaryHeight - (screen.y + screen.height),
    }));

    for (const screen of topLeftScreens) {
      const selected = topLeftScreens.find(
        candidate =>
          candidate.x === screen.x && candidate.topLeftY === screen.topLeftY
      );
      expect(selected?.id).toBe(screen.id);
      expect(primaryHeight - screen.topLeftY - screen.height).toBe(screen.y);
    }
  });
});
