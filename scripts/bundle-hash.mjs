#!/usr/bin/env node
// Canonical recursive bundle hashing shared by the Safari and cross-browser
// release evidence paths.
//
// The digest is SHA-256 over:
//   "y901-bundle-v1\n" +
//   for each file, sorted by ordinal POSIX relative path:
//     "<relative-path>\t<file-sha256-lowercase>\n"
//
// scripts/web-cross-browser.ps1 mirrors this exact scheme so it can compute
// the expected digest before starting the Playwright runner. The runner then
// recomputes the digest from disk instead of trusting a caller-supplied value.

import { createHash } from 'node:crypto';
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

export const BUNDLE_HASH_SCHEMA = 'y901-bundle-hash/v1';
export const BUNDLE_HASH_PREFIX = 'y901-bundle-v1\n';

function toPosix(value) {
  return String(value).split(sep).join('/');
}

function ordinalCompare(left, right) {
  if (left === right) return 0;
  return left < right ? -1 : 1;
}

function walk(dir, base, files) {
  const entries = readdirSync(dir, { withFileTypes: true }).sort(
    (left, right) => ordinalCompare(left.name, right.name)
  );
  for (const entry of entries) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) {
      walk(full, base, files);
    } else if (entry.isFile()) {
      files.push(toPosix(relative(base, full)));
    }
  }
}

export function listBundleFiles(rootDir) {
  const files = [];
  walk(rootDir, rootDir, files);
  files.sort(ordinalCompare);
  return files;
}

export function hashFile(path) {
  return createHash('sha256').update(readFileSync(path)).digest('hex');
}

export function computeBundleHash(rootDir) {
  const files = listBundleFiles(rootDir);
  if (files.length === 0) {
    throw new Error(`bundle root has no files: ${rootDir}`);
  }
  const manifest = [];
  const lines = [];
  for (const relativePath of files) {
    const full = join(rootDir, ...relativePath.split('/'));
    const stat = statSync(full);
    if (!stat.isFile()) continue;
    const fileHash = hashFile(full);
    manifest.push({ path: relativePath, sha256: fileHash, bytes: stat.size });
    lines.push(`${relativePath}\t${fileHash}\n`);
  }
  const hash = createHash('sha256')
    .update(BUNDLE_HASH_PREFIX, 'utf8')
    .update(lines.join(''), 'utf8')
    .digest('hex');
  return {
    schema: BUNDLE_HASH_SCHEMA,
    hash,
    files: manifest.length,
    manifest,
  };
}

function parseArgs(argv) {
  const args = new Map();
  for (let index = 0; index < argv.length; index++) {
    const match = /^--([^=]+)(?:=(.*))?$/.exec(argv[index]);
    if (!match) continue;
    if (match[2] !== undefined) {
      args.set(match[1], match[2]);
    } else if (index + 1 < argv.length && !argv[index + 1].startsWith('--')) {
      args.set(match[1], argv[++index]);
    } else {
      args.set(match[1], '1');
    }
  }
  return args;
}

if (process.argv[1] && fileURLToPath(import.meta.url) === resolve(process.argv[1])) {
  const args = parseArgs(process.argv.slice(2));
  const root = args.get('root');
  if (!root) {
    console.error('usage: node scripts/bundle-hash.mjs --root <dir> [--json]');
    process.exit(2);
  }
  try {
    const result = computeBundleHash(root);
    if (args.get('json') === '1') {
      console.log(JSON.stringify(result));
    } else {
      console.log(result.hash);
    }
  } catch (error) {
    console.error(`[bundle-hash] FAIL: ${error.message}`);
    process.exit(1);
  }
}
