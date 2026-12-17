import { EventEmitter } from 'node:events';
import { afterEach, describe, expect, it } from 'vitest';
import {
  existsSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { inflateSync } from 'node:zlib';
import {
  SCENARIOS,
  historyEntry,
  parseArgs,
  readPng,
  scratchConfig,
  seedScratchProfile,
  tailLines,
  waitForHistory,
  waitForPng,
  waitForWindowSettle,
} from '../../scripts/drive.mjs';
import { intentIds } from '../../scripts/generate-entry-points.mjs';

const dirs: string[] = [];

function scratch() {
  const dir = mkdtempSync(path.join(tmpdir(), 'poratake-drive-test-'));
  dirs.push(dir);
  return dir;
}

function png(width: number, height: number, complete = true) {
  const header = Buffer.alloc(33);
  Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]).copy(header);
  header.writeUInt32BE(13, 8);
  header.write('IHDR', 12, 'latin1');
  header.writeUInt32BE(width, 16);
  header.writeUInt32BE(height, 20);
  const end = Buffer.from([
    0, 0, 0, 0, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
  ]);
  return complete ? Buffer.concat([header, end]) : header;
}

function crc32(bytes: Buffer): number {
  let crc = 0xffffffff;
  for (const byte of bytes) {
    crc ^= byte;
    for (let bit = 0; bit < 8; bit += 1) {
      crc = (crc & 1) !== 0 ? (crc >>> 1) ^ 0xedb88320 : crc >>> 1;
    }
  }
  return (crc ^ 0xffffffff) >>> 0;
}

function decodePng(file: string) {
  const bytes = readFileSync(file);
  const signature = Buffer.from([
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a,
  ]);
  if (bytes.length < 8 || !bytes.subarray(0, 8).equals(signature)) {
    throw new Error('invalid PNG signature');
  }
  let offset = 8;
  let width = 0;
  let height = 0;
  let bitDepth = 0;
  let colorType = 0;
  let seenEnd = false;
  const idats: Buffer[] = [];
  while (offset + 12 <= bytes.length) {
    const length = bytes.readUInt32BE(offset);
    if (offset + 12 + length > bytes.length) {
      throw new Error('truncated PNG chunk');
    }
    const type = bytes.toString('latin1', offset + 4, offset + 8);
    const data = bytes.subarray(offset + 8, offset + 8 + length);
    const expectedCrc = bytes.readUInt32BE(offset + 8 + length);
    const crcData = bytes.subarray(offset + 4, offset + 8 + length);
    if (crc32(crcData) !== expectedCrc) {
      throw new Error(`invalid CRC for chunk ${type}`);
    }
    if (type === 'IHDR') {
      width = data.readUInt32BE(0);
      height = data.readUInt32BE(4);
      bitDepth = data.readUInt8(8);
      colorType = data.readUInt8(9);
    } else if (type === 'IDAT') {
      idats.push(data);
    } else if (type === 'IEND') {
      seenEnd = true;
    }
    offset += 12 + length;
  }
  if (!seenEnd || offset !== bytes.length) {
    throw new Error('missing or trailing PNG data after IEND');
  }
  const decoded = inflateSync(Buffer.concat(idats));
  return {
    width,
    height,
    bitDepth,
    colorType,
    decodedBytes: decoded.length,
  };
}

afterEach(() => {
  for (const dir of dirs.splice(0))
    rmSync(dir, { recursive: true, force: true });
});

