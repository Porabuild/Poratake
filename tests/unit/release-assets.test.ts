import { createHash } from 'node:crypto';
import {
  chmodSync,
  readFileSync,
  mkdirSync,
  mkdtempSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { afterEach, describe, expect, it } from 'vitest';

const roots: string[] = [];

afterEach(() => {
  roots
    .splice(0)
    .forEach(root => rmSync(root, { recursive: true, force: true }));
});

function createFixture(
  overrides: {
    version?: string;
    metadataPath?: string;
    metadataHash?: string;
    metadataSize?: number;
  } = {}
) {
  const version = '1.2.3';
  const root = mkdtempSync(path.join(tmpdir(), 'poratake-release-'));
  roots.push(root);
  const dmgPath = path.join(root, `Poratake-${version}-universal.dmg`);
  const zipPath = path.join(root, `Poratake-${version}-universal-mac.zip`);
  const metadataPath = path.join(root, 'latest-mac.yml');
  const resourcesPath = path.join(
    root,
    'mac-universal',
    'Poratake.app',
    'Contents',
    'Resources'
  );
  const zip = Buffer.from('zip-bytes');
  const hash = createHash('sha512').update(zip).digest('base64');

  writeFileSync(dmgPath, 'dmg-bytes');
  writeFileSync(zipPath, zip);
  for (const nativePath of [
    path.join(resourcesPath, 'daemon', 'poratake-daemon'),
    path.join(resourcesPath, 'binaries', 'ffmpeg', 'ffmpeg'),
    path.join(resourcesPath, 'binaries', 'whisper', 'whisper'),
  ]) {
    mkdirSync(path.dirname(nativePath), { recursive: true });
    writeFileSync(nativePath, 'native-bytes');
    chmodSync(nativePath, 0o755);
  }
  for (const licenseName of [
    'Poratake-AGPL-3.0.txt',
    'THIRD_PARTY_NOTICES.md',
    'FFmpeg-LGPL-2.1.txt',
    'HeroGPUI-Apache-2.0.txt',
    'ZXing-LICENSE.txt',
    'Geist-OFL-1.1.txt',
  ]) {
    const licensePath = path.join(resourcesPath, 'licenses', licenseName);
    mkdirSync(path.dirname(licensePath), { recursive: true });
    writeFileSync(licensePath, 'license-bytes');
  }
  const soundPath = path.join(resourcesPath, 'sounds', 'capture.wav');
  mkdirSync(path.dirname(soundPath), { recursive: true });
  writeFileSync(soundPath, 'sound-bytes');

  const fileName = overrides.metadataPath ?? path.basename(zipPath);
  const metadataHash = overrides.metadataHash ?? hash;
  const metadataSize = overrides.metadataSize ?? zip.length;
  writeFileSync(
    metadataPath,
    [
      `version: ${overrides.version ?? version}`,
      'files:',
      `  - url: ${fileName}`,
      `    sha512: ${metadataHash}`,
      `    size: ${metadataSize}`,
      `path: ${fileName}`,
      `sha512: ${metadataHash}`,
    ].join('\n')
  );

  return {
    version,
    dmgPath,
    zipPath,
    metadataPath,
    resourcesPath,
  };
}

function validate(fixture: ReturnType<typeof createFixture>) {
  return spawnSync(
    process.execPath,
    [
      path.join(process.cwd(), 'scripts', 'validate-release-assets.mjs'),
      fixture.version,
      fixture.dmgPath,
      fixture.zipPath,
      fixture.metadataPath,
      fixture.resourcesPath,
    ],
    { encoding: 'utf8' }
  );
}

describe('release asset validation', () => {
  it('accepts matching updater metadata and packaged native binaries', () => {
    expect(validate(createFixture()).status).toBe(0);
  });

  it('rejects a bundle missing a required license file', () => {
    const fixture = createFixture();
    rmSync(
      path.join(fixture.resourcesPath, 'licenses', 'Poratake-AGPL-3.0.txt')
    );
    const result = validate(fixture);
    expect(result.status).toBe(1);
    expect(result.stderr).toContain('Poratake-AGPL-3.0.txt');
  });

  it('rejects metadata for another version', () => {
    expect(validate(createFixture({ version: '9.9.9' })).status).toBe(1);
  });

  it('rejects metadata for another archive path', () => {
    expect(validate(createFixture({ metadataPath: 'stale.zip' })).status).toBe(
      1
    );
  });

  it('rejects a stale archive hash or size', () => {
    expect(validate(createFixture({ metadataHash: 'bogus' })).status).toBe(1);
    expect(validate(createFixture({ metadataSize: 1 })).status).toBe(1);
  });

  it('requires notarization for every published release path', () => {
    const workflow = readFileSync(
      path.join(process.cwd(), '.github', 'workflows', 'release.yml'),
      'utf8'
    );
    expect(workflow).not.toContain('inputs.notarize');
    expect(workflow).toContain('group: release-stable');
    expect(workflow).toContain('cancel-in-progress: false');
    expect(workflow).toMatch(/build-macos:\r?\n {4}needs: prepare/);
    expect(workflow).toMatch(/build-windows:\r?\n {4}needs: prepare/);
    expect(workflow).not.toMatch(/build-windows:\r?\n {4}needs: build-macos/);
    expect(workflow).toContain('uses: actions/upload-artifact@v7');
    expect(workflow).toContain('uses: actions/download-artifact@v8');
    expect(workflow).toContain('bun run build:gpui:mac');
    expect(workflow).toContain('bash scripts/package-gpui-mac.sh');
    expect(workflow).toContain('brew install nasm pkg-config cmake');
    expect(workflow).toContain(
      'security set-keychain-settings -lut 21600 build.keychain'
    );
    expect(workflow).toContain('release-draft-${{ github.run_id }}');
    expect(workflow).toContain('-f tag_name="$TAG"');
    expect(workflow).not.toContain('git push origin "v$VERSION"');
    expect(
      readFileSync(
        path.join(process.cwd(), 'scripts', 'build-whisper.sh'),
        'utf8'
      )
    ).toContain('whisper already built, skipping');
    expect(
      readFileSync(
        path.join(process.cwd(), 'scripts', 'build-ffmpeg.sh'),
        'utf8'
      )
    ).toContain('ffmpeg already built, skipping');
    const macPackageScript = readFileSync(
      path.join(process.cwd(), 'scripts', 'package-gpui-mac.sh'),
      'utf8'
    );
    expect(workflow).toContain('test -n "$PORATAKE_CODESIGN_IDENTITY"');
    expect(workflow).toContain('codesign --verify --deep --strict');
    expect(workflow).toContain('xcrun stapler validate');
    expect(macPackageScript).toContain('notarytool submit');
    expect(macPackageScript).toContain('stapler staple');
    expect(macPackageScript).toContain('stapler validate');
  });

  it('ships every bundled sound, keyboard samples included, on every platform', () => {
    const script = (name: string) =>
      readFileSync(path.join(process.cwd(), 'scripts', name), 'utf8');
    expect(script('package-gpui-linux.sh')).toContain(
      'cp -R "$ROOT_DIR/public/sounds/." "$STAGING/sounds/"'
    );
    expect(script('package-gpui-linux.sh')).toContain(
      'cp -R "$STAGING/sounds" "$DEB_ROOT/opt/Poratake/sounds"'
    );
    expect(script('package-gpui-mac.sh')).toContain(
      'cp -R "$ROOT_DIR/public/sounds/." "$RESOURCES/sounds/"'
    );
    expect(script('package-gpui-win.mjs')).toMatch(
      /cpSync\(\s*path\.join\(ROOT_DIR, 'public', 'sounds'\),\s*path\.join\(stageDir, 'sounds'\),\s*\{\s*recursive: true/
    );
  });

  it('installs and checks SPIRV-Headers for Linux Vulkan Whisper builds', () => {
    const workflow = readFileSync(
      path.join(process.cwd(), '.github', 'workflows', 'release.yml'),
      'utf8'
    );
    const whisperBuild = readFileSync(
      path.join(process.cwd(), 'scripts', 'build-whisper.sh'),
      'utf8'
    );
    expect(workflow).toContain('libvulkan-dev spirv-headers glslc');
    expect(workflow).toContain('SPIRV-Headers');
    expect(whisperBuild).toContain('has_spirv_headers');
    expect(whisperBuild).toContain('SPIRV-Headers');
  });

  it('validates Windows Velopack SHA256 digests and delta filenames', () => {
    const nupkgPaths = [
      'lib/net45/poratake-gpui.exe',
      'lib/net45/binaries/whisper/whisper.exe',
      'lib/net45/sounds/capture.wav',
      'lib/net45/licenses/Poratake-AGPL-3.0.txt',
      'lib/net45/licenses/THIRD_PARTY_NOTICES.md',
      'lib/net45/licenses/FFmpeg-LGPL-2.1.txt',
      'lib/net45/licenses/HeroGPUI-Apache-2.0.txt',
      'lib/net45/licenses/ZXing-LICENSE.txt',
      'lib/net45/licenses/Geist-OFL-1.1.txt',
    ];
    const createMinimalZip = (
      entries: Array<{ name: string; content: string }>,
      comment: Buffer = Buffer.alloc(0)
    ) => {
      const localParts: Buffer[] = [];
      const centralParts: Buffer[] = [];
      let offset = 0;
      for (const entry of entries) {
        const nameBuf = Buffer.from(entry.name, 'utf8');
        const dataBuf = Buffer.from(entry.content, 'utf8');
        const local = Buffer.alloc(30 + nameBuf.length + dataBuf.length);
        local.writeUInt32LE(0x04034b50, 0);
        local.writeUInt16LE(20, 4);
        local.writeUInt32LE(dataBuf.length, 18);
        local.writeUInt32LE(dataBuf.length, 22);
        local.writeUInt16LE(nameBuf.length, 26);
        nameBuf.copy(local, 30);
        dataBuf.copy(local, 30 + nameBuf.length);
        localParts.push(local);

        const central = Buffer.alloc(46 + nameBuf.length);
        central.writeUInt32LE(0x02014b50, 0);
        central.writeUInt16LE(20, 4);
        central.writeUInt16LE(20, 6);
        central.writeUInt32LE(dataBuf.length, 20);
        central.writeUInt32LE(dataBuf.length, 24);
        central.writeUInt16LE(nameBuf.length, 28);
        central.writeUInt32LE(offset, 42);
        nameBuf.copy(central, 46);
        centralParts.push(central);
        offset += local.length;
      }
      const centralSize = centralParts.reduce((sum, b) => sum + b.length, 0);
      const eocd = Buffer.alloc(22 + comment.length);
      eocd.writeUInt32LE(0x06054b50, 0);
      eocd.writeUInt16LE(entries.length, 8);
      eocd.writeUInt16LE(entries.length, 10);
      eocd.writeUInt32LE(centralSize, 12);
      eocd.writeUInt32LE(offset, 16);
      eocd.writeUInt16LE(comment.length, 20);
      comment.copy(eocd, 22);
      return Buffer.concat([...localParts, ...centralParts, eocd]);
    };
    const defaultFullZip = createMinimalZip(
      nupkgPaths.map(name => ({ name, content: 'zip-entry' }))
    );

    const createWinFixture = (options: {
      fullSha?: string | null;
      fullBytes?: Buffer;
      deltaFileName?: string;
      deltaSha?: string | null;
      includeDelta?: boolean;
      includeAppStage?: boolean;
      missingAppFile?: string;
    }) => {
      const version = '1.2.3';
      const channel = 'win-x64';
      const root = mkdtempSync(path.join(tmpdir(), 'poratake-win-release-'));
      roots.push(root);
      const setupBytes = Buffer.from('setup-bytes');
      const fullBytes = options.fullBytes ?? defaultFullZip;
      const deltaBytes = Buffer.from('delta-bytes');
      const setupName = `Poratake-${version}-${channel}.exe`;
      const fullName = `Poratake-${version}-${channel}-full.nupkg`;
      const deltaName = `Poratake-${version}-${channel}-delta.nupkg`;
      const setupPath = path.join(root, setupName);
      const metadataPath = path.join(root, 'latest.yml');
      const setupHash = createHash('sha512')
        .update(setupBytes)
        .digest('base64');
      const fullSha = createHash('sha256')
        .update(fullBytes)
        .digest('hex')
        .toUpperCase();
      const deltaSha = createHash('sha256')
        .update(deltaBytes)
        .digest('hex')
        .toUpperCase();
      writeFileSync(setupPath, setupBytes);
      writeFileSync(path.join(root, fullName), fullBytes);
      writeFileSync(path.join(root, deltaName), deltaBytes);
      writeFileSync(
        metadataPath,
        [
          `version: ${version}`,
          'files:',
          `  - url: ${setupName}`,
          `    sha512: ${setupHash}`,
          `    size: ${setupBytes.length}`,
          `path: ${setupName}`,
          `sha512: ${setupHash}`,
        ].join('\n')
      );
      const fullEntry: Record<string, unknown> = {
        FileName: fullName,
        Version: version,
        Type: 'Full',
        Size: fullBytes.length,
      };
      if (options.fullSha !== null) {
        fullEntry.SHA256 = options.fullSha ?? fullSha;
      }
      const assets: Array<Record<string, unknown>> = [fullEntry];
      if (
        options.includeDelta ||
        options.deltaFileName !== undefined ||
        options.deltaSha !== undefined
      ) {
        const deltaEntry: Record<string, unknown> = {
          FileName: options.deltaFileName ?? deltaName,
          Version: version,
          Type: 'Delta',
          Size: deltaBytes.length,
        };
        if (options.deltaSha !== null) {
          deltaEntry.SHA256 = options.deltaSha ?? deltaSha;
        }
        assets.push(deltaEntry);
      }
      writeFileSync(
        path.join(root, `releases.${channel}.json`),
        JSON.stringify({ Assets: assets })
      );
      if (options.includeAppStage) {
        const appFiles = [
          'poratake-gpui.exe',
          path.join('binaries', 'whisper', 'whisper.exe'),
          path.join('sounds', 'capture.wav'),
          path.join('licenses', 'Poratake-AGPL-3.0.txt'),
          path.join('licenses', 'THIRD_PARTY_NOTICES.md'),
          path.join('licenses', 'FFmpeg-LGPL-2.1.txt'),
          path.join('licenses', 'HeroGPUI-Apache-2.0.txt'),
          path.join('licenses', 'ZXing-LICENSE.txt'),
          path.join('licenses', 'Geist-OFL-1.1.txt'),
        ];
        for (const relPath of appFiles) {
          if (relPath === options.missingAppFile) continue;
          const filePath = path.join(root, 'app', relPath);
          mkdirSync(path.dirname(filePath), { recursive: true });
          writeFileSync(filePath, 'staged-bytes');
        }
      }
      return { version, setupPath, metadataPath, fullName };
    };

    const run = (fixture: ReturnType<typeof createWinFixture>) =>
      spawnSync(
        process.execPath,
        [
          path.join(
            process.cwd(),
            'scripts',
            'validate-release-assets-win.mjs'
          ),
          fixture.version,
          fixture.setupPath,
          fixture.metadataPath,
        ],
        { encoding: 'utf8' }
      );

    expect(run(createWinFixture({})).status).toBe(0);
    expect(run(createWinFixture({ includeDelta: true })).status).toBe(0);
    expect(run(createWinFixture({ fullSha: null })).status).toBe(1);
    expect(run(createWinFixture({ fullSha: '' })).status).toBe(1);
    expect(run(createWinFixture({ fullSha: 'DEAD' })).status).toBe(1);
    expect(run(createWinFixture({ deltaSha: null })).status).toBe(1);
    expect(run(createWinFixture({ deltaSha: '' })).status).toBe(1);
    expect(run(createWinFixture({ deltaSha: 'DEAD' })).status).toBe(1);
    expect(
      run(createWinFixture({ deltaFileName: '../escape.nupkg' })).status
    ).toBe(1);
    expect(
      run(createWinFixture({ deltaFileName: '..\\escape.nupkg' })).status
    ).toBe(1);
    const fullSpoof = createWinFixture({ includeDelta: true });
    expect(
      run(createWinFixture({ deltaFileName: fullSpoof.fullName })).status
    ).toBe(1);
    expect(run(createWinFixture({ includeAppStage: true })).status).toBe(0);
    const missingLicense = run(
      createWinFixture({
        includeAppStage: true,
        missingAppFile: path.join('licenses', 'Poratake-AGPL-3.0.txt'),
      })
    );
    expect(missingLicense.status).toBe(1);
    expect(missingLicense.stderr).toContain('Poratake-AGPL-3.0.txt');
    const missingWhisper = run(
      createWinFixture({
        includeAppStage: true,
        missingAppFile: path.join('binaries', 'whisper', 'whisper.exe'),
      })
    );
    expect(missingWhisper.status).toBe(1);
    expect(missingWhisper.stderr).toContain('whisper.exe');

    expect(
      run(
        createWinFixture({
          fullBytes: createMinimalZip(
            nupkgPaths.map(name => ({ name, content: 'zip-entry' })),
            Buffer.from([0x50, 0x4b, 0x05, 0x06, 0x00, 0x00])
          ),
        })
      ).status
    ).toBe(0);
    expect(
      run(createWinFixture({ fullBytes: Buffer.from('full-bytes') })).status
    ).toBe(1);
    expect(
      run(createWinFixture({ fullBytes: createMinimalZip([]) })).status
    ).toBe(1);
    const missingFromZip = run(
      createWinFixture({
        fullBytes: createMinimalZip(
          nupkgPaths
            .filter(name => !name.endsWith('Poratake-AGPL-3.0.txt'))
            .map(name => ({ name, content: 'zip-entry' }))
        ),
      })
    );
    expect(missingFromZip.status).toBe(1);
    expect(missingFromZip.stderr).toContain('Poratake-AGPL-3.0.txt');
  });

  it('uses exact license checks and single release lookup in release workflow', () => {
    const workflow = readFileSync(
      path.join(process.cwd(), '.github', 'workflows', 'release.yml'),
      'utf8'
    );
    expect(workflow).toContain('REQUIRED_LICENSES=(');
    expect(workflow).toContain(
      `awk -v target="./opt/Poratake/licenses/\${LICENSE_FILE}"`
    );
    expect(workflow).toContain(`awk -v target="./licenses/\${LICENSE_FILE}"`);
    expect(workflow).not.toContain('${LICENSE_FILE//./\\\\.}');
    expect(workflow).toContain('elif grep -qi "release not found"');
    expect(workflow).toContain(
      `RELEASE_ID=$(gh release view "$DRAFT_TAG" --json databaseId --jq '.databaseId')`
    );
  });
});
