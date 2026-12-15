import { afterEach, describe, expect, it } from 'vitest';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const hook = path.resolve(__dirname, '../../.githooks/commit-msg');
const dirs: string[] = [];

function check(message: string, ...args: string[]) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'poratake-commit-msg-'));
  dirs.push(dir);
  const file = path.join(dir, 'COMMIT_EDITMSG');
  fs.writeFileSync(file, message);
  return spawnSync('sh', [hook, file, ...args], { encoding: 'utf8' });
}

function statuses(subjects: string[], ...args: string[]) {
  return Object.fromEntries(
    subjects.map(subject => [subject, check(`${subject}\n`, ...args).status])
  );
}

function all(subjects: string[], status: number) {
  return Object.fromEntries(subjects.map(subject => [subject, status]));
}

afterEach(() => {
  for (const dir of dirs.splice(0))
    fs.rmSync(dir, { recursive: true, force: true });
});

describe.skipIf(process.platform === 'win32')('commit-msg hook', () => {
  it('accepts the release-note prefixes, with or without a scope', () => {
    const subjects = [
      'feat: add scroll capture',
      'fix(capture): keep the outline on the window',
      'internal: lint the parity harness',
    ];
    expect(statuses(subjects)).toEqual(all(subjects, 0));
  });

  it('accepts merges, reverts, autosquash markers and the release bump only in commits', () => {
    const subjects = [
      "Merge branch 'main' into topic",
      'Revert "fix: keep the outline on the window"',
      'fixup! fix: keep the outline on the window',
      'chore: bump version to 1.0.9',
    ];
    expect(statuses(subjects)).toEqual(all(subjects, 0));
    expect(statuses(subjects, '--pr-title')).toEqual(all(subjects, 1));
  });

  it('reads the first non-comment line as the subject', () => {
    expect(
      check('# Please enter the commit message\n\nfix: restore hover\n').status
    ).toBe(0);
  });

  it('rejects subjects that release notes would drop or misfile', () => {
    const subjects = [
      'Dispatch user actions immediately',
      'refactor: consolidate capture windows',
      'chore: tidy imports',
      'fix:missing space',
      'Fix: capitalised prefix',
      '',
    ];
    expect(statuses(subjects)).toEqual(all(subjects, 1));
    expect(check('refactor: x\n').stderr).toContain('feat:, fix: or internal:');
  });
});
