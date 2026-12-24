import { execFileSync } from 'node:child_process';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { seedBuild } from './build-seed.mjs';
import { privateCargoEnv } from './cargo-target.mjs';
import {
  claimDevLock,
  clearDevLock,
  stopProcessTree,
  stopRunningDev,
  writeDevLock,
} from './dev-lock.mjs';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

const CARGO_DAEMONS = {
  win32: [
    '--package',
    'poratake-daemon',
    '--package',
    'poratake-gpui',
    '--bin',
    'poratake-daemon',
  ],
  linux: ['--package', 'poratake-daemon-linux'],
};

export async function buildDaemon(label, env) {
  const options = { stdio: 'inherit', cwd: root, env };
  execFileSync(
    process.execPath,
    ['scripts/generate-daemon-contract.mjs', '--check'],
    options
  );
  seedBuild(root, { env });

  const cargoDaemon = CARGO_DAEMONS[process.platform];
  if (cargoDaemon) {
    execFileSync(
      'cargo',
      [
        'build',
        '--locked',
        '--manifest-path',
        'src/main/Cargo.toml',
        ...cargoDaemon,
      ],
      options
    );
    return;
  }

  if (process.platform !== 'darwin') return;

  execFileSync('bun', ['scripts/build-daemon-dev.mjs'], options);

  const { ensureFFmpeg } = await import('./ensure-ffmpeg.mjs');
  if (!ensureFFmpeg(root, env)) {
    console.error(
      `[${label}] FFmpeg setup failed — install the prerequisites above and rerun`
    );
    process.exit(1);
  }
}

export async function runDevSession(label, start) {
  const env = privateCargoEnv(root);

  let stoppedPreviousSession = false;
  while (!claimDevLock(root)) {
    stoppedPreviousSession =
      (await stopRunningDev(root)) || stoppedPreviousSession;
    await new Promise(resolve => setTimeout(resolve, 50));
  }

  if (stoppedPreviousSession) {
    console.log(`[${label}] previous dev session terminated`);
  }

  await buildDaemon(label, env);

  const child = start({ root, env });
  writeDevLock(root, child.pid);

  for (const signal of ['SIGINT', 'SIGTERM']) {
    process.on(signal, () => stopProcessTree(child.pid, signal));
  }

  process.on('exit', () => clearDevLock(root));

  child.on('exit', code => {
    clearDevLock(root);
    process.exit(code ?? 1);
  });
}
