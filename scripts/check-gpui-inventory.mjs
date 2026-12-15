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

export function packageVersion(manifest) {
  return (
    manifest?.match(/^\[package\][^[]*?^version\s*=\s*"([^"]+)"/ms)?.[1] ?? null
  );
}

function git(args) {
  return execFileSync('git', args, { cwd: root, encoding: 'utf8' });
}

function show(revision, file) {
  try {
    return execFileSync('git', ['show', `${revision}:${file}`], {
      cwd: root,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'ignore'],
    });
  } catch {
    return null;
  }
}

export const VENDORED_GPUI_MANIFEST = /^vendor\/gpui[^/]*\/Cargo\.toml$/;

export function isGpuiUpgrade(changed, readBefore, readAfter) {
  return changed
    .filter(file => VENDORED_GPUI_MANIFEST.test(file))
    .some(
      file =>
        packageVersion(readBefore(file)) !== packageVersion(readAfter(file))
    );
}

function main() {
  const base = process.argv[2];
  const range = base ? [base, 'HEAD'] : ['--cached'];
  const changed = git(['diff', '--name-only', '--diff-filter=ACMR', ...range])
    .split('\n')
    .filter(Boolean);
  const [before, after] = base ? [base, 'HEAD'] : ['HEAD', ''];
  const docContent =
    show(after, DOC) ?? fs.readFileSync(path.join(root, DOC), 'utf8');
  const inventory = inventoryFiles(docContent);
  const problems = [...inventory]
    .filter(file => !fs.existsSync(path.join(root, file)))
    .map(file => `${DOC} names ${file}, which does not exist`);
  const upgrade = isGpuiUpgrade(
    changed,
    file => show(before, file),
    file => show(after, file)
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

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) {
  main();
}
