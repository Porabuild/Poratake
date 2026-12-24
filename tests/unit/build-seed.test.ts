import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { registryPackages, seedBuild } from '../../scripts/build-seed.mjs';

const LOCKFILE = `version = 4

[[package]]
name = "poratake-gpui"
version = "0.1.0"

[[package]]
name = "gpui"
version = "0.3.0"

[[package]]
name = "serde"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "forked"
version = "1.0.0"

[[package]]
name = "forked"
version = "2.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
`;
const compiledAt = new Date('2026-01-01T00:00:00Z');
const roots: string[] = [];

function createCheckout(toolchain = '1.0.0', lockfile = LOCKFILE): string {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'poratake-seed-'));
  roots.push(root);
  fs.mkdirSync(path.join(root, 'src', 'main'), { recursive: true });
  fs.writeFileSync(path.join(root, 'rust-toolchain.toml'), toolchain);
  fs.writeFileSync(path.join(root, 'src', 'main', 'Cargo.lock'), lockfile);
  return root;
}

const targetDir = (root: string) => path.join(root, 'src', 'main', 'target');
const unitDir = (root: string, name: string) =>
  path.join(targetDir(root), 'debug', 'build', name, 'hash');
const artifact = (root: string, name: string) =>
  path.join(unitDir(root, name), 'out', `lib${name}.rlib`);

function compile(root: string, name: string, contents = name): void {
  const file = artifact(root, name);
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, contents);
  for (const entry of [file, path.dirname(file), unitDir(root, name)]) {
    fs.utimesSync(entry, compiledAt, compiledAt);
  }
}

beforeEach(() => {
  vi.spyOn(console, 'log').mockReturnValue();
  vi.spyOn(console, 'warn').mockReturnValue();
});

afterEach(() => {
  vi.restoreAllMocks();
  for (const root of roots.splice(0)) {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

describe('build seed', () => {
  it('treats any package name with a local crate as local', () => {
    expect([...registryPackages(LOCKFILE)]).toEqual(['serde']);
    expect([...registryPackages(LOCKFILE.replaceAll('\n', '\r\n'))]).toEqual([
      'serde',
    ]);
  });

  it('copies registry crates with their file times and no workspace crates', () => {
    const donor = createCheckout();
    const root = createCheckout();
    for (const name of ['serde', 'gpui', 'poratake-gpui', 'forked']) {
      compile(donor, name);
    }

    expect(seedBuild(root, { env: {}, checkouts: [donor] })).toEqual({
      donor,
      units: 1,
    });
    expect(
      fs.readdirSync(path.join(targetDir(root), 'debug', 'build'))
    ).toEqual(['serde']);
    expect(fs.statSync(artifact(root, 'serde')).mtimeMs).toBe(
      compiledAt.getTime()
    );
    expect(fs.readdirSync(targetDir(root))).toEqual(['debug']);
  });

  it('skips a crate whose files are still being written', () => {
    const donor = createCheckout();
    const root = createCheckout();
    compile(donor, 'serde');
    fs.appendFileSync(artifact(donor, 'serde'), 'partial');

    expect(seedBuild(root, { env: {}, checkouts: [donor] })).toBeNull();
    expect(fs.existsSync(unitDir(root, 'serde'))).toBe(false);
  });

  it('prefers a donor with the same lockfile and ignores other toolchains', () => {
    const otherToolchain = createCheckout('2.0.0');
    const otherLockfile = createCheckout('1.0.0', `${LOCKFILE}\n`);
    const sameLockfile = createCheckout();
    const root = createCheckout();
    for (const donor of [sameLockfile, otherLockfile, otherToolchain]) {
      compile(donor, 'serde', donor);
    }

    seedBuild(root, {
      env: {},
      checkouts: [otherToolchain, otherLockfile, sameLockfile],
    });
    expect(fs.readFileSync(artifact(root, 'serde'), 'utf8')).toBe(sameLockfile);

    expect(
      seedBuild(createCheckout(), { env: {}, checkouts: [otherToolchain] })
    ).toBeNull();
  });

  it('removes copies that an interrupted run left behind', () => {
    const donor = createCheckout();
    const root = createCheckout();
    compile(donor, 'serde');
    const running = path.join(targetDir(root), `seed-${process.ppid}`);
    const abandoned = path.join(targetDir(root), 'seed-999999999');
    fs.mkdirSync(running, { recursive: true });
    fs.mkdirSync(abandoned);

    seedBuild(root, { env: {}, checkouts: [donor] });
    expect(fs.existsSync(running)).toBe(true);
    expect(fs.existsSync(abandoned)).toBe(false);
  });

  it('leaves CI and existing builds alone', () => {
    const donor = createCheckout();
    const root = createCheckout();
    compile(donor, 'serde');

    expect(
      seedBuild(root, { env: { CI: 'true' }, checkouts: [donor] })
    ).toBeNull();
    expect(fs.existsSync(targetDir(root))).toBe(false);

    compile(root, 'serde', 'own');
    expect(seedBuild(root, { env: {}, checkouts: [donor] })).toBeNull();
    expect(fs.readFileSync(artifact(root, 'serde'), 'utf8')).toBe('own');
  });
});
