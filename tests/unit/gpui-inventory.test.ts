import { describe, expect, it } from 'vitest';
import { existsSync, readFileSync } from 'node:fs';
import {
  inventoryFiles,
  isGpuiUpgrade,
  packageVersion,
  uncoveredFiles,
} from '../../scripts/check-gpui-inventory.mjs';

const table = `## Current downstream patch inventory

| Patch | Main files | Purpose |
| ----- | ---------- | ------- |
| Metal | \`gpui_platform_apple/src/metal_atlas.rs\`, \`metal_renderer.rs\`, \`gpui_platform_macos/src/window.rs\` | Memory |

## Upgrading GPUI

| Step | \`vendor/ignored.rs\` |
`;

describe('vendored GPUI patch inventory', () => {
  it('resolves short file names against the crate named before them', () => {
    expect([...inventoryFiles(table)]).toEqual([
      'vendor/gpui_platform_apple/src/metal_atlas.rs',
      'vendor/gpui_platform_apple/src/metal_renderer.rs',
      'vendor/gpui_platform_macos/src/window.rs',
    ]);
  });

  it('flags only vendored GPUI sources missing from the inventory', () => {
    const inventory = inventoryFiles(table);
    expect(
      uncoveredFiles(
        [
          'vendor/gpui_platform_apple/src/metal_renderer.rs',
          'vendor/gpui_platform_windows/src/keyboard.rs',
          'vendor/gpui/Cargo.toml',
          'vendor/rfd/src/lib.rs',
          'src/main/app-gpui/src/main.rs',
        ],
        inventory
      )
    ).toEqual(['vendor/gpui_platform_windows/src/keyboard.rs']);
  });

  it('reads the package version, not a dependency version', () => {
    const manifest = `[package]
edition = "2021"
name = "gpui"
version = "0.3.0"

[dependencies.anyhow]
version = "1.0.86"
`;
    expect(packageVersion(manifest)).toBe('0.3.0');
    expect(packageVersion(manifest.replace('1.0.86', '1.0.99'))).toBe('0.3.0');
    expect(
      packageVersion('[dependencies.anyhow]\nversion = "1.0.86"\n')
    ).toBeNull();
    expect(packageVersion(null)).toBeNull();
  });

  it('names only files that exist in the current inventory document', () => {
    const files = [
      ...inventoryFiles(readFileSync('docs/gpui-vendoring.md', 'utf8')),
    ];
    expect(files.length).toBeGreaterThan(0);
    expect(files.filter(file => !existsSync(file))).toEqual([]);
  });

  it('treats only vendored GPUI manifest version bumps as GPUI upgrades', () => {
    const before = '[package]\nname = "rfd"\nversion = "0.15.4"\n';
    const after = '[package]\nname = "rfd"\nversion = "0.15.5"\n';
    expect(
      isGpuiUpgrade(
        ['vendor/rfd/Cargo.toml', 'vendor/gpui/src/app.rs'],
        () => before,
        () => after
      )
    ).toBe(false);
    expect(
      isGpuiUpgrade(
        ['vendor/gpui/Cargo.toml'],
        () => '[package]\nname = "gpui"\nversion = "0.3.0"\n',
        () => '[package]\nname = "gpui"\nversion = "0.3.1"\n'
      )
    ).toBe(true);
  });
});
