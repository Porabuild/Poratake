import { describe, expect, it } from 'vitest';
import { readdirSync, readFileSync } from 'node:fs';
import path from 'node:path';

const root = process.cwd();
const nativeDir = path.join(root, 'tests', 'native');
const manifest = JSON.parse(
  readFileSync(path.join(nativeDir, 'manifest.json'), 'utf8')
) as { ci: string[]; probes: Record<string, string> };
const files = readdirSync(nativeDir).filter(name => name !== 'manifest.json');
const workflow = readFileSync(
  path.join(root, '.github', 'workflows', 'checks.yml'),
  'utf8'
);
const referenced = new Set(
  [...workflow.matchAll(/tests\/native\/([\w.-]+)/g)].map(match => match[1])
);

describe('native tests manifest', () => {
  it('classifies every file as a CI test or a manual probe', () => {
    const classified = new Set([
      ...manifest.ci,
      ...Object.keys(manifest.probes),
    ]);
    expect(files.filter(name => !classified.has(name))).toEqual([]);
    expect([...classified].filter(name => !files.includes(name))).toEqual([]);
    expect(manifest.ci.filter(name => name in manifest.probes)).toEqual([]);
  });

  it('runs every CI test in the Checks workflow and nothing else', () => {
    expect(manifest.ci.filter(name => !referenced.has(name))).toEqual([]);
    expect([...referenced].filter(name => !manifest.ci.includes(name))).toEqual(
      []
    );
  });

  it('says what each manual probe is for', () => {
    const undocumented = Object.entries(manifest.probes)
      .filter(([, purpose]) => purpose.trim().length < 20)
      .map(([name]) => name);
    expect(undocumented).toEqual([]);
  });
});
