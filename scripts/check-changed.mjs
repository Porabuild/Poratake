import { execFileSync, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import { REPO_ROOT, runRustChecks } from './check-daemon-win.mjs';

const NOT_RUST_INPUT = [
  /^(\.githooks|\.github|docs|licenses|tests)\//,
  /^scripts\/(?!check-daemon-win\.mjs$|parity\/baselines\/)/,
  /^src\/main\/daemon\//,
  /^[^/]+\.md$/,
  /^(\.gitignore|\.oxfmtrc\.json|\.oxlintrc\.json|bun\.lock|vitest\.config\.mjs)$/,
];

const DEPENDENCY_INPUT =
  /(^|\/)(Cargo\.(toml|lock)|deny\.toml|THIRD_PARTY_NOTICES\.md|check-daemon-notices\.mjs)$/;

export const SLOW_TESTS = {
  'tests/unit/visual-profile-timeout.test.ts': /^scripts\/parity\//,
};

export function planChecks(files) {
  const skippedTests = Object.entries(SLOW_TESTS)
    .filter(
      ([test, inputs]) =>
        !files.some(file => file === test || inputs.test(file))
    )
    .map(([test]) => test);

  return {
    skippedTests,
    dependencies: files.some(file => DEPENDENCY_INPUT.test(file)),
    rust: files.some(
      file => !NOT_RUST_INPUT.some(pattern => pattern.test(file))
    ),
  };
}

const git = args =>
  execFileSync('git', args, { cwd: REPO_ROOT, encoding: 'utf8' });

function changedFiles() {
  const base = git(['merge-base', 'HEAD', 'origin/main']).trim();
  return [
    git(['diff', '--name-only', '--no-renames', '-z', base]),
    git(['ls-files', '--others', '--exclude-standard', '-z']),
  ]
    .flatMap(output => output.split('\0'))
    .filter(Boolean);
}

function runScript(name, args = []) {
  const { status } = spawnSync('bun', ['run', name, ...args], {
    cwd: REPO_ROOT,
    stdio: 'inherit',
  });
  return status ?? 1;
}

function runChecks({ skippedTests, dependencies, rust }) {
  const runsRust = rust && process.platform === 'win32';
  const steps = [
    () => runScript('check:daemon-contract'),
    () => runScript('check:entry-points'),
    () => runScript('check:gpui-inventory'),
    ...(dependencies ? [() => runScript('check:daemon-notices')] : []),
    () => runScript('lint'),
    () => runScript('format:check'),
    () =>
      runScript(
        'test',
        skippedTests.map(test => `--exclude=${test}`)
      ),
    ...(runsRust ? [() => runRustChecks({ dependencies })] : []),
  ];

  for (const step of steps) {
    const status = step();
    if (status !== 0) return status;
  }

  const skipped = [
    ...(dependencies ? [] : ['dependency notices, licenses and advisories']),
    ...skippedTests,
    ...(runsRust ? [] : ['Rust checks']),
  ];
  console.log(
    `[check:changed] passed. Not run here, left to CI: ${skipped.join(', ') || 'nothing'}.`
  );
  return 0;
}

const invokedDirectly =
  process.argv[1] !== undefined &&
  path.normalize(fileURLToPath(import.meta.url)) ===
    path.normalize(path.resolve(process.argv[1]));

if (invokedDirectly) {
  const files = changedFiles();
  if (!files.length) {
    console.log('[check:changed] nothing changed since origin/main.');
    process.exit(0);
  }
  process.exit(runChecks(planChecks(files)));
}
