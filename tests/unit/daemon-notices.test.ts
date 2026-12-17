import { describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';
import {
  noticesSection,
  parseCargoLock,
  staleTableVersions,
  tableVersions,
  treeCrates,
  unlistedCrates,
} from '../../scripts/check-daemon-notices.mjs';

const notices = `## Native daemons

MIT: \`base64\`, \`windows-core\`, and the Microsoft \`windows\` crates.

Permission is granted to use this serde_json software.

## Poratake GPUI shell and Rust daemon crates (src/main/app-gpui, src/main/daemon-common, src/main/daemon-linux)

| \`indexmap\` | 2.0.0 | MIT |
| \`xcb\` | 1.7.1 | MIT |
`;

const lockSample = `[[package]]
name = "indexmap"
version = "2.0.0"

[[package]]
name = "xcb"
version = "1.8.0"
`;

describe('daemon notices', () => {
  it('reads one entry per crate from cargo tree output', () => {
    expect(
      treeCrates(
        'serde v1.0.0\nwindows v0.62.0\nserde v1.0.0 (*)\nproc-macro2 v1.0.0\n\n'
      )
    ).toEqual(['proc-macro2', 'serde', 'windows']);
  });

  it('reports linked crates the native daemons section does not name in backticks', () => {
    const section = noticesSection(notices);
    expect(
      unlistedCrates(
        [
          'base64',
          'indexmap',
          'poratake-daemon',
          'poratake-daemon-linux',
          'serde',
          'serde_json',
          'use',
          'windows',
          'windows-core',
        ],
        section
      )
    ).toEqual(['indexmap', 'serde', 'serde_json', 'use']);
  });

  it('parses Cargo.lock versions and catches stale table versions', () => {
    const linuxSection = noticesSection(
      notices,
      '## Poratake GPUI shell and Rust daemon crates'
    );
    expect(tableVersions(linuxSection)).toEqual([
      { crate: 'indexmap', version: '2.0.0' },
      { crate: 'xcb', version: '1.7.1' },
    ]);
    const lockVersions = parseCargoLock(lockSample);
    expect(staleTableVersions(linuxSection, lockVersions)).toEqual([
      { crate: 'xcb', listed: '1.7.1', locked: ['1.8.0'] },
    ]);
  });

  it('finds Windows and Linux daemon sections and validates Cargo.lock parity in shipped notices', () => {
    const markdown = readFileSync('THIRD_PARTY_NOTICES.md', 'utf8');
    const nativeSection = noticesSection(markdown);
    expect(nativeSection).toContain('rqrr');
    expect(nativeSection).not.toContain('## Poratake GPUI shell');

    const linuxSection = noticesSection(
      markdown,
      '## Poratake GPUI shell and Rust daemon crates'
    );
    expect(linuxSection).toContain('pipewire');
    expect(linuxSection).toContain('xcb');

    const lockVersions = parseCargoLock(
      readFileSync('src/main/Cargo.lock', 'utf8')
    );
    expect(staleTableVersions(linuxSection, lockVersions)).toEqual([]);
  });
});
