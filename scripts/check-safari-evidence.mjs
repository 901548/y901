#!/usr/bin/env node
// Release contract for the artifacts produced by scripts/web-safari-smoke.mjs.
//
// Usage:
//   node scripts/check-safari-evidence.mjs --dir target/web-safari
//   node scripts/check-safari-evidence.mjs --require-release \
//     --expected-head <40-hex-commit> --dir target/web-safari
//   # In --require-release mode --expected-run-id and --expected-run-attempt
//   # are mandatory too. Pass them explicitly, or let the checker read
//   # GITHUB_RUN_ID / GITHUB_RUN_ATTEMPT from the workflow environment.
//   # Release mode also re-hashes examples/workbench/web from disk and
//   # requires result.git.worktreeDirty=0 plus a real git HEAD.
//   node scripts/check-safari-evidence.mjs --self-test
//
// Exit codes: 0 = contract satisfied; 1 = missing, malformed, stale or
// non-Safari evidence. There is no SKIP mode: absent evidence is a failure.

import { spawnSync } from 'node:child_process';
import { deflateSync, inflateSync } from 'node:zlib';
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { computeBundleHash, hashFile } from './bundle-hash.mjs';
import { encodePng, inspectPng } from './png-evidence.mjs';

const SCRIPT = fileURLToPath(import.meta.url);
const RESULT_NAME = 'safari-workbench-result.json';
const FAILURE_NAME = 'safari-workbench-failure.json';
const INITIAL_NAME = 'safari-workbench-initial.png';
const FINAL_NAME = 'safari-workbench-final.png';
const MIN_SCREENSHOT_BYTES = 1024;
const MIN_SCREENSHOT_WIDTH = 320;
const MIN_SCREENSHOT_HEIGHT = 200;
const MIN_SCREENSHOT_COLORS = 4;
const MAX_SCREENSHOT_PIXELS = 50_000_000;
const DEFAULT_MAX_AGE_HOURS = 24;
const MAX_FUTURE_SKEW_MS = 5 * 60 * 1000;
const EXPECTED_IDS = [
  'workbench.root',
  'workbench.table',
  'workbench.palette',
  'workbench.toasts',
  'workbench.dialog',
];
const EXPECTED_ROLES = {
  'workbench.root': 'application',
  'workbench.table': 'table',
  'workbench.palette': 'dialog',
  'workbench.toasts': 'group',
  'workbench.dialog': 'dialog',
};

const ARG = new Map();
const rawArgs = process.argv.slice(2);
for (let index = 0; index < rawArgs.length; index++) {
  const match = /^--([^=]+)(?:=(.*))?$/.exec(rawArgs[index]);
  if (!match) continue;
  if (match[2] !== undefined) {
    ARG.set(match[1], match[2]);
  } else if (
    index + 1 < rawArgs.length &&
    !rawArgs[index + 1].startsWith('--')
  ) {
    ARG.set(match[1], rawArgs[++index]);
  } else {
    ARG.set(match[1], '1');
  }
}
const expectedHead = String(
  ARG.get('expected-head') ?? process.env.GITHUB_SHA ?? ''
).trim();
const expectedRunId = String(
  ARG.get('expected-run-id') ?? process.env.GITHUB_RUN_ID ?? ''
).trim();
const expectedRunAttempt = String(
  ARG.get('expected-run-attempt') ?? process.env.GITHUB_RUN_ATTEMPT ?? ''
).trim();
const requireRelease = ARG.get('require-release') === '1';
const maxAgeHours = Number(
  ARG.get('max-age-hours') ?? String(DEFAULT_MAX_AGE_HOURS)
);
const repoRoot = resolve(
  ARG.get('repo-root') ?? resolve(dirname(SCRIPT), '..')
);
const bundleRootArg = ARG.get('bundle-root')
  ? resolve(ARG.get('bundle-root'))
  : '';
// The macOS runner can rebuild the exact bundle it tested and ship it inside
// the evidence artifact. That artifact bundle is the authoritative bytes to
// hash; a local rebuild on another host is not guaranteed to be byte-identical
// (Rust wasm codegen and path metadata can differ across hosts).
const artifactBundleRootArg = ARG.get('artifact-bundle-root')
  ? resolve(ARG.get('artifact-bundle-root'))
  : '';

const PNG_SIGNATURE = Buffer.from([
  0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a,
]);
const PNG_CRC_TABLE = Uint32Array.from({ length: 256 }, (_, value) => {
  let crc = value;
  for (let bit = 0; bit < 8; bit++) {
    crc = crc & 1 ? 0xedb88320 ^ (crc >>> 1) : crc >>> 1;
  }
  return crc >>> 0;
});

function pngCrc32(bytes) {
  let crc = 0xffffffff;
  for (const byte of bytes) {
    crc = PNG_CRC_TABLE[(crc ^ byte) & 0xff] ^ (crc >>> 8);
  }
  return (crc ^ 0xffffffff) >>> 0;
}

function pngChunk(type, data) {
  const typeBytes = Buffer.from(type, 'ascii');
  const chunk = Buffer.alloc(12 + data.length);
  chunk.writeUInt32BE(data.length, 0);
  typeBytes.copy(chunk, 4);
  data.copy(chunk, 8);
  chunk.writeUInt32BE(
    pngCrc32(Buffer.concat([typeBytes, data])),
    8 + data.length
  );
  return chunk;
}

function toPosix(value) {
  return String(value).split(sep).join('/');
}

function currentGitHead(repo) {
  const result = spawnSync('git', ['-C', repo, 'rev-parse', 'HEAD'], {
    encoding: 'utf8',
    windowsHide: true,
  });
  const head = result.status === 0 ? String(result.stdout ?? '').trim() : '';
  return {
    ok: result.status === 0 && /^[0-9a-f]{40}$/i.test(head),
    head,
    error: String(result.stderr ?? result.error ?? '').trim(),
  };
}

