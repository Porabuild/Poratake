import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const DOC = 'docs/gpui-vendoring.md';
const SECTION = '## Current downstream patch inventory';
const VENDORED_SOURCE = /^vendor\/gpui[^/]*\/src\//;

export function inventoryFiles(markdown) {
  const start = markdown.indexOf(SECTION);
  if (start < 0) throw new Error(`${DOC} has no "${SECTION}" section`);
  const end = markdown.indexOf('\n## ', start + SECTION.length);
  const files = new Set();
  for (const row of markdown
    .slice(start, end < 0 ? undefined : end)
    .split('\n')) {
    const cell = row.split('|')[2];
    if (!cell) continue;
    let dir = null;
    for (const [, entry] of cell.matchAll(/`([^`]+)`/g)) {
      dir = entry.includes('/') ? path.posix.dirname(entry) : dir;
      if (dir)
        files.add(`vendor/${entry.includes('/') ? entry : `${dir}/${entry}`}`);
    }
  }
  return files;
}

export function uncoveredFiles(changed, inventory) {
  return changed.filter(
    file => VENDORED_SOURCE.test(file) && !inventory.has(file)
  );
}

export function isUpgrade(cargoDiff) {
  return /^[+-]version\s*=/m.test(cargoDiff);
}

function git(args) {
  return execFileSync('git', args, { cwd: root, encoding: 'utf8' });
}

function main() {
  const base = process.argv[2];
  const range = base ? [base, 'HEAD'] : ['--cached'];
  const changed = git(['diff', '--name-only', ...range])
    .split('\n')
    .filter(Boolean);
  const inventory = inventoryFiles(
    fs.readFileSync(path.join(root, DOC), 'utf8')
  );
  const problems = [...inventory]
    .filter(file => !fs.existsSync(path.join(root, file)))
    .map(file => `${DOC} names ${file}, which does not exist`);
  const upgrade = isUpgrade(
    git(['diff', '-U0', ...range, '--', 'vendor/*/Cargo.toml'])
  );
  if (!upgrade) {
    problems.push(
      ...uncoveredFiles(changed, inventory).map(
        file => `${file} changed but is not in the ${DOC} patch inventory`
      )
    );
  }
  if (!problems.length) return;
  console.error(problems.join('\n'));
  process.exit(1);
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  main();
}
