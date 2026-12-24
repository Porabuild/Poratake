import { execFileSync } from 'node:child_process';
import {
  constants,
  cpSync,
  existsSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  renameSync,
  rmSync,
  statSync,
} from 'node:fs';
import path from 'node:path';
import { cargoTargetDir } from './cargo-target.mjs';
import { isAlive } from './dev-lock.mjs';

const SETTLED_MS = 60_000;

const unitsDir = root => path.join(cargoTargetDir(root), 'debug', 'build');

const readText = file => (existsSync(file) ? readFileSync(file, 'utf8') : null);
const readToolchain = root => readText(path.join(root, 'rust-toolchain.toml'));
const readLockfile = root =>
  readText(path.join(root, 'src', 'main', 'Cargo.lock'));

export function registryPackages(lockfile) {
  const registry = new Set();
  const local = new Set();
  for (const block of lockfile.split('[[package]]').slice(1)) {
    const name = /^name = "([^"]+)"/m.exec(block)?.[1];
    if (name) (/^source = /m.test(block) ? registry : local).add(name);
  }
  return new Set([...registry].filter(name => !local.has(name)));
}

function siblingCheckouts(root) {
  return execFileSync('git', ['worktree', 'list', '--porcelain'], {
    cwd: root,
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'ignore'],
  })
    .split(/\r?\n/)
    .filter(line => line.startsWith('worktree '))
    .map(line => path.resolve(line.slice('worktree '.length)))
    .filter(checkout => checkout !== path.resolve(root));
}

function findDonor(root, checkouts) {
  const toolchain = readToolchain(root);
  const lockfile = readLockfile(root);
  return checkouts
    .filter(checkout => existsSync(unitsDir(checkout)))
    .filter(checkout => readToolchain(checkout) === toolchain)
    .map(checkout => ({
      checkout,
      sameLockfile: readLockfile(checkout) === lockfile,
      usedAt: statSync(unitsDir(checkout)).mtimeMs,
    }))
    .toSorted(
      (a, b) =>
        Number(b.sameLockfile) - Number(a.sameLockfile) || b.usedAt - a.usedAt
    )[0]?.checkout;
}

function lastChange(directory) {
  return readdirSync(directory, { recursive: true }).reduce(
    (latest, name) =>
      Math.max(latest, statSync(path.join(directory, name)).mtimeMs),
    statSync(directory).mtimeMs
  );
}

function copySettledUnit(source, destination, now) {
  const changedAt = lastChange(source);
  if (now - changedAt < SETTLED_MS) return false;

  mkdirSync(path.dirname(destination), { recursive: true });
  cpSync(source, destination, {
    recursive: true,
    preserveTimestamps: true,
    mode: constants.COPYFILE_FICLONE,
  });
  if (lastChange(source) === changedAt) return true;

  rmSync(destination, { recursive: true, force: true });
  return false;
}

function copyRegistryUnits(source, destination, packages, now) {
  return readdirSync(source)
    .filter(name => packages.has(name))
    .flatMap(name =>
      readdirSync(path.join(source, name)).map(unit => path.join(name, unit))
    )
    .filter(unit =>
      copySettledUnit(
        path.join(source, unit),
        path.join(destination, unit),
        now
      )
    ).length;
}

function removeAbandonedSeeds(root) {
  const target = cargoTargetDir(root);
  if (!existsSync(target)) return;

  for (const name of readdirSync(target)) {
    const pid = /^seed-(\d+)$/.exec(name)?.[1];
    if (pid && !isAlive(Number(pid))) {
      rmSync(path.join(target, name), { recursive: true, force: true });
    }
  }
}

export function seedBuild(
  root,
  { env = process.env, checkouts, now = Date.now() } = {}
) {
  const target = unitsDir(root);
  if (env.CI || existsSync(target)) return null;

  const staging = path.join(cargoTargetDir(root), `seed-${process.pid}`);
  try {
    removeAbandonedSeeds(root);
    const donor = findDonor(root, checkouts ?? siblingCheckouts(root));
    if (!donor) return null;

    const packages = registryPackages(readLockfile(root));
    const units = copyRegistryUnits(unitsDir(donor), staging, packages, now);
    if (!units) return null;

    mkdirSync(path.dirname(target), { recursive: true });
    renameSync(staging, target);
    console.log(
      `[build-seed] reused ${units} compiled dependencies from ${donor}`
    );
    return { donor, units };
  } catch (error) {
    console.warn(`[build-seed] skipped: ${error.message}`);
    return null;
  } finally {
    rmSync(staging, { recursive: true, force: true });
  }
}