function encodeSolidRgbPng(width, height, rgb) {
  const stride = width * 3 + 1;
  const raw = Buffer.alloc(stride * height);
  for (let y = 0; y < height; y++) {
    const row = y * stride;
    for (let x = 0; x < width; x++) {
      const offset = row + 1 + x * 3;
      raw[offset] = rgb[0];
      raw[offset + 1] = rgb[1];
      raw[offset + 2] = rgb[2];
    }
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8;
  ihdr[9] = 2;
  return Buffer.concat([
    PNG_SIGNATURE,
    pngChunk('IHDR', ihdr),
    pngChunk('IDAT', deflateSync(raw)),
    pngChunk('IEND', Buffer.alloc(0)),
  ]);
}

function paethPredictor(left, up, upperLeft) {
  const estimate = left + up - upperLeft;
  const leftDistance = Math.abs(estimate - left);
  const upDistance = Math.abs(estimate - up);
  const upperLeftDistance = Math.abs(estimate - upperLeft);
  if (leftDistance <= upDistance && leftDistance <= upperLeftDistance) {
    return left;
  }
  return upDistance <= upperLeftDistance ? up : upperLeft;
}

function decodePngPixels(bytes, meta) {
  if (meta.bitDepth !== 8) {
    throw new Error(`unsupported bit depth ${meta.bitDepth}; need 8-bit PNG`);
  }
  if (meta.colorType !== 2 && meta.colorType !== 6) {
    throw new Error(
      `unsupported PNG color type ${meta.colorType}; need RGB or RGBA`
    );
  }
  if (meta.interlace !== 0) {
    throw new Error('interlaced PNG screenshots are not supported');
  }
  const pixelCount = meta.width * meta.height;
  if (pixelCount > MAX_SCREENSHOT_PIXELS) {
    throw new Error(
      `PNG has ${pixelCount} pixels, maximum is ${MAX_SCREENSHOT_PIXELS}`
    );
  }

  const channels = meta.colorType === 6 ? 4 : 3;
  const idat = [];
  let offset = PNG_SIGNATURE.length;
  while (offset < bytes.length) {
    if (bytes.length - offset < 12) {
      throw new Error(`truncated PNG chunk at byte ${offset}`);
    }
    const length = bytes.readUInt32BE(offset);
    const typeStart = offset + 4;
    const dataStart = offset + 8;
    const dataEnd = dataStart + length;
    const chunkEnd = dataEnd + 4;
    if (chunkEnd > bytes.length) {
      throw new Error(`truncated PNG chunk data at byte ${offset}`);
    }
    const type = bytes.toString('ascii', typeStart, dataStart);
    if (type === 'IDAT') {
      idat.push(bytes.subarray(dataStart, dataEnd));
    }
    offset = chunkEnd;
    if (type === 'IEND') break;
  }
  if (idat.length === 0) throw new Error('PNG has no IDAT image data');

  const stride = meta.width * channels;
  const expectedBytes = (stride + 1) * meta.height;
  let raw;
  try {
    raw = inflateSync(Buffer.concat(idat), {
      maxOutputLength: expectedBytes,
    });
  } catch (error) {
    throw new Error(`IDAT zlib inflate failed: ${error.message}`);
  }
  if (raw.length !== expectedBytes) {
    throw new Error(
      `decompressed image is ${raw.length} bytes, expected ${expectedBytes}`
    );
  }

  const colors = new Set();
  let previous = Buffer.alloc(stride);
  let current = Buffer.alloc(stride);
  for (let y = 0; y < meta.height; y++) {
    const rowOffset = y * (stride + 1);
    const filter = raw[rowOffset];
    if (filter < 0 || filter > 4) {
      throw new Error(`unsupported PNG row filter ${filter} on row ${y}`);
    }
    for (let index = 0; index < stride; index++) {
      const value = raw[rowOffset + 1 + index];
      const left = index >= channels ? current[index - channels] : 0;
      const up = previous[index];
      const upperLeft =
        index >= channels ? previous[index - channels] : 0;
      let reconstructed = value;
      if (filter === 1) reconstructed += left;
      else if (filter === 2) reconstructed += up;
      else if (filter === 3) reconstructed += Math.floor((left + up) / 2);
      else if (filter === 4) {
        reconstructed += paethPredictor(left, up, upperLeft);
      }
      current[index] = reconstructed & 0xff;
    }
    if (colors.size < MIN_SCREENSHOT_COLORS) {
      for (let index = 0; index < stride; index += channels) {
        const key =
          (current[index] << 16) |
          (current[index + 1] << 8) |
          current[index + 2];
        colors.add(key);
        if (colors.size >= MIN_SCREENSHOT_COLORS) break;
      }
    }
    [previous, current] = [current, previous];
  }
  return { colors: colors.size };
}

function readEvidence(path, label, errors) {
  if (!existsSync(path)) {
    errors.push(`${label} is missing: ${path}`);
    return null;
  }
  let stat;
  try {
    stat = statSync(path);
  } catch (error) {
    errors.push(`${label} is unreadable: ${error.message}`);
    return null;
  }
  if (!stat.isFile()) {
    errors.push(`${label} is not a file: ${path}`);
    return null;
  }
  if (stat.size === 0) {
    errors.push(`${label} is empty: ${path}`);
    return null;
  }
  try {
    return readFileSync(path);
  } catch (error) {
    errors.push(`${label} could not be read: ${error.message}`);
    return null;
  }
}

function validatePng(path, label, errors) {
  const bytes = readEvidence(path, label, errors);
  if (!bytes) return null;
  if (bytes.length <= MIN_SCREENSHOT_BYTES) {
    errors.push(
      `${label} is too small: ${bytes.length} bytes, need > ${MIN_SCREENSHOT_BYTES}`
    );
  }
  let meta = null;
  let pixels = null;
  try {
    meta = inspectPng(bytes);
  } catch (error) {
    errors.push(`${label} is not a valid PNG: ${error.message}`);
  }
  if (
    meta &&
    (meta.width < MIN_SCREENSHOT_WIDTH || meta.height < MIN_SCREENSHOT_HEIGHT)
  ) {
    errors.push(
      `${label} is too small: ${meta.width}x${meta.height}, ` +
        `need at least ${MIN_SCREENSHOT_WIDTH}x${MIN_SCREENSHOT_HEIGHT}`
    );
  }
  if (meta) {
    try {
      pixels = decodePngPixels(bytes, meta);
      if (pixels.colors < MIN_SCREENSHOT_COLORS) {
        errors.push(
          `${label} is blank or visually flat: ${pixels.colors} color(s), ` +
            `need at least ${MIN_SCREENSHOT_COLORS}`
        );
      }
    } catch (error) {
      errors.push(`${label} pixel data is invalid or unsupported: ${error.message}`);
    }
  }
  return { bytes, meta, pixels };
}

function paletteAriaOk(state) {
  return Boolean(
    state &&
      state.dialogRole === 'dialog' &&
      state.searchRole === 'textbox' &&
      state.listboxRole === 'listbox' &&
      state.listboxParent === 'workbench.palette' &&
      state.dialogActive === '' &&
      state.listboxActive !== '' &&
      state.directOptions === 0 &&
      state.listboxOptions > 0
  );
}

function releaseSurfaceOk(state) {
  return Boolean(
    state &&
      state.modulePresent === true &&
      Array.isArray(state.leakedExports) &&
      state.leakedExports.length === 0 &&
      Array.isArray(state.debugNamespaceExports) &&
      state.debugNamespaceExports.length === 0 &&
      Array.isArray(state.leakedBridges) &&
      state.leakedBridges.length === 0
  );
}

function validateScreenshotMetadata(label, actual, declared, errors) {
  if (!declared || typeof declared !== 'object' || Array.isArray(declared)) {
    errors.push(`screenshots.${label} metadata is missing`);
    return;
  }
  if (!actual) return;
  if (declared.bytes !== actual.bytes.length) {
    errors.push(
      `screenshots.${label}.bytes ${declared.bytes} does not match ${actual.bytes.length}`
    );
  }
  if (!actual.meta) return;
  if (declared.sha256 !== actual.meta.sha256) {
    errors.push(
      `screenshots.${label}.sha256 ${declared.sha256} does not match ${actual.meta.sha256}`
    );
  }
  if (declared.width !== actual.meta.width) {
    errors.push(
      `screenshots.${label}.width ${declared.width} does not match ${actual.meta.width}`
    );
  }
  if (declared.height !== actual.meta.height) {
    errors.push(
      `screenshots.${label}.height ${declared.height} does not match ${actual.meta.height}`
    );
  }
}

function validateEvidence({ resultPath, initialPath, finalPath, failurePath }) {
  const errors = [];
  if (requireRelease && !/^[0-9a-f]{40}$/i.test(expectedHead)) {
    errors.push('--expected-head is required in --require-release mode');
  }
  if (requireRelease && !/^[1-9]\d*$/.test(expectedRunId)) {
    errors.push('--expected-run-id is required in --require-release mode');
  }
  if (requireRelease && !/^[1-9]\d*$/.test(expectedRunAttempt)) {
    errors.push('--expected-run-attempt is required in --require-release mode');
  }
  if (!Number.isFinite(maxAgeHours) || maxAgeHours <= 0) {
    errors.push(`max-age-hours must be positive: ${maxAgeHours}`);
  }
  if (failurePath && existsSync(failurePath)) {
    errors.push(`failure marker exists: ${failurePath}`);
  }

  const raw = readEvidence(resultPath, 'result JSON', errors);
  let result = null;
  if (raw) {
    try {
      result = JSON.parse(raw.toString('utf8'));
    } catch (error) {
      errors.push(`result JSON is not valid JSON: ${error.message}`);
    }
  }
  if (result !== null && (typeof result !== 'object' || Array.isArray(result))) {
    errors.push('result JSON is not an object');
    result = null;
  }

  const initial = validatePng(initialPath, 'initial screenshot', errors);
  const final = validatePng(finalPath, 'final screenshot', errors);

  if (result) {
    if (result.mode !== 'safari-workbench-release') {
      errors.push(`result mode is not safari-workbench-release: ${result.mode}`);
    }
    if (result.profile !== 'release') {
      errors.push(`result profile is not release: ${result.profile}`);
    }
    if (typeof result.commit !== 'string' || !/^[0-9a-f]{40}$/i.test(result.commit)) {
      errors.push(`commit is missing or invalid: ${result.commit}`);
    } else if (
      expectedHead !== '' &&
      result.commit.toLowerCase() !== expectedHead.toLowerCase()
    ) {
      errors.push(
        `commit ${result.commit} does not match expected HEAD ${expectedHead}`
      );
    }
    if (typeof result.runId !== 'string' || result.runId === '') {
      errors.push('runId is missing');
    } else if (requireRelease && !/^[1-9]\d*$/.test(result.runId)) {
      errors.push(`runId is not a numeric GitHub run id: ${result.runId}`);
    } else if (expectedRunId !== '' && result.runId !== expectedRunId) {
      errors.push(
        `runId ${result.runId} does not match GITHUB_RUN_ID ${expectedRunId}`
      );
    }
    if (typeof result.runAttempt !== 'string' || result.runAttempt === '') {
      errors.push('runAttempt is missing');
    } else if (requireRelease && !/^[1-9]\d*$/.test(result.runAttempt)) {
      errors.push(
        `runAttempt is not a numeric GitHub run attempt: ${result.runAttempt}`
      );
    } else if (
      expectedRunAttempt !== '' &&
      result.runAttempt !== expectedRunAttempt
    ) {
      errors.push(
        `runAttempt ${result.runAttempt} does not match ` +
          `GITHUB_RUN_ATTEMPT ${expectedRunAttempt}`
      );
    }
    if (
      result.executionSource !== 'github-actions' &&
      result.executionSource !== 'local'
    ) {
      errors.push(`executionSource is invalid: ${result.executionSource}`);
    } else if (requireRelease && result.executionSource === 'local') {
      errors.push(
        'executionSource=local is not accepted in --require-release mode'
      );
    }
    let generatedAtMs = null;
    if (
      typeof result.generatedAt !== 'string' ||
      !Number.isFinite(Date.parse(result.generatedAt))
    ) {
      errors.push(`generatedAt is missing or invalid: ${result.generatedAt}`);
    } else {
      generatedAtMs = Date.parse(result.generatedAt);
    }
    if (
      requireRelease &&
      generatedAtMs !== null &&
      Number.isFinite(maxAgeHours) &&
      maxAgeHours > 0
    ) {
      const now = Date.now();
      if (generatedAtMs > now + MAX_FUTURE_SKEW_MS) {
        errors.push(
          `generatedAt is unreasonably in the future: ${result.generatedAt}`
        );
      }
      const maxAgeMs = maxAgeHours * 60 * 60 * 1000;
      if (now - generatedAtMs > maxAgeMs) {
        errors.push(
          `generatedAt is older than ${maxAgeHours} hours: ` +
            result.generatedAt
        );
      }
    }
    if (String(result.browserName).toLowerCase() !== 'safari') {
      errors.push(`browserName is not safari: ${result.browserName}`);
    }
    if (typeof result.browserVersion !== 'string' || result.browserVersion === '') {
      errors.push('browserVersion is missing');
    } else if (/^mock/i.test(result.browserVersion)) {
      errors.push(`browserVersion is a mock: ${result.browserVersion}`);
    } else if (!/^\d+(?:\.\d+)+/.test(result.browserVersion)) {
      errors.push(`browserVersion is not numeric: ${result.browserVersion}`);
    }
    if (typeof result.platformName !== 'string' || !/mac/i.test(result.platformName)) {
      errors.push(`platformName is not macOS: ${result.platformName}`);
    }
    if (result.windowToolbarPresent !== false) {
      errors.push('windowToolbarPresent must be false');
    }
    if (result.debugSurfaceAbsent !== true) {
      errors.push('debugSurfaceAbsent must be true');
    }
    if (result.paletteOpenedByCtrlK !== true) {
      errors.push('paletteOpenedByCtrlK must be true');
    }
    if (result.paletteClosedByCtrlK !== true) {
      errors.push('paletteClosedByCtrlK must be true');
    }
    if (result.focusReturned !== true) {
      errors.push('focusReturned must be true');
    }
    if (result.paletteOpenFocused !== true) {
      errors.push('paletteOpenFocused must be true');
    }
    if (result.runtimeFocusAfterPalette !== true) {
      errors.push('runtimeFocusAfterPalette must be true');
    }

    if (requireRelease) {
      const git = result.git;
      if (!git || typeof git !== 'object' || Array.isArray(git)) {
        errors.push('git provenance is missing');
      } else {
        if (git.available !== true) {
          errors.push('git.available must be true');
        }
        if (
          typeof git.head !== 'string' ||
          !/^[0-9a-f]{40}$/i.test(git.head)
        ) {
          errors.push(`git.head is missing or invalid: ${git.head}`);
        } else if (
          typeof result.commit === 'string' &&
          git.head.toLowerCase() !== result.commit.toLowerCase()
        ) {
          errors.push(
            `git.head ${git.head} does not match result commit ${result.commit}`
          );
        }
        if (!Number.isInteger(git.worktreeDirty) || git.worktreeDirty !== 0) {
          errors.push(
            `git.worktreeDirty must be 0, got ${JSON.stringify(
              git.worktreeDirty
            )}`
          );
        }
      }
      const current = currentGitHead(repoRoot);
      if (!current.ok) {
        errors.push(
          `cannot read git HEAD from ${repoRoot}: ${current.error || 'git rev-parse failed'}`
        );
      } else if (
        expectedHead !== '' &&
        current.head.toLowerCase() !== expectedHead.toLowerCase()
      ) {
        errors.push(
          `repository HEAD ${current.head} does not match expected HEAD ${expectedHead}`
        );
      }

      const bundle = result.bundle;
      if (!bundle || typeof bundle !== 'object' || Array.isArray(bundle)) {
        errors.push('bundle provenance is missing');
      } else {
        if (
          typeof bundle.hash !== 'string' ||
          !/^[0-9a-f]{64}$/i.test(bundle.hash)
        ) {
          errors.push(`bundle.hash is missing or invalid: ${bundle.hash}`);
        }
        if (!Number.isInteger(bundle.files) || bundle.files <= 0) {
          errors.push(`bundle.files is missing or invalid: ${bundle.files}`);
        }
        const canonicalRelative = 'examples/workbench/web';
        const canonicalRoot = resolve(repoRoot, canonicalRelative);
        const actualRoot = bundleRootArg || canonicalRoot;
        const actualRelative = toPosix(relative(repoRoot, actualRoot));
        if (actualRelative !== canonicalRelative) {
          errors.push(
            `bundle root ${actualRelative} is not ${canonicalRelative}`
          );
        }
        if (toPosix(String(bundle.root ?? '')) !== canonicalRelative) {
          errors.push(
            `bundle.root ${JSON.stringify(bundle.root)} is not ${canonicalRelative}`
          );
        }
        try {
          // Prefer the bundle shipped by the macOS runner. It is the exact
          // directory the real Safari smoke loaded, and CI already verified
          // its hash before uploading. The local checkout is still used to
          // prove the entry HTML (a tracked source file) is unchanged.
          const verificationRoot = artifactBundleRootArg || actualRoot;
          const actualBundle = computeBundleHash(verificationRoot);
          if (
            typeof bundle.hash === 'string' &&
            actualBundle.hash !== bundle.hash.toLowerCase()
          ) {
            errors.push(
              `bundle.hash ${bundle.hash} does not match ${artifactBundleRootArg ? 'artifact bundle' : 'source tree'} ${actualBundle.hash}`
            );
          }
          if (
            Number.isInteger(bundle.files) &&
            actualBundle.files !== bundle.files
          ) {
            errors.push(
              `bundle.files ${bundle.files} does not match ${artifactBundleRootArg ? 'artifact bundle' : 'source tree'} ${actualBundle.files}`
            );
          }
          if (artifactBundleRootArg) {
            const sourceIndex = resolve(canonicalRoot, 'index.html');
            const artifactIndex = resolve(artifactBundleRootArg, 'index.html');
            if (!existsSync(artifactIndex)) {
              errors.push('artifact bundle is missing index.html');
            } else if (
              existsSync(sourceIndex) &&
              hashFile(artifactIndex) !== hashFile(sourceIndex)
            ) {
              errors.push(
                'artifact bundle index.html does not match the tracked source entry page'
              );
            }
          }
        } catch (error) {
          errors.push(`cannot hash bundle: ${error.message}`);
        }
      }
    }

    if (
      !Array.isArray(result.requiredIds) ||
      EXPECTED_IDS.some((id) => !result.requiredIds.includes(id))
    ) {
      errors.push('requiredIds does not contain all required Workbench ARIA ids');
    }
    if (!Array.isArray(result.missingAriaIds) || result.missingAriaIds.length !== 0) {
      errors.push('missingAriaIds must be an empty array');
    }
    if (
      !result.requiredNodes ||
      typeof result.requiredNodes !== 'object' ||
      Array.isArray(result.requiredNodes)
    ) {
      errors.push('requiredNodes metadata is missing');
    } else {
      for (const id of EXPECTED_IDS) {
        const node = result.requiredNodes[id];
        if (!node || node.found !== true) {
          errors.push(`requiredNodes.${id} is not present`);
        } else if (node.role !== EXPECTED_ROLES[id]) {
          errors.push(
            `requiredNodes.${id}.role is ${JSON.stringify(node.role)}, ` +
              `expected ${EXPECTED_ROLES[id]}`
          );
        } else if (String(node.ariaHidden).toLowerCase() === 'true') {
          errors.push(`requiredNodes.${id} must not be aria-hidden`);
        }
      }
    }

    if (!releaseSurfaceOk(result.releaseSurface)) {
      errors.push('releaseSurface is invalid or leaks debug exports');
    }
    if (!paletteAriaOk(result.paletteAria)) {
      errors.push('paletteAria does not satisfy the dialog/listbox contract');
    }

    if (!Array.isArray(result.focusBeforePalette)) {
      errors.push('focusBeforePalette must be an array');
    } else if (!Array.isArray(result.focusAfterPalette)) {
      errors.push('focusAfterPalette must be an array');
    } else if (
      !result.focusBeforePalette.every((id) => result.focusAfterPalette.includes(id))
    ) {
      errors.push('focusAfterPalette does not retain focusBeforePalette');
    }

    const canvas =
      result.canvas &&
      typeof result.canvas === 'object' &&
      !Array.isArray(result.canvas)
        ? result.canvas
        : null;
    if (
      !canvas ||
      !(canvas.width > 0) ||
      !(canvas.height > 0) ||
      !(canvas.sampled > 0) ||
      !(canvas.colors >= 4) ||
      !(canvas.nonBackground >= 50)
    ) {
      errors.push('canvas evidence is missing or blank');
    }

    const screenshots =
      result.screenshots &&
      typeof result.screenshots === 'object' &&
      !Array.isArray(result.screenshots)
        ? result.screenshots
        : null;
    if (!screenshots) {
      errors.push('screenshots metadata is missing');
    } else {
      validateScreenshotMetadata('initial', initial, screenshots.initial, errors);
      validateScreenshotMetadata('final', final, screenshots.final, errors);
      if (
        initial?.meta &&
        final?.meta &&
        (initial.meta.width !== final.meta.width ||
          initial.meta.height !== final.meta.height)
      ) {
        errors.push('initial and final screenshot dimensions differ');
      }
    }
  }

  return { errors, result };
}

function checkDirectory(dir) {
  return validateEvidence({
    resultPath: resolve(dir, RESULT_NAME),
    initialPath: resolve(dir, INITIAL_NAME),
    finalPath: resolve(dir, FINAL_NAME),
    failurePath: resolve(dir, FAILURE_NAME),
  });
}

function fail(errors) {
  console.error(`[safari-evidence] FAIL: ${errors.length} problem(s)`);
  for (const error of errors) console.error(`[safari-evidence] - ${error}`);
  process.exitCode = 1;
}

function screenshotMetadata(bytes) {
  const meta = inspectPng(bytes);
  return {
    bytes: bytes.length,
    sha256: meta.sha256,
    width: meta.width,
    height: meta.height,
  };
}

let fixtureHead = '0123456789abcdef0123456789abcdef01234567';
let fixtureBundle = null;

function validFixture() {
  const initial = encodePng({ width: 1200, height: 800, seed: 1 });
  const final = encodePng({ width: 1200, height: 800, seed: 2 });
  const requiredNodes = Object.fromEntries(
    EXPECTED_IDS.map((id) => [
      id,
      {
        found: true,
        role: EXPECTED_ROLES[id],
        focused: false,
        ariaHidden: '',
      },
    ])
  );
  return {
    initial,
    final,
    result: {
      mode: 'safari-workbench-release',
      profile: 'release',
      commit: fixtureHead,
      runId: '424242',
      runAttempt: '1',
      executionSource: 'local',
      git: {
        available: true,
        head: fixtureHead,
        worktreeDirty: 0,
      },
      bundle: fixtureBundle
        ? {
            schema: fixtureBundle.schema,
            root: 'examples/workbench/web',
            hash: fixtureBundle.hash,
            files: fixtureBundle.files,
          }
        : undefined,
      generatedAt: new Date().toISOString(),
      browserName: 'Safari',
      browserVersion: '27.2',
      platformName: 'macOS',
      windowToolbarPresent: false,
      debugSurfaceAbsent: true,
      releaseSurface: {
        modulePresent: true,
        leakedExports: [],
        debugNamespaceExports: [],
        leakedBridges: [],
      },
      requiredIds: EXPECTED_IDS,
      requiredNodes,
      missingAriaIds: [],
      canvas: {
        width: 1200,
        height: 800,
        sampled: 5000,
        colors: 16,
        nonBackground: 500,
      },
      paletteOpenedByCtrlK: true,
      paletteClosedByCtrlK: true,
      paletteOpenFocused: true,
      paletteAria: {
        dialogRole: 'dialog',
        searchRole: 'textbox',
        listboxRole: 'listbox',
        listboxParent: 'workbench.palette',
        dialogActive: '',
        listboxActive: 'workbench.palette#option0',
        directOptions: 0,
        listboxOptions: 4,
      },
      focusReturned: true,
      focusBeforePalette: ['workbench.table'],
      focusAfterPalette: ['workbench.table'],
      runtimeFocusAfterPalette: true,
      screenshots: {
        initial: screenshotMetadata(initial),
        final: screenshotMetadata(final),
      },
    },
  };
}

function writeFixture({ initial, final, result, failure }) {
  const dir = mkdtempSync(join(tmpdir(), 'y901-safari-evidence-'));
  mkdirSync(dir, { recursive: true });
  if (initial) writeFileSync(join(dir, INITIAL_NAME), initial);
  if (final) writeFileSync(join(dir, FINAL_NAME), final);
  if (result !== undefined) {
    writeFileSync(
      join(dir, RESULT_NAME),
      typeof result === 'string' ? result : `${JSON.stringify(result, null, 2)}\n`
    );
  }
  if (failure !== undefined) {
    writeFileSync(join(dir, FAILURE_NAME), `${JSON.stringify(failure)}\n`);
  }
  return dir;
}

function runCli(dir, extraArgs = [], envOverrides = {}) {
  const env = { ...process.env };
  for (const [name, value] of Object.entries(envOverrides)) {
    if (value === null || value === undefined) {
      delete env[name];
    } else {
      env[name] = String(value);
    }
  }
  const child = spawnSync(process.execPath, [SCRIPT, '--dir', dir, ...extraArgs], {
    encoding: 'utf8',
    env,
  });
  return {
    status: child.status,
    output: `${child.stdout ?? ''}${child.stderr ?? ''}`,
  };
}

function runSelfTest() {
  const failures = [];
  const fixtureRepo = mkdtempSync(join(tmpdir(), 'y901-safari-repo-'));
  const fixtureBundleRoot = join(
    fixtureRepo,
    'examples',
    'workbench',
    'web'
  );
  const fixtureBundleFile = join(fixtureBundleRoot, 'index.html');
  mkdirSync(join(fixtureBundleRoot, 'pkg-release'), { recursive: true });
  writeFileSync(
    fixtureBundleFile,
    '<!doctype html><title>fixture</title>\n'
  );
  writeFileSync(
    join(fixtureBundleRoot, 'pkg-release', 'y901_workbench.js'),
    'export function fixture() {}\n'
  );
  writeFileSync(
    join(fixtureBundleRoot, 'pkg-release', 'y901_workbench_bg.wasm'),
    Buffer.from([0x00, 0x61, 0x73, 0x6d])
  );
  for (const args of [
    ['init', '-q'],
    ['config', 'user.email', 'fixture@example.invalid'],
    ['config', 'user.name', 'fixture'],
    ['add', '-A'],
    ['commit', '-q', '-m', 'fixture'],
  ]) {
    const step = spawnSync('git', ['-C', fixtureRepo, ...args], {
      encoding: 'utf8',
      windowsHide: true,
    });
    if (step.status !== 0) {
      console.error(
        `[safari-evidence] self-test setup failed: git ${args.join(' ')}: ${step.stderr || step.error}`
      );
      process.exitCode = 1;
      rmSync(fixtureRepo, { recursive: true, force: true });
      return;
    }
  }
  const headResult = spawnSync(
    'git',
    ['-C', fixtureRepo, 'rev-parse', 'HEAD'],
    { encoding: 'utf8', windowsHide: true }
  );
  fixtureHead = String(headResult.stdout ?? '').trim();
  fixtureBundle = computeBundleHash(fixtureBundleRoot);
  const repoArgs = [`--repo-root=${fixtureRepo}`];
  const strictHead = `--expected-head=${fixtureHead}`;
  const strictRunEnv = {
    GITHUB_RUN_ID: '424242',
    GITHUB_RUN_ATTEMPT: '1',
  };
  const cases = [
    {
      name: 'valid release evidence',
      mutate: () => validFixture(),
      exit: 0,
      expect: '[safari-evidence] PASS',
    },
    {
      name: 'expected HEAD match accepted',
      mutate: () => validFixture(),
      args: [`--expected-head=${fixtureHead}`],
      exit: 0,
      expect: '[safari-evidence] PASS',
    },
    {
      name: 'strict release evidence accepted',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.executionSource = 'github-actions';
        return fixture;
      },
      args: ['--require-release', strictHead],
      env: strictRunEnv,
      exit: 0,
      expect: '[safari-evidence] PASS',
    },
    {
      name: 'strict mode requires explicit run identity',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.executionSource = 'github-actions';
        return fixture;
      },
      args: ['--require-release', strictHead],
      env: {
        GITHUB_RUN_ID: null,
        GITHUB_RUN_ATTEMPT: null,
      },
      exit: 1,
      expect: '--expected-run-id is required in --require-release mode',
    },
    {
      name: 'strict mode requires expected HEAD',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.executionSource = 'github-actions';
        return fixture;
      },
      args: ['--require-release'],
      env: { ...strictRunEnv, GITHUB_SHA: null },
      exit: 1,
      expect: '--expected-head is required in --require-release mode',
    },
    {
      name: 'strict runner runId mismatch rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.executionSource = 'github-actions';
        return fixture;
      },
      args: ['--require-release', strictHead],
      env: { ...strictRunEnv, GITHUB_RUN_ID: 'different-run' },
      exit: 1,
      expect: 'does not match GITHUB_RUN_ID',
    },
    {
      name: 'strict explicit runId mismatch rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.executionSource = 'github-actions';
        return fixture;
      },
      args: [
        '--require-release',
        strictHead,
        '--expected-run-id=999999',
        '--expected-run-attempt=1',
      ],
      env: { GITHUB_RUN_ID: null, GITHUB_RUN_ATTEMPT: null },
      exit: 1,
      expect: 'does not match GITHUB_RUN_ID',
    },
    {
      name: 'strict runAttempt mismatch rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.executionSource = 'github-actions';
        fixture.result.runAttempt = '2';
        return fixture;
      },
      args: ['--require-release', strictHead],
      env: strictRunEnv,
      exit: 1,
      expect: 'runAttempt 2 does not match GITHUB_RUN_ATTEMPT 1',
    },
    {
      name: 'strict non-numeric runId rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.executionSource = 'github-actions';
        fixture.result.runId = 'local-123';
        return fixture;
      },
      args: ['--require-release', strictHead],
      env: { ...strictRunEnv, GITHUB_RUN_ID: null, GITHUB_RUN_ATTEMPT: null },
      exit: 1,
      expect: 'runId is not a numeric GitHub run id',
    },
    {
      name: 'strict future timestamp rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.executionSource = 'github-actions';
        fixture.result.generatedAt = new Date(Date.now() + 2 * 60 * 60 * 1000)
          .toISOString();
        return fixture;
      },
      args: ['--require-release', strictHead],
      env: strictRunEnv,
      exit: 1,
      expect: 'generatedAt is unreasonably in the future',
    },
    {
      name: 'strict stale timestamp rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.executionSource = 'github-actions';
        fixture.result.generatedAt = new Date(Date.now() - 25 * 60 * 60 * 1000)
          .toISOString();
        return fixture;
      },
      args: ['--require-release', strictHead],
      env: strictRunEnv,
      exit: 1,
      expect: 'generatedAt is older than 24 hours',
    },
    {
      name: 'strict local executionSource rejected',
      mutate: () => validFixture(),
      args: ['--require-release', strictHead],
      env: strictRunEnv,
      exit: 1,
      expect: 'executionSource=local is not accepted',
    },
    {
      name: 'chrome capability rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.browserName = 'chrome';
        return fixture;
      },
      exit: 1,
      expect: 'browserName is not safari',
    },
    {
      name: 'mock driver rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.browserVersion = 'mock-27.2';
        return fixture;
      },
      exit: 1,
      expect: 'browserVersion is a mock',
    },
    {
      name: 'unknown Safari version rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.browserVersion = 'unknown';
        return fixture;
      },
      exit: 1,
      expect: 'browserVersion is not numeric',
    },
    {
      name: 'non-macOS platform rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.platformName = 'linux';
        return fixture;
      },
      exit: 1,
      expect: 'platformName is not macOS',
    },
    {
      name: 'missing commit rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.commit = 'unknown';
        return fixture;
      },
      exit: 1,
      expect: 'commit is missing or invalid',
    },
    {
      name: 'commit mismatch rejected',
      mutate: () => validFixture(),
      args: ['--expected-head=bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb'],
      exit: 1,
      expect: 'does not match expected HEAD',
    },
    {
      name: 'invalid generatedAt rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.generatedAt = 'not-a-date';
        return fixture;
      },
      exit: 1,
      expect: 'generatedAt is missing or invalid',
    },
    {
      name: 'debug profile rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.profile = 'devtools';
        return fixture;
      },
      exit: 1,
      expect: 'result profile is not release',
    },
    {
      name: 'debug surface rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.debugSurfaceAbsent = false;
        return fixture;
      },
      exit: 1,
      expect: 'debugSurfaceAbsent must be true',
    },
    {
      name: 'lost focus rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.focusReturned = false;
        return fixture;
      },
      exit: 1,
      expect: 'focusReturned must be true',
    },
    {
      name: 'missing final screenshot rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.final = null;
        return fixture;
      },
      exit: 1,
      expect: 'final screenshot is missing',
    },
    {
      name: 'undersized screenshot rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.final = encodePng({ width: 64, height: 64, seed: 3 });
        fixture.result.screenshots.final = screenshotMetadata(fixture.final);
        return fixture;
      },
      exit: 1,
      expect: 'final screenshot is too small',
    },
    {
      name: 'non-PNG screenshot rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.initial = Buffer.alloc(2048, 0x41);
        return fixture;
      },
      exit: 1,
      expect: 'initial screenshot is not a valid PNG',
    },
    {
      name: 'solid-color blank screenshot rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.initial = encodeSolidRgbPng(1200, 800, [14, 14, 20]);
        fixture.result.screenshots.initial = screenshotMetadata(fixture.initial);
        return fixture;
      },
      exit: 1,
      expect: 'initial screenshot is blank or visually flat',
    },
    {
      name: 'declared size mismatch rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.screenshots.initial.bytes += 1;
        return fixture;
      },
      exit: 1,
      expect: 'screenshots.initial.bytes',
    },
    {
      name: 'screenshot hash mismatch rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.screenshots.initial.sha256 = '0'.repeat(64);
        return fixture;
      },
      exit: 1,
      expect: 'screenshots.initial.sha256',
    },
    {
      name: 'screenshot dimension mismatch rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.screenshots.initial.width += 1;
        return fixture;
      },
      exit: 1,
      expect: 'screenshots.initial.width',
    },
    {
      name: 'initial/final viewport mismatch rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.final = encodePng({ width: 1024, height: 768, seed: 4 });
        fixture.result.screenshots.final = screenshotMetadata(fixture.final);
        return fixture;
      },
      exit: 1,
      expect: 'initial and final screenshot dimensions differ',
    },
    {
      name: 'corrupt PNG CRC rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.initial = Buffer.from(fixture.initial);
        fixture.initial[fixture.initial.length - 1] ^= 1;
        return fixture;
      },
      exit: 1,
      expect: 'CRC mismatch',
    },
    {
      name: 'missing required ARIA node rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.requiredNodes['workbench.table'].found = false;
        return fixture;
      },
      exit: 1,
      expect: 'requiredNodes.workbench.table is not present',
    },
    {
      name: 'wrong required ARIA role rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.requiredNodes['workbench.table'].role = 'group';
        return fixture;
      },
      exit: 1,
      expect: 'requiredNodes.workbench.table.role is "group", expected table',
    },
    {
      name: 'aria-hidden required node rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.requiredNodes['workbench.root'].ariaHidden = 'true';
        return fixture;
      },
      exit: 1,
      expect: 'requiredNodes.workbench.root must not be aria-hidden',
    },
    {
      name: 'leaked release debug export rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.releaseSurface.leakedExports.push(
          'y901_debug_bundle:function'
        );
        return fixture;
      },
      exit: 1,
      expect: 'releaseSurface is invalid or leaks debug exports',
    },
    {
      name: 'leaked renderer probe rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.releaseSurface.leakedExports.push(
          'y901_renderer_probe:function'
        );
        return fixture;
      },
      exit: 1,
      expect: 'releaseSurface is invalid or leaks debug exports',
    },
    {
      name: 'leaked instance event probe rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.releaseSurface.leakedExports.push(
          'y901_event_probe_for:function'
        );
        return fixture;
      },
      exit: 1,
      expect: 'releaseSurface is invalid or leaks debug exports',
    },
    {
      name: 'invalid palette ARIA rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.paletteAria.listboxParent = '';
        return fixture;
      },
      exit: 1,
      expect: 'paletteAria does not satisfy the dialog/listbox contract',
    },
    {
      name: 'blank canvas rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.canvas.nonBackground = 0;
        return fixture;
      },
      exit: 1,
      expect: 'canvas evidence is missing or blank',
    },
    {
      name: 'malformed result JSON rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result = '{not-json';
        return fixture;
      },
      exit: 1,
      expect: 'result JSON is not valid JSON',
    },
    {
      name: 'missing result JSON rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result = undefined;
        return fixture;
      },
      exit: 1,
      expect: 'result JSON is missing',
    },
    {
      name: 'stale failure marker rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.failure = { error: 'previous run failed' };
        return fixture;
      },
      exit: 1,
      expect: 'failure marker exists',
    },
    {
      name: 'strict bundle hash mismatch rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.executionSource = 'github-actions';
        fixture.result.bundle.hash = '0'.repeat(64);
        return fixture;
      },
      args: ['--require-release', strictHead],
      env: strictRunEnv,
      exit: 1,
      expect: 'does not match source tree',
    },
    {
      name: 'strict tampered bundle on disk rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.executionSource = 'github-actions';
        return fixture;
      },
      tamperBundle: true,
      args: ['--require-release', strictHead],
      env: strictRunEnv,
      exit: 1,
      expect: 'does not match source tree',
    },
    {
      name: 'strict dirty worktree rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.executionSource = 'github-actions';
        fixture.result.git.worktreeDirty = 1;
        return fixture;
      },
      args: ['--require-release', strictHead],
      env: strictRunEnv,
      exit: 1,
      expect: 'git.worktreeDirty must be 0',
    },
    {
      name: 'strict git head mismatch rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.executionSource = 'github-actions';
        fixture.result.git.head = 'b'.repeat(40);
        return fixture;
      },
      args: ['--require-release', strictHead],
      env: strictRunEnv,
      exit: 1,
      expect: 'does not match result commit',
    },
    {
      name: 'strict missing git provenance rejected',
      mutate: () => {
        const fixture = validFixture();
        fixture.result.executionSource = 'github-actions';
        delete fixture.result.git;
        return fixture;
      },
      args: ['--require-release', strictHead],
      env: strictRunEnv,
      exit: 1,
      expect: 'git provenance is missing',
    },
  ];

  for (const testCase of cases) {
    const dir = writeFixture(testCase.mutate());
    const originalBundle = testCase.tamperBundle
      ? readFileSync(fixtureBundleFile)
      : null;
    try {
      if (testCase.tamperBundle) {
        writeFileSync(
          fixtureBundleFile,
          '<!doctype html><title>tampered</title>\n'
        );
      }
      const actual = runCli(
        dir,
        [...repoArgs, ...(testCase.args ?? [])],
        testCase.env ?? {}
      );
      if (actual.status !== testCase.exit) {
        failures.push(
          `${testCase.name}: exit ${actual.status}, expected ${testCase.exit}\n${actual.output}`
        );
      } else if (!actual.output.includes(testCase.expect)) {
        failures.push(
          `${testCase.name}: output did not contain ${JSON.stringify(
            testCase.expect
          )}\n${actual.output}`
        );
      } else {
        console.log(`[safari-evidence] self-test ok: ${testCase.name}`);
      }
    } finally {
      if (originalBundle) {
        writeFileSync(fixtureBundleFile, originalBundle);
      }
      rmSync(dir, { recursive: true, force: true });
    }
  }

  rmSync(fixtureRepo, { recursive: true, force: true });

  if (failures.length > 0) {
    for (const failure of failures) {
      console.error(`[safari-evidence] self-test FAIL: ${failure}`);
    }
    process.exitCode = 1;
    return;
  }
  console.log('[safari-evidence] SELF-TEST PASS');
}

function main() {
  if (ARG.get('self-test') === '1') {
    runSelfTest();
    return;
  }
  const dir = resolve(ARG.get('dir') ?? 'target/web-safari');
  const { errors, result } = checkDirectory(dir);
  if (errors.length > 0) {
    fail(errors);
    return;
  }
  console.log(
    `[safari-evidence] ok: Safari ${result.browserVersion} release evidence, ` +
      'result JSON + initial/final PNG integrity'
  );
  console.log('[safari-evidence] PASS');
}

main();
