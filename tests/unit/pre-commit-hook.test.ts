import { afterEach, describe, expect, it } from 'vitest';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const hookPath = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  '../../.githooks/pre-commit'
);
const systemPath = '/usr/bin:/bin';
const systemBunInstalled = ['/opt/homebrew/bin/bun', '/usr/local/bin/bun'].some(
  candidate => fs.existsSync(candidate)
);
const roots: string[] = [];

function createRoot(): string {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'poratake-pre-commit-'));
  roots.push(root);
  return root;
}

function installBun(dir: string, marker: string): void {
  fs.mkdirSync(dir, { recursive: true });
  const bun = path.join(dir, 'bun');
  fs.writeFileSync(bun, `#!/bin/sh\necho "$0" >> "${marker}"\n`);
  fs.chmodSync(bun, 0o755);
}

function runHook(home: string, searchPath: string) {
  const repo = path.join(home, 'repo');
  fs.mkdirSync(repo, { recursive: true });
  spawnSync('git', ['init', '--quiet'], {
    cwd: repo,
    env: { PATH: systemPath, HOME: home },
  });
  return spawnSync('sh', [hookPath], {
    cwd: repo,
    env: { PATH: searchPath, HOME: home },
    encoding: 'utf8',
  });
}

afterEach(() => {
  for (const root of roots.splice(0)) {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

describe.skipIf(process.platform === 'win32')('pre-commit hook', () => {
  it('uses bun from PATH', () => {
    const home = createRoot();
    const marker = path.join(home, 'bun-calls');
    const bin = path.join(home, 'path-bin');
    installBun(bin, marker);

    const result = runHook(home, `${bin}:${systemPath}`);

    expect(result.status).toBe(0);
    expect(fs.readFileSync(marker, 'utf8')).toContain(path.join(bin, 'bun'));
  });

  it('finds bun in its standard install location when PATH lacks it', () => {
    const home = createRoot();
    const marker = path.join(home, 'bun-calls');
    const installed = path.join(home, '.bun', 'bin');
    installBun(installed, marker);

    const result = runHook(home, systemPath);

    expect(result.status).toBe(0);
    expect(fs.readFileSync(marker, 'utf8')).toContain(
      path.join(installed, 'bun')
    );
  });

  it.skipIf(systemBunInstalled)(
    'reports a missing bun instead of a stale daemon contract',
    () => {
      const home = createRoot();

      const result = runHook(home, systemPath);

      expect(result.status).toBe(1);
      expect(result.stderr).toContain('bun was not found');
      expect(result.stdout).not.toContain('daemon contract');
    }
  );
});
