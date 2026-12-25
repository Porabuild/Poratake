import { createHash } from 'node:crypto';
import {
  closeSync,
  createReadStream,
  existsSync,
  fstatSync,
  openSync,
  readFileSync,
  readSync,
  statSync,
} from 'node:fs';
import path from 'node:path';

const [version, nsisPath, metadataPath] = process.argv.slice(2);

function fail(message) {
  process.stderr.write(`${message}\n`);
  process.exit(1);
}

function requireFile(filePath) {
  if (!filePath) fail('Missing release validation argument');

  let stats;
  try {
    stats = statSync(filePath);
  } catch {
    fail(`Missing release asset: ${filePath}`);
  }

  if (!stats.isFile() || stats.size === 0) {
    fail(`Empty release asset: ${filePath}`);
  }
  return stats;
}

function unquote(value) {
  return value.replace(/^(['"])(.*)\1$/, '$2');
}

function hashFile(filePath, algorithm = 'sha512', encoding = 'base64') {
  return new Promise((resolve, reject) => {
    const hash = createHash(algorithm);
    const stream = createReadStream(filePath);
    stream.on('data', chunk => hash.update(chunk));
    stream.on('error', reject);
    stream.on('end', () => resolve(hash.digest(encoding)));
  });
}

const REQUIRED_APP_FILES = [
  'poratake-gpui.exe',
  'binaries/whisper/whisper.exe',
  'sounds/capture.wav',
  'licenses/Poratake-AGPL-3.0.txt',
  'licenses/THIRD_PARTY_NOTICES.md',
  'licenses/FFmpeg-LGPL-2.1.txt',
  'licenses/HeroGPUI-Apache-2.0.txt',
  'licenses/ZXing-LICENSE.txt',
  'licenses/Geist-OFL-1.1.txt',
];

function readSlice(fd, offset, length) {
  const buf = Buffer.allocUnsafe(length);
  let received = 0;
  while (received < length) {
    const bytes = readSync(
      fd,
      buf,
      received,
      length - received,
      offset + received
    );
    if (bytes <= 0) {
      fail('Unexpected EOF while reading ZIP archive');
    }
    received += bytes;
  }
  return buf;
}

function listZipEntries(filePath) {
  const fd = openSync(filePath, 'r');
  try {
    const fileSize = fstatSync(fd).size;
    if (fileSize < 22) {
      fail(`Invalid ZIP archive (too small): ${filePath}`);
    }
    const headerSig = readSlice(fd, 0, 4).readUInt32LE(0);
    if (headerSig !== 0x04034b50 && headerSig !== 0x06054b50) {
      fail(`Invalid ZIP archive (missing ZIP header): ${filePath}`);
    }
    const tailSize = Math.min(fileSize, 65557);
    const tailStart = fileSize - tailSize;
    const tail = readSlice(fd, tailStart, tailSize);
    let eocd = -1;
    for (let pos = tail.length - 22; pos >= 0; pos -= 1) {
      if (
        tail.readUInt32LE(pos) === 0x06054b50 &&
        pos + 22 + tail.readUInt16LE(pos + 20) === tail.length
      ) {
        eocd = pos;
        break;
      }
    }
    if (eocd === -1) {
      fail(`Invalid ZIP archive (missing central directory): ${filePath}`);
    }
    let entryCount = tail.readUInt16LE(eocd + 10);
    let cdSize = tail.readUInt32LE(eocd + 12);
    let cdOffset = tail.readUInt32LE(eocd + 16);
    const eocdFilePos = tailStart + eocd;
    if (
      (entryCount === 0xffff ||
        cdSize === 0xffffffff ||
        cdOffset === 0xffffffff) &&
      eocdFilePos >= 20
    ) {
      const locator = readSlice(fd, eocdFilePos - 20, 20);
      if (locator.readUInt32LE(0) === 0x07064b50) {
        const zip64Offset = Number(locator.readBigUInt64LE(8));
        if (zip64Offset >= 0 && zip64Offset + 56 <= fileSize) {
          const zip64 = readSlice(fd, zip64Offset, 56);
          if (zip64.readUInt32LE(0) === 0x06064b50) {
            entryCount = Number(zip64.readBigUInt64LE(32));
            cdSize = Number(zip64.readBigUInt64LE(40));
            cdOffset = Number(zip64.readBigUInt64LE(48));
          }
        }
      }
    }
    if (cdOffset < 0 || cdSize < 0 || cdOffset + cdSize > fileSize) {
      fail(`Corrupt ZIP central directory in ${filePath}`);
    }
    const cdBuf = readSlice(fd, cdOffset, cdSize);
    const entries = [];
    let offset = 0;
    for (let index = 0; index < entryCount; index += 1) {
      if (
        offset + 46 > cdBuf.length ||
        cdBuf.readUInt32LE(offset) !== 0x02014b50
      ) {
        fail(`Corrupt ZIP central directory in ${filePath}`);
      }
      const size = cdBuf.readUInt32LE(offset + 24);
      const nameLen = cdBuf.readUInt16LE(offset + 28);
      const extraLen = cdBuf.readUInt16LE(offset + 30);
      const commentLen = cdBuf.readUInt16LE(offset + 32);
      const nameEnd = offset + 46 + nameLen;
      const nextOffset = nameEnd + extraLen + commentLen;
      if (nextOffset > cdBuf.length) {
        fail(`Truncated ZIP entry in ${filePath}`);
      }
      const name = cdBuf
        .subarray(offset + 46, nameEnd)
        .toString('utf8')
        .replaceAll('\\', '/');
      entries.push({ name, size });
      offset = nextOffset;
    }
    return entries;
  } finally {
    closeSync(fd);
  }
}

const nsisStats = requireFile(nsisPath);
requireFile(metadataPath);

const metadata = readFileSync(metadataPath, 'utf8');
const lines = metadata.split(/\r?\n/);
const topLevel = new Map();
for (const line of lines) {
  const match = line.match(/^([A-Za-z0-9_-]+):\s*(.+)$/);
  if (match) topLevel.set(match[1], unquote(match[2].trim()));
}

const nsisName = path.basename(nsisPath);
const nsisHash = await hashFile(nsisPath);

if (topLevel.get('version') !== version) {
  fail('Update metadata version does not match the release version');
}
if (topLevel.get('path') !== nsisName) {
  fail('Update metadata path does not match the release installer');
}
if (topLevel.get('sha512') !== nsisHash) {
  fail('Update metadata SHA-512 does not match the release installer');
}

const fileIndex = lines.findIndex(
  line => unquote(line.replace(/^\s*-\s*url:\s*/, '').trim()) === nsisName
);
if (fileIndex === -1)
  fail('Update metadata files do not include the release installer');

const fileValues = new Map();
for (let index = fileIndex + 1; index < lines.length; index += 1) {
  const line = lines[index];
  if (/^\s*-\s*url:/.test(line) || /^\S/.test(line)) break;
  const match = line.match(/^\s+([A-Za-z0-9_-]+):\s*(.+)$/);
  if (match) fileValues.set(match[1], unquote(match[2].trim()));
}

if (fileValues.get('sha512') !== nsisHash) {
  fail('Update metadata file SHA-512 does not match the release installer');
}
if (Number(fileValues.get('size')) !== nsisStats.size) {
  fail('Update metadata file size does not match the release installer');
}

const archMatch = nsisName.match(/-win-(x64|arm64)\.exe$/);
if (archMatch) {
  const channel = `win-${archMatch[1]}`;
  const stageDir = path.dirname(nsisPath);
  const feedPath = path.join(stageDir, `releases.${channel}.json`);
  const fullNupkgName = `Poratake-${version}-${channel}-full.nupkg`;
  const fullNupkgPath = path.join(stageDir, fullNupkgName);
  requireFile(feedPath);
  const feed = JSON.parse(readFileSync(feedPath, 'utf8'));
  const assets = Array.isArray(feed.Assets) ? feed.Assets : [];
  const fullEntry = assets.find(
    entry =>
      entry.FileName === fullNupkgName &&
      entry.Version === version &&
      entry.Type === 'Full'
  );
  if (!fullEntry) {
    fail(
      `Velopack feed ${path.basename(feedPath)} is missing full package ${fullNupkgName}`
    );
  }

  async function verifyFeedAsset(entry, filePath, expectedName) {
    const fileStats = requireFile(filePath);
    if (Number(entry.Size) !== fileStats.size) {
      fail(`Velopack feed size mismatch for ${expectedName}`);
    }
    const actualSha256 = (
      await hashFile(filePath, 'sha256', 'hex')
    ).toUpperCase();
    if (
      typeof entry.SHA256 !== 'string' ||
      entry.SHA256.toUpperCase() !== actualSha256
    ) {
      fail(`Velopack feed SHA-256 mismatch for ${expectedName}`);
    }
  }

  requireFile(fullNupkgPath);
  await verifyFeedAsset(fullEntry, fullNupkgPath, fullNupkgName);
  const zipEntries = listZipEntries(fullNupkgPath);
  for (const relPath of REQUIRED_APP_FILES) {
    const match = zipEntries.find(
      entry =>
        (entry.name === relPath || entry.name.endsWith(`/${relPath}`)) &&
        entry.size > 0
    );
    if (!match) {
      fail(`Missing or empty file in ${fullNupkgName}: ${relPath}`);
    }
  }
  const deltaEntry = assets.find(
    entry => entry.Version === version && entry.Type === 'Delta'
  );
  if (deltaEntry) {
    const expectedDeltaName = `Poratake-${version}-${channel}-delta.nupkg`;
    if (deltaEntry.FileName !== expectedDeltaName) {
      fail(`Velopack feed has invalid delta file name: ${deltaEntry.FileName}`);
    }
    const deltaPath = path.join(stageDir, expectedDeltaName);
    await verifyFeedAsset(deltaEntry, deltaPath, expectedDeltaName);
  }
  const appStageDir = path.join(stageDir, 'app');
  if (existsSync(appStageDir)) {
    for (const relPath of REQUIRED_APP_FILES) {
      requireFile(path.join(appStageDir, ...relPath.split('/')));
    }
  }
}

console.log('Windows release assets validated successfully');