describe('drive', () => {
  it('accepts one known scenario and rejects everything else', () => {
    expect(parseArgs(['capture-screen', '--no-build'])).toEqual({
      build: false,
      list: false,
      scenario: 'capture-screen',
    });
    expect(
      parseArgs(['open-settings', '--no-build', '--timeout-ms', '1500'])
    ).toEqual({
      build: false,
      list: false,
      scenario: 'open-settings',
      timeoutMs: 1500,
    });
    expect(parseArgs(['open-history', '--timeout-ms=2500'])).toEqual({
      build: true,
      list: false,
      scenario: 'open-history',
      timeoutMs: 2500,
    });
    expect(parseArgs(['--list']).list).toBe(true);
    expect(() => parseArgs([])).toThrow(/pick a scenario/);
    expect(() => parseArgs(['toString'])).toThrow(/pick a scenario/);
    expect(() => parseArgs(['capture-screen', 'capture-screen'])).toThrow(
      /unexpected argument/
    );
    expect(() => parseArgs(['capture-screen', '--release'])).toThrow(
      /unknown option/
    );
    expect(() => parseArgs(['capture-screen', '--timeout-ms', '0'])).toThrow(
      /invalid --timeout-ms/
    );
  });

  it('keeps a scratch profile from touching login items, sounds or the clipboard', () => {
    const config = scratchConfig();
    expect(config.general.startOnLogin).toBe(false);
    expect(config.general.playSoundOnScreenshot).toBe(false);
    expect(config.screenshot.autoCopyToClipboard).toBe(false);
    expect(config.screenshot.captureToClipboard).toBe(false);
    expect(config.onboarding.completed).toBe(true);
  });

  it('launches every scenario through a tray intent the app knows', () => {
    const intents = intentIds();
    expect(intents).toContain('quit');
    expect(Object.keys(SCENARIOS)).toEqual(
      expect.arrayContaining([
        'capture-screen',
        'open-settings',
        'open-history',
        'open-video-editor',
      ])
    );
    for (const scenario of Object.values(SCENARIOS)) {
      expect(scenario.args[0]).toBe('--intent');
      expect(intents).toContain(scenario.args[1]);
    }
  });

  it('seeds config and optional history cleanly in scratch profiles', () => {
    const profile = scratch();
    seedScratchProfile(profile, SCENARIOS['open-history']);
    expect(existsSync(path.join(profile, 'config.json'))).toBe(true);
    const seededPng = path.join(profile, 'media', 'seed-capture.png');
    expect(readPng(seededPng)).toMatchObject({ width: 1, height: 1 });
    expect(decodePng(seededPng)).toEqual({
      width: 1,
      height: 1,
      bitDepth: 8,
      colorType: 6,
      decodedBytes: 5,
    });
    const history = JSON.parse(
      readFileSync(path.join(profile, 'history.json'), 'utf8')
    );
    expect(history).toHaveLength(1);
    const entry = historyEntry(history, seededPng);
    expect(entry?.id).toBe('seed-capture');
    expect(Number.isInteger(entry?.timestamp)).toBe(true);
    expect(entry?.createdAt).toBeUndefined();
  });

  it('reads a complete PNG and ignores one still being written', () => {
    const dir = scratch();
    const done = path.join(dir, 'done.png');
    const partial = path.join(dir, 'partial.png');
    writeFileSync(done, png(1920, 1080));
    writeFileSync(partial, png(1920, 1080, false));
    expect(readPng(done)).toEqual({ bytes: 45, width: 1920, height: 1080 });
    expect(readPng(partial)).toBeNull();
    expect(readPng(path.join(dir, 'missing.png'))).toBeNull();
  });

  it('resolves when a saved PNG lands in the media folder, skipping atomic-write temp files, and times out otherwise', async () => {
    const dir = path.join(scratch(), 'media');
    const waiting = waitForPng(dir, 5000);
    writeFileSync(path.join(dir, '.poratake-1-0-2.tmp.png'), png(8, 8));
    writeFileSync(path.join(dir, 'Screenshot.png'), png(4, 3));
    await expect(waiting).resolves.toMatchObject({ width: 4, height: 3 });
    await expect(waitForPng(path.join(scratch(), 'empty'), 20)).rejects.toThrow(
      /no complete PNG/
    );
  });

  it('finds the history entry recorded for the saved screenshot', () => {
    const file = path.join(tmpdir(), 'media', 'Screenshot.png');
    const history = [
      { id: 'video', type: 'video', originalPath: file },
      { id: 'other', type: 'screenshot', originalPath: `${file}.old` },
      { id: 'saved', type: 'screenshot', originalPath: file },
    ];
    expect(historyEntry(history, file)?.id).toBe('saved');
    expect(historyEntry(history.slice(0, 2), file)).toBeNull();
  });

  it('waits until history.json records the captured screenshot', async () => {
    const profile = scratch();
    const file = path.join(profile, 'media', 'Screenshot.png');
    const waiting = waitForHistory(profile, file, 5000);
    writeFileSync(
      path.join(profile, 'history.json'),
      JSON.stringify([{ id: 'saved', type: 'screenshot', originalPath: file }])
    );
    await expect(waiting).resolves.toMatchObject({ id: 'saved' });
  });

  it('settles window scenarios cleanly and rejects early process exit', async () => {
    const running = Object.assign(new EventEmitter(), { exitCode: null });
    await expect(waitForWindowSettle(running, 10)).resolves.toEqual({
      windowOpened: true,
    });

    const exited = Object.assign(new EventEmitter(), { exitCode: 1 });
    await expect(waitForWindowSettle(exited, 50)).rejects.toThrow(
      /exited early with code 1/
    );

    const errored = Object.assign(new EventEmitter(), { exitCode: null });
    const pending = waitForWindowSettle(errored, 200);
    errored.emit('error', new Error('ENOENT'));
    await expect(pending).rejects.toThrow(/process failed: ENOENT/);
  });

  it('extracts trailing lines from app logs for failure diagnostics', () => {
    expect(tailLines('a\nb\nc\nd\n', 2)).toEqual(['c', 'd']);
    expect(tailLines('')).toEqual([]);
  });
});
