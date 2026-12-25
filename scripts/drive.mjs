import { execFileSync, spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { cargoTargetDir, privateCargoEnv } from './cargo-target.mjs';
import { stopProcessTree } from './dev-lock.mjs';
import { buildDaemon } from './dev-session.mjs';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const BINARY = `poratake-gpui${process.platform === 'win32' ? '.exe' : ''}`;
const PNG_SIGNATURE = Buffer.from([
  0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a,
]);
const PNG_END = Buffer.from([0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82]);
const QUIT_TIMEOUT_MS = 10000;

export const SCENARIOS = {
  'capture-screen': {
    description:
      'Full-screen screenshot through the tray intent, saved to the scratch profile and recorded in its history',
    args: ['--intent', 'capture-screen'],
    expectation: 'screenshot',
    timeoutMs: 30000,
  },
  'open-settings': {
    description:
      'Open the Settings window on a scratch profile and verify clean shutdown without panics',
    args: ['--intent', 'open-settings'],
    expectation: 'window',
    settleMs: 1200,
    timeoutMs: 20000,
  },
  'open-history': {
    description:
      'Open the History window with a seeded scratch profile and verify clean shutdown without panics',
    args: ['--intent', 'history'],
    expectation: 'window',
    settleMs: 1200,
    seedHistory: true,
    timeoutMs: 20000,
  },
  'open-video-editor': {
    description:
      'Open the Video Editor window on a scratch profile and verify clean shutdown without panics',
    args: ['--intent', 'open-in-video-editor'],
    expectation: 'window',
    settleMs: 1200,
    timeoutMs: 20000,
  },
};

export function scratchConfig() {
  return {
    general: { startOnLogin: false, playSoundOnScreenshot: false },
    screenshot: {
      autoCopyToClipboard: false,
      captureToClipboard: false,
      showPreview: false,
      hideDesktopIcons: false,
    },
    onboarding: { completed: true },
  };
}

export function seedScratchProfile(
  profile,
  scenario,
  mediaDir = path.join(profile, 'media')
) {
  fs.mkdirSync(mediaDir, { recursive: true });
  fs.writeFileSync(
    path.join(profile, 'config.json'),
    JSON.stringify(scratchConfig(), null, 2)
  );
  if (!scenario.seedHistory) return;
  const samplePath = path.join(mediaDir, 'seed-capture.png');
  const samplePng = Buffer.from(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==',
    'base64'
  );
  fs.writeFileSync(samplePath, samplePng);
  const entry = {
    id: 'seed-capture',
    type: 'screenshot',
    originalPath: samplePath,
    timestamp: Date.now(),
  };
  fs.writeFileSync(
    path.join(profile, 'history.json'),
    `${JSON.stringify([entry], null, 2)}\n`
  );
}

export function parseArgs(argv) {
  const options = { build: true, list: false, scenario: null };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--no-build') options.build = false;
    else if (arg === '--list') options.list = true;
    else if (arg === '--timeout-ms' || arg.startsWith('--timeout-ms=')) {
      const raw =
        arg === '--timeout-ms' ? argv[++i] : arg.slice('--timeout-ms='.length);
      const parsed = Number(raw);
      if (!Number.isInteger(parsed) || parsed <= 0) {
        throw new Error(`invalid --timeout-ms value: ${raw ?? 'missing'}`);
      }
      options.timeoutMs = parsed;
    } else if (arg.startsWith('--')) throw new Error(`unknown option ${arg}`);
    else if (options.scenario) throw new Error(`unexpected argument ${arg}`);
    else options.scenario = arg;
  }
  if (!options.list && !Object.hasOwn(SCENARIOS, options.scenario ?? '')) {
    throw new Error(
      `pick a scenario: ${Object.keys(SCENARIOS).join(', ')} (got ${options.scenario ?? 'none'})`
    );
  }
  return options;
}

export function readPng(file) {
  let bytes;
  try {
    bytes = fs.readFileSync(file);
  } catch {
    return null;
  }
  if (bytes.length < 33 || !bytes.subarray(0, 8).equals(PNG_SIGNATURE))
    return null;
  if (!bytes.subarray(bytes.length - 8).equals(PNG_END)) return null;
  return {
    bytes: bytes.length,
    width: bytes.readUInt32BE(16),
    height: bytes.readUInt32BE(20),
  };
}

function findPng(dir) {
  let names;
  try {
    names = fs.readdirSync(dir);
  } catch {
    return null;
  }
  for (const name of names) {
    if (name.startsWith('.') || !name.toLowerCase().endsWith('.png')) continue;
    const file = path.join(dir, name);
    const png = readPng(file);
    if (png) return { file, ...png };
  }
  return null;
}

