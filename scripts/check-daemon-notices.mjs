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

function tomlSectionValue(toml, sectionName, key) {
  let inSection = false;
  for (const line of toml.split(/\r?\n/)) {
    const trimmed = line.replace(/#.*$/, '').trim();
    if (!trimmed) continue;
    if (trimmed.startsWith('[')) {
      inSection = trimmed === `[${sectionName}]`;
      continue;
    }
    if (!inSection) continue;
    const match = trimmed.match(new RegExp(`^${key}\\s*=\\s*["']([^"']+)["']`));
    if (match) return match[1];
  }
  return undefined;
}

export function vendoredGpuiPatchedCrates(cargoTomlContent) {
  const lines = cargoTomlContent.split(/\r?\n/);
  let inPatchSection = false;
  const dirs = [];
  for (const line of lines) {
    const trimmed = line.replace(/#.*$/, '').trim();
    if (!trimmed) continue;
    if (trimmed.startsWith('[')) {
      inPatchSection =
        trimmed === '[patch.crates-io]' || trimmed === '[patch."crates-io"]';
      continue;
    }
    if (!inPatchSection) continue;
    const match = trimmed.match(
      /path\s*=\s*["']([^"']*vendor\/gpui[^"']*)["']/
    );
    if (match) {
      const normalized = match[1]
        .slice(match[1].indexOf('vendor/gpui'))
        .replace(/\/+$/, '');
      dirs.push(normalized);
    }
  }
  return [...new Set(dirs)].toSorted();
}

export function missingVendoredGpuiNotices(patchedDirs, section) {
  const listed = new Set(
    [...section.matchAll(/^\|\s*`(vendor\/gpui[^`]*)`\s*\|/gm)].map(
      ([, v]) => v
    )
  );
  return patchedDirs.filter(dir => !listed.has(dir));
}

export function heroGpuiVersionMismatches({
  cargoToml,
  appCargoToml,
  vendoringDoc,
  upstreamJson,
}) {
  const mismatches = [];
  const workspaceHero = tomlSectionValue(
    cargoToml,
    'workspace.dependencies',
    'herogpui'
  )?.replace(/^=/, '');
  const docHeroPin = vendoringDoc.match(/`herogpui\s*=\s*"=([^"]+)"`/)?.[1];
  const docHeroSnapshot = vendoringDoc.match(
    /^HeroGPUI `([^`]+)` uses GPUI `([^`]+)`/m
  );
  const upstreamHero = upstreamJson.heroGpuiVersion;
  const upstreamTag = upstreamJson.tag;
  const appGpui = tomlSectionValue(
    appCargoToml,
    'dependencies',
    'gpui'
  )?.replace(/^=/, '');
  const docGpuiSnapshot = docHeroSnapshot?.[2];
  const upstreamGpui = upstreamJson.gpuiVersion;
  if (!workspaceHero || !upstreamHero || workspaceHero !== upstreamHero) {
    mismatches.push(
      `herogpui mismatch: Cargo.toml=${workspaceHero}, upstream.json=${upstreamHero}`
    );
  }
  if (!upstreamHero || upstreamTag !== `v${upstreamHero}`) {
    mismatches.push(
      `herogpui tag mismatch: tag=${upstreamTag}, expected=v${upstreamHero}`
    );
  }
  if (!docHeroPin || !workspaceHero || docHeroPin !== workspaceHero) {
    mismatches.push(
      `herogpui doc pin mismatch: docs/gpui-vendoring.md=${docHeroPin}, Cargo.toml=${workspaceHero}`
    );
  }
  if (
    !docHeroSnapshot?.[1] ||
    !workspaceHero ||
    docHeroSnapshot[1] !== workspaceHero
  ) {
    mismatches.push(
      `herogpui doc snapshot mismatch: docs/gpui-vendoring.md=${docHeroSnapshot?.[1]}, Cargo.toml=${workspaceHero}`
    );
  }
  if (
    !appGpui ||
    !upstreamGpui ||
    !docGpuiSnapshot ||
    appGpui !== upstreamGpui ||
    docGpuiSnapshot !== appGpui
  ) {
    mismatches.push(
      `gpui mismatch: app-gpui=${appGpui}, docs/gpui-vendoring.md=${docGpuiSnapshot}, upstream.json=${upstreamGpui}`
    );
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
  const markdown = fs.readFileSync(path.join(root, NOTICES), 'utf8');
  const nativeSection = noticesSection(markdown, SECTION);
  const linuxSection = noticesSection(markdown, LINUX_SECTION);
  const cargoToml = fs.readFileSync(
    path.join(root, 'src/main/Cargo.toml'),
    'utf8'
  );
  const appCargoToml = fs.readFileSync(
    path.join(root, 'src/main/app-gpui/Cargo.toml'),
    'utf8'
  );
  const vendoringDoc = fs.readFileSync(
    path.join(root, 'docs/gpui-vendoring.md'),
    'utf8'
  );
  const upstreamJson = JSON.parse(
    fs.readFileSync(
      path.join(root, '.agents/skills/herogpui/upstream.json'),
      'utf8'
    )
  );
  const missingVendored = missingVendoredGpuiNotices(
    vendoredGpuiPatchedCrates(cargoToml),
    linuxSection
  );
  let vendoredOk = true;
  if (missingVendored.length > 0) {
    console.error(
      `${NOTICES} "${LINUX_SECTION}" does not list these vendored GPUI crates:\n${missingVendored
        .map(dir => `  ${dir}`)
        .join('\n')}`
    );
    vendoredOk = false;
  }
  const versionMismatches = heroGpuiVersionMismatches({
    cargoToml,
    appCargoToml,
    vendoringDoc,
    upstreamJson,
  });
  let versionsOk = true;
  if (versionMismatches.length > 0) {
    console.error(
      `HeroGPUI/GPUI version parity failed:\n${versionMismatches
        .map(item => `  ${item}`)
        .join('\n')}`
    );
    versionsOk = false;
  }
  if (spawnSync('cargo', ['--version']).status !== 0) {
    if (process.env.CI) {
      console.error(
        'cargo is required in CI to check the Windows and Linux daemon notices.'
      );
      return 1;
    }
    console.log('Skipping the daemon notices check: cargo is not installed.');
    return vendoredOk && versionsOk ? 0 : 1;
  }
  const lockVersions = parseCargoLock(
    fs.readFileSync(path.join(root, CARGO_LOCK), 'utf8')
  );
  const winOk = checkWindowsDaemonNotices(nativeSection);
  const linuxOk = checkLinuxDaemonNotices(
    `${nativeSection}\n${linuxSection}`,
    linuxSection,
    lockVersions
  );
  return winOk && linuxOk && vendoredOk && versionsOk ? 0 : 1;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) {
  process.exit(main());
}
