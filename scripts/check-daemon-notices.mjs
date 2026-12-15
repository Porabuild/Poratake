import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const NOTICES = 'THIRD_PARTY_NOTICES.md';
const SECTION = '## Native daemons';
const TARGETS = ['x86_64-pc-windows-msvc', 'aarch64-pc-windows-msvc'];

export function noticesSection(markdown) {
  const start = markdown.indexOf(SECTION);
  if (start < 0) throw new Error(`${NOTICES} has no "${SECTION}" section`);
  const end = markdown.indexOf('\n## ', start + SECTION.length);
  return markdown.slice(start, end < 0 ? undefined : end);
}

export function unlistedCrates(crates, section) {
  const listed = new Set(
    [...section.matchAll(/`([a-z0-9][a-z0-9_-]*)`/g)].map(([, name]) => name)
  );
  return crates.filter(
    crate => !crate.startsWith('poratake-') && !listed.has(crate)
  );
}

export function treeCrates(output) {
  return [
    ...new Set(
      output
        .split('\n')
        .map(line => line.trim().split(' ')[0])
        .filter(Boolean)
    ),
  ].toSorted();
}

function daemonCrates() {
  const output = TARGETS.map(target => {
    const result = spawnSync(
      'cargo',
      [
        'tree',
        '--locked',
        '--manifest-path',
        'src/main/Cargo.toml',
        '--package',
        'poratake-daemon',
        '--edges',
        'normal,build',
        '--target',
        target,
        '--prefix',
        'none',
        '--format',
        '{p}',
      ],
      { cwd: root, encoding: 'utf8' }
    );
    if (result.status !== 0)
      throw new Error(result.stderr || 'cargo tree failed');
    return result.stdout;
  }).join('\n');
  return treeCrates(output);
}

function main() {
  if (spawnSync('cargo', ['--version']).status !== 0) {
    if (process.env.CI) {
      console.error(
        'cargo is required in CI to check the Windows daemon notices.'
      );
      return 1;
    }
    console.log(
      'Skipping the Windows daemon notices check: cargo is not installed.'
    );
    return 0;
  }
  const section = noticesSection(
    fs.readFileSync(path.join(root, NOTICES), 'utf8')
  );
  const missing = unlistedCrates(daemonCrates(), section);
  if (missing.length === 0) return 0;
  console.error(
    `${NOTICES} "${SECTION}" does not list these crates the Windows daemon links:\n${missing
      .map(crate => `  ${crate}`)
      .join('\n')}`
  );
  return 1;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) {
  process.exit(main());
}
