import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const NOTICES = 'THIRD_PARTY_NOTICES.md';
const CARGO_LOCK = 'src/main/Cargo.lock';
const SECTION = '## Native daemons';
const LINUX_SECTION = '## Poratake GPUI shell and Rust daemon crates';
const WINDOWS_TARGETS = ['x86_64-pc-windows-msvc', 'aarch64-pc-windows-msvc'];
const LINUX_TARGETS = ['x86_64-unknown-linux-gnu', 'aarch64-unknown-linux-gnu'];

export function noticesSection(markdown, heading = SECTION) {
  const start = markdown.indexOf(heading);
  if (start < 0) throw new Error(`${NOTICES} has no "${heading}" section`);
  const end = markdown.indexOf('\n## ', start + heading.length);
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

export function parseCargoLock(lockContent) {
  const versions = new Map();
  for (const match of lockContent.matchAll(
    /^\[\[package\]\]\r?\nname = "([^"]+)"\r?\nversion = "([^"]+)"/gm
  )) {
    const [, name, version] = match;
    if (!versions.has(name)) versions.set(name, new Set());
    versions.get(name).add(version);
  }
  return versions;
}

export function tableVersions(section) {
  return [...section.matchAll(/^\|\s*`([^`]+)`\s*\|\s*([^\s|]+)\s*\|/gm)].map(
    ([, crate, version]) => ({ crate, version })
  );
}

export function staleTableVersions(section, lockVersions) {
  const mismatches = [];
  for (const { crate, version } of tableVersions(section)) {
    const locked = lockVersions.get(crate);
    if (locked && !locked.has(version)) {
      mismatches.push({
        crate,
        listed: version,
        locked: [...locked].toSorted(),
      });
    }
  }
  return mismatches;
}

function queryCargoTree(pkg, targets, depth = null) {
  const output = targets
    .map(target => {
      const args = [
        'tree',
        '--locked',
        '--manifest-path',
        'src/main/Cargo.toml',
        '--package',
        pkg,
        '--edges',
        'normal,build',
        '--target',
        target,
        '--prefix',
        'none',
        '--format',
        '{p}',
      ];
      if (depth !== null) args.push('--depth', String(depth));
      const result = spawnSync('cargo', args, { cwd: root, encoding: 'utf8' });
      if (result.status !== 0)
        throw new Error(result.stderr || `cargo tree failed for ${pkg}`);
      return result.stdout;
    })
    .join('\n');
  return treeCrates(output);
}

function checkWindowsDaemonNotices(nativeSection) {
  const crates = queryCargoTree('poratake-daemon', WINDOWS_TARGETS);
  const missing = unlistedCrates(crates, nativeSection);
  if (missing.length === 0) return true;
  console.error(
    `${NOTICES} "${SECTION}" does not list these crates the Windows daemon links:\n${missing
      .map(crate => `  ${crate}`)
      .join('\n')}`
  );
  return false;
}

function checkLinuxDaemonNotices(combinedSection, linuxSection, lockVersions) {
  const linuxDirect = queryCargoTree('poratake-daemon-linux', LINUX_TARGETS, 1);
  const commonCrates = queryCargoTree('poratake-daemon-common', LINUX_TARGETS);
  const linuxCrates = [
    ...new Set([...linuxDirect, ...commonCrates]),
  ].toSorted();
  const missing = unlistedCrates(linuxCrates, combinedSection);
  const mismatches = staleTableVersions(linuxSection, lockVersions);
  let ok = true;
  if (missing.length > 0) {
    console.error(
      `${NOTICES} does not list these crates used by the Linux daemon:\n${missing
        .map(crate => `  ${crate}`)
        .join('\n')}`
    );
    ok = false;
  }
  if (mismatches.length > 0) {
    console.error(
      `${NOTICES} "${LINUX_SECTION}" lists crate versions absent from ${CARGO_LOCK}:\n${mismatches
        .map(
          item =>
            `  ${item.crate}: listed ${item.listed}, locked ${item.locked.join(', ')}`
        )
        .join('\n')}`
    );
    ok = false;
  }
  return ok;
}

function main() {
  if (spawnSync('cargo', ['--version']).status !== 0) {
    if (process.env.CI) {
      console.error(
        'cargo is required in CI to check the Windows and Linux daemon notices.'
      );
      return 1;
    }
    console.log('Skipping the daemon notices check: cargo is not installed.');
    return 0;
  }
  const markdown = fs.readFileSync(path.join(root, NOTICES), 'utf8');
  const nativeSection = noticesSection(markdown, SECTION);
  const linuxSection = noticesSection(markdown, LINUX_SECTION);
  const lockVersions = parseCargoLock(
    fs.readFileSync(path.join(root, CARGO_LOCK), 'utf8')
  );
  const winOk = checkWindowsDaemonNotices(nativeSection);
  const linuxOk = checkLinuxDaemonNotices(
    `${nativeSection}\n${linuxSection}`,
    linuxSection,
    lockVersions
  );
  return winOk && linuxOk ? 0 : 1;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) {
  process.exit(main());
}
