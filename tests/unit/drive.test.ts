import { afterEach, describe, expect, it } from 'vitest';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import {
  SCENARIOS,
  historyEntry,
  parseArgs,
  readPng,
  scratchConfig,
  waitForHistory,
  waitForPng,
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
    expect(parseArgs(['--list']).list).toBe(true);
    expect(() => parseArgs([])).toThrow(/pick a scenario/);
    expect(() => parseArgs(['toString'])).toThrow(/pick a scenario/);
    expect(() => parseArgs(['capture-screen', 'capture-screen'])).toThrow(
      /unexpected argument/
    );
    expect(() => parseArgs(['capture-screen', '--release'])).toThrow(
      /unknown option/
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
    for (const scenario of Object.values(SCENARIOS)) {
      expect(scenario.args[0]).toBe('--intent');
      expect(intents).toContain(scenario.args[1]);
    }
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
});
