import { describe, expect, it } from 'vitest';
import {
  cliFlags,
  environment,
  previewWindowTargets,
} from '../../scripts/generate-entry-points.mjs';

describe('entry-point map', () => {
  it('reports only the cfg gate written directly above a flag', () => {
    const gates = Object.fromEntries(
      cliFlags().map(({ flag, gate }) => [flag, gate])
    );
    expect(gates['--parity']).toBe('feature = "parity"');
    expect(gates['--intent']).toBeNull();
    expect(gates['--preview-window']).toBeNull();
  });

  it('lists preview targets without the flag that selects them', () => {
    const targets = previewWindowTargets();
    expect(targets).toContain('capture-preview');
    expect(targets).not.toContain('--preview-window');
  });

  it('lists only whole environment variable names', () => {
    const names = environment().flatMap(group =>
      group.names.map(({ name }) => name)
    );
    expect(names).toContain('PORATAKE_CONFIG_DIR');
    expect(
      names.filter(name => /^PORATAKE_(PARITY|NATIVE|TEST)$/.test(name))
    ).toEqual([]);
  });
});
