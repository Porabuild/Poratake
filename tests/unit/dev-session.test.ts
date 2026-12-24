import { afterEach, expect, it, vi } from 'vitest';

const { execFileSync, seedBuild } = vi.hoisted(() => ({
  execFileSync: vi.fn(),
  seedBuild: vi.fn(),
}));

vi.mock('node:child_process', () => ({ execFileSync }));
vi.mock('../../scripts/build-seed.mjs', () => ({ seedBuild }));

const { buildDaemon } = await import('../../scripts/dev-session.mjs');
const originalPlatform = process.platform;

afterEach(() => {
  Object.defineProperty(process, 'platform', { value: originalPlatform });
  vi.clearAllMocks();
});

it.each([
  [
    'win32',
    '--package poratake-daemon --package poratake-gpui --bin poratake-daemon',
  ],
  ['linux', '--package poratake-daemon-linux'],
])(
  'builds the %s daemon with the dev profile after seeding',
  async (platform, selection) => {
    Object.defineProperty(process, 'platform', { value: platform });
    const env = { CARGO_TARGET_DIR: 'private' };

    await buildDaemon('test', env);

    expect(execFileSync).toHaveBeenCalledTimes(2);
    expect(execFileSync.mock.calls[0][1]).toEqual([
      'scripts/generate-daemon-contract.mjs',
      '--check',
    ]);
    const [command, args, options] = execFileSync.mock.calls[1];
    expect([command, ...args].join(' ')).toBe(
      `cargo build --locked --manifest-path src/main/Cargo.toml ${selection}`
    );
    expect(options.env).toBe(env);
    expect(seedBuild.mock.invocationCallOrder[0]).toBeLessThan(
      execFileSync.mock.invocationCallOrder[1]
    );
  }
);