function watchUntil(dir, check, timeoutMs, timeoutMessage, child = null) {
  fs.mkdirSync(dir, { recursive: true });
  return new Promise((resolve, reject) => {
    let settled = false;
    const onExit = code =>
      finish(new Error(`the app exited early with code ${code}`));
    const onChildError = err =>
      finish(new Error(`the app process failed: ${err.message}`));
    const watcher = fs.watch(dir, () => {
      const found = check();
      if (found) finish(null, found);
    });
    watcher.on('error', err => finish(err));
    const timer = setTimeout(() => {
      const found = check();
      if (found) finish(null, found);
      else finish(new Error(timeoutMessage));
    }, timeoutMs);
    const immediate = setImmediate(() => {
      if (settled) return;
      const found = check();
      if (found) finish(null, found);
    });
    if (child) {
      if (child.exitCode !== null) {
        onExit(child.exitCode);
        return;
      }
      child.once('exit', onExit);
      child.once('error', onChildError);
    }
    function finish(error, result) {
      if (settled) return;
      settled = true;
      watcher.close();
      clearImmediate(immediate);
      clearTimeout(timer);
      child?.off('exit', onExit);
      child?.off('error', onChildError);
      if (error) reject(error);
      else resolve(result);
    }
    const found = check();
    if (found) finish(null, found);
  });
}

export function waitForPng(dir, timeoutMs, child = null) {
  return watchUntil(
    dir,
    () => findPng(dir),
    timeoutMs,
    `no complete PNG appeared in ${dir} within ${timeoutMs} ms`,
    child
  );
}

export function waitForHistory(profile, file, timeoutMs, child = null) {
  return watchUntil(
    profile,
    () => {
      const history = readHistory(profile);
      return Array.isArray(history) ? historyEntry(history, file) : null;
    },
    timeoutMs,
    `history.json did not record ${file} within ${timeoutMs} ms`,
    child
  );
}

export function waitForWindowSettle(child, settleMs) {
  return new Promise((resolve, reject) => {
    if (child.exitCode !== null) {
      reject(new Error(`the app exited early with code ${child.exitCode}`));
      return;
    }
    let settled = false;
    const onExit = code =>
      finish(new Error(`the app exited early with code ${code}`));
    const onError = err =>
      finish(new Error(`the app process failed: ${err.message}`));
    const timer = setTimeout(
      () => finish(null, { windowOpened: true }),
      settleMs
    );
    child.once('exit', onExit);
    child.once('error', onError);
    function finish(error, value) {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      child.off('exit', onExit);
      child.off('error', onError);
      if (error) reject(error);
      else resolve(value);
    }
  });
}

function canonical(file) {
  const resolved = path.resolve(file);
  const real = fs.existsSync(resolved)
    ? fs.realpathSync.native(resolved)
    : resolved;
  return process.platform === 'win32' ? real.toLowerCase() : real;
}

export function historyEntry(history, file) {
  const target = canonical(file);
  return (
    history.find(
      item =>
        item.type === 'screenshot' &&
        canonical(item.originalPath ?? '') === target
    ) ?? null
  );
}

function readHistory(profile) {
  const file = path.join(profile, 'history.json');
  if (!fs.existsSync(file)) return [];
  try {
    return JSON.parse(fs.readFileSync(file, 'utf8'));
  } catch (error) {
    return error;
  }
}

function waitForExit(child, timeoutMs) {
  if (child.exitCode !== null) return Promise.resolve(child.exitCode);
  return new Promise(resolve => {
    const timer = setTimeout(() => resolve(null), timeoutMs);
    child.once('exit', code => {
      clearTimeout(timer);
      resolve(code);
    });
  });
}

export function tailLines(text, maxLines = 40) {
  const lines = text.trimEnd().split(/\r?\n/).filter(Boolean);
  return lines.slice(-maxLines);
}

async function build() {
  const env = privateCargoEnv(root);
  await buildDaemon('drive', env);
  execFileSync(
    'cargo',
    [
      'build',
      '--locked',
      '--manifest-path',
      'src/main/Cargo.toml',
      '--package',
      'poratake-gpui',
    ],
    { cwd: root, stdio: 'inherit', env }
  );
}

