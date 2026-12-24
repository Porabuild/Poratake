import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { privateCargoEnv } from '../../scripts/cargo-target.mjs';

const cargoConfig = path.resolve(
  import.meta.dirname,
  '../../.cargo/config.toml'
);
const cargoMissing =
  !process.env.CI && spawnSync('cargo', ['--version']).status !== 0;
const sameTime = new Date('2026-01-01T00:00:00Z');
const roots: string[] = [];

function createRoot(): string {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'poratake-isolation-'));
  roots.push(root);
  return root;
}

function createCheckout(root: string, name: string): string {
  const files = {
    'src/main/Cargo.toml':
      '[workspace]\nresolver = "3"\nmembers = ["app", "common"]\n',
    'src/main/common/Cargo.toml':
      '[package]\nname = "common"\nversion = "0.1.0"\nedition = "2024"\n',
    'src/main/common/src/lib.rs': `pub const CHECKOUT: &str = "${name}";\n`,
    'src/main/app/Cargo.toml':
      '[package]\nname = "app"\nversion = "0.1.0"\nedition = "2024"\n[dependencies]\ncommon = { path = "../common" }\n',
    'src/main/app/src/main.rs':
      'fn main() {\n    println!("{}", common::CHECKOUT);\n}\n',
  };
  for (const [relativePath, contents] of Object.entries(files)) {
    const file = path.join(root, relativePath);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, contents);
    fs.utimesSync(file, sameTime, sameTime);
  }
  return root;
}

function addCargoConfig(checkout: string): void {
  fs.mkdirSync(path.join(checkout, '.cargo'));
  fs.copyFileSync(cargoConfig, path.join(checkout, '.cargo', 'config.toml'));
}

function runApp(checkout: string, env: NodeJS.ProcessEnv): string {
  return execFileSync(
    'cargo',
    ['run', '--quiet', '--offline', '--manifest-path', 'src/main/Cargo.toml'],
    { cwd: checkout, encoding: 'utf8', env }
  ).trim();
}

afterEach(() => {
  for (const root of roots.splice(0)) {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

describe('build isolation between worktrees', () => {
  it.skipIf(cargoMissing)(
    'never links the code of another worktree that shares CARGO_TARGET_DIR',
    () => {
      const root = createRoot();
      const { CARGO_BUILD_BUILD_DIR: _, ...inherited } = process.env;
      const env = { ...inherited, CARGO_TARGET_DIR: path.join(root, 'shared') };
      const main = createCheckout(path.join(root, 'main'), 'main');
      const sibling = createCheckout(path.join(root, 'sibling'), 'sibling');
      const nestedOnOlderBranch = createCheckout(
        path.join(main, '.claude', 'worktrees', 'nested'),
        'nested'
      );
      addCargoConfig(main);
      addCargoConfig(sibling);

      expect(runApp(main, env)).toBe('main');
      expect(runApp(sibling, env)).toBe('sibling');
      expect(runApp(nestedOnOlderBranch, env)).toBe('nested');
      expect(runApp(main, env)).toBe('main');
    },
    120000
  );

  it('replaces an inherited shared folder in the dev scripts', () => {
    const root = createRoot();
    const target = path.join(root, 'src', 'main', 'target');

    expect(
      privateCargoEnv(root, {
        PATH: 'kept',
        CARGO_TARGET_DIR: 'shared',
        CARGO_BUILD_BUILD_DIR: 'shared',
      })
    ).toEqual({
      PATH: 'kept',
      CARGO_TARGET_DIR: target,
      CARGO_BUILD_BUILD_DIR: target,
    });
  });
});
