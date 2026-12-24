import path from 'node:path';

export const cargoTargetDir = root => path.join(root, 'src', 'main', 'target');

export const privateCargoEnv = (root, env = process.env) => ({
  ...env,
  CARGO_TARGET_DIR: cargoTargetDir(root),
  CARGO_BUILD_BUILD_DIR: cargoTargetDir(root),
});