async function shutdownChild(binary, child, env) {
  if (child.pid === undefined) return { exitCode: null, forcedKill: false };
  if (child.exitCode === null) {
    spawnSync(binary, ['--intent', 'quit'], {
      env,
      stdio: 'ignore',
      timeout: QUIT_TIMEOUT_MS,
    });
  }
  let exitCode = await waitForExit(child, QUIT_TIMEOUT_MS);
  if (exitCode !== null) return { exitCode, forcedKill: false };
  stopProcessTree(child.pid, 'SIGTERM');
  exitCode = await waitForExit(child, QUIT_TIMEOUT_MS);
  return { exitCode, forcedKill: true };
}

export async function drive(options) {
  const scenario = SCENARIOS[options.scenario];
  const timeoutMs = options.timeoutMs ?? scenario.timeoutMs;
  if (options.build) await build();
  const binary = path.join(cargoTargetDir(root), 'debug', BINARY);
  if (!fs.existsSync(binary))
    throw new Error(`${binary} does not exist; drop --no-build`);

  const evidence = fs.mkdtempSync(
    path.join(os.tmpdir(), `poratake-drive-${options.scenario}-`)
  );
  const profile = path.join(evidence, 'profile');
  seedScratchProfile(profile, scenario);
  const env = { ...process.env, PORATAKE_CONFIG_DIR: profile };
  const logPath = path.join(evidence, 'app.log');
  const log = fs.openSync(logPath, 'w');

  const started = performance.now();
  const child = spawn(binary, scenario.args, {
    env,
    stdio: ['ignore', log, log],
    detached: process.platform !== 'win32',
  });
  let result = null;
  let failure = null;
  let exitCode = null;
  try {
    if (scenario.expectation === 'window') {
      result = await waitForWindowSettle(
        child,
        Math.min(scenario.settleMs ?? 1200, timeoutMs)
      );
      result.launchToSettleMs = Math.round(performance.now() - started);
    } else {
      result = await waitForPng(path.join(profile, 'media'), timeoutMs, child);
      result.launchToFileMs = Math.round(performance.now() - started);
      const remaining = Math.max(
        1000,
        Math.round(timeoutMs - (performance.now() - started))
      );
      await waitForHistory(profile, result.file, remaining, child);
    }
  } catch (error) {
    failure = error.message;
  } finally {
    const shutdown = await shutdownChild(binary, child, env);
    exitCode = shutdown.exitCode;
    if (shutdown.forcedKill) {
      failure ??= 'the app did not exit after --intent quit';
    }
    fs.closeSync(log);
  }
  const logs = path.join(profile, 'logs');
  const panicReports = fs.existsSync(logs)
    ? fs
        .readdirSync(logs)
        .filter(name => name.startsWith('panic-'))
        .map(name => path.join(logs, name))
    : [];
  if (result && scenario.expectation === 'screenshot') {
    const history = readHistory(profile);
    const entry = Array.isArray(history)
      ? historyEntry(history, result.file)
      : null;
    result.historyId = entry?.id ?? null;
    if (history instanceof Error)
      failure ??= `history.json is not valid JSON: ${history.message}`;
    if (!entry)
      failure ??= `history.json has no screenshot entry for ${result.file}`;
  }
  const appLog = fs.readFileSync(logPath, 'utf8');
  if (/panicked at/.test(appLog)) failure ??= 'the app log records a panic';
  if (panicReports.length)
    failure ??= `the app panicked: ${panicReports.join(', ')}`;

  const logTail = failure ? tailLines(appLog) : undefined;
  const manifest = {
    scenario: options.scenario,
    description: scenario.description,
    platform: `${process.platform}-${process.arch}`,
    binary,
    profile,
    result,
    failure,
    exitCode,
    panicReports,
    ...(logTail ? { logTail } : {}),
  };
  fs.writeFileSync(
    path.join(evidence, 'manifest.json'),
    `${JSON.stringify(manifest, null, 2)}\n`
  );
  return { evidence, manifest };
}

async function main() {
  let options;
  try {
    options = parseArgs(process.argv.slice(2));
  } catch (error) {
    console.error(`[drive] ${error.message}`);
    process.exit(2);
  }
  if (options.list) {
    for (const [name, scenario] of Object.entries(SCENARIOS)) {
      console.log(`${name}\t${scenario.description}`);
    }
    return;
  }
  const { evidence, manifest } = await drive(options);
  console.log(`[drive] evidence: ${evidence}`);
  console.log(
    JSON.stringify(manifest.result ?? { failure: manifest.failure }, null, 2)
  );
  if (
    manifest.failure &&
    Array.isArray(manifest.logTail) &&
    manifest.logTail.length
  ) {
    console.error(`[drive] app.log tail:\n${manifest.logTail.join('\n')}`);
  }
  process.exit(manifest.failure ? 1 : 0);
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) {
  await main();
}
