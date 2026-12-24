import fs from 'node:fs';
import { describe, expect, it } from 'vitest';
import { SLOW_TESTS, planChecks } from '../../scripts/check-changed.mjs';

const slowTests = Object.keys(SLOW_TESTS);

describe('checks for changed files', () => {
  it.each([
    ['docs/release.md'],
    ['README.md'],
    ['scripts/drive.mjs'],
    ['tests/unit/drive.test.ts'],
    ['src/main/daemon/Core/Protocol.swift'],
    ['.github/workflows/release.yml'],
  ])('skips Rust for %s', file => {
    expect(planChecks([file])).toEqual({
      skippedTests: slowTests,
      dependencies: false,
      rust: false,
    });
  });

  it.each([
    ['src/main/app-gpui/src/main.rs'],
    ['src/main/win_resource.rs'],
    ['src/types/daemon-contract.json'],
    ['vendor/gpui/src/window.rs'],
    ['public/tray-icon.png'],
    ['package.json'],
    ['clippy.toml'],
    ['scripts/check-daemon-win.mjs'],
    ['scripts/parity/baselines/win32/dark/a.png'],
    ['a-new-folder/file'],
  ])('runs Rust for %s', file => {
    expect(planChecks(['README.md', file]).rust).toBe(true);
  });

  it.each([
    ['src/main/Cargo.lock'],
    ['src/main/daemon-win/Cargo.toml'],
    ['deny.toml'],
    ['THIRD_PARTY_NOTICES.md'],
  ])('checks dependencies for %s', file => {
    expect(planChecks([file]).dependencies).toBe(true);
  });

  it.each([
    ['scripts/parity/visual-runner.mjs', slowTests[0]],
    [slowTests[0], slowTests[0]],
  ])('runs the related slow test for %s', (file, test) => {
    expect(planChecks([file]).skippedTests).not.toContain(test);
  });

  it('names slow tests that exist', () => {
    for (const test of slowTests) expect(fs.existsSync(test)).toBe(true);
  });
});
