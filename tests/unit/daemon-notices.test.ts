import { describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';
import {
  noticesSection,
  treeCrates,
  unlistedCrates,
} from '../../scripts/check-daemon-notices.mjs';

const notices = `## Native daemons

MIT: \`base64\`, \`windows-core\`, and the Microsoft \`windows\` crates.

Permission is granted to use this serde_json software.

## Poratake GPUI shell

| \`indexmap\` | 2.0.0 | MIT |
`;

describe('Windows daemon notices', () => {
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

  it('finds the native daemons section in the shipped notices', () => {
    const section = noticesSection(
      readFileSync('THIRD_PARTY_NOTICES.md', 'utf8')
    );
    expect(section).toContain('rqrr');
    expect(section).not.toContain('## Poratake GPUI shell');
  });
});
