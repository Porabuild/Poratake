import { describe, expect, it } from 'vitest';
import { existsSync, readFileSync } from 'node:fs';
import {
  inventoryFiles,
  isUpgrade,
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

  it('treats a vendored version change as an upgrade', () => {
    expect(
      isUpgrade('@@ -3 +3 @@\n-version = "0.3.0"\n+version = "0.3.1"\n')
    ).toBe(true);
    expect(
      isUpgrade('@@ -9 +9 @@\n-edition = "2021"\n+edition = "2024"\n')
    ).toBe(false);
  });

  it('names only files that exist in the current inventory document', () => {
    const files = [
      ...inventoryFiles(readFileSync('docs/gpui-vendoring.md', 'utf8')),
    ];
    expect(files.length).toBeGreaterThan(0);
    expect(files.filter(file => !existsSync(file))).toEqual([]);
  });
});
