#!/usr/bin/env node
// Headless-browser smoke test for the Y901 Web/wasm32 debug bundle.
//
// This script is intentionally dependency-free: it uses only Node built-ins and
// an installed Chrome/Chromium. It serves an already-built bundle over HTTP
// (WebAssembly streaming needs application/wasm), loads `debug.html`, and
// asserts that the runtime mounted and rendered one frame without an error.
//
// Prerequisites:
//   pwsh scripts/web-build.ps1 -Profile dev -DevTools
//   pwsh scripts/web-build.ps1 -Profile dev -DevTools -WebGl
//
// Usage:
//   node scripts/web-smoke.mjs
//   node scripts/web-smoke.mjs --pkg-dir www/pkg-webgl --expect-backend webgl2
//   node scripts/web-smoke.mjs --chrome "C:\Program Files\Google\Chrome\Application\chrome.exe"
//   node scripts/web-smoke.mjs --font crates/y901-render/testdata/fonts/DejaVuSans.ttf

import { spawn, execFileSync } from 'node:child_process';
import { createServer } from 'node:http';
import { existsSync, mkdirSync, readFileSync, rmSync, statSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const wwwDir = path.join(root, 'www');

function usage() {
  console.log(`Usage: node scripts/web-smoke.mjs [options]

Options:
  --chrome <path>          Chrome/Chromium executable (or set CHROME_PATH / Y901_CHROME)
  --font <path>            Font served as /fonts/default.ttf
                           (default: crates/y901-render/testdata/fonts/DejaVuSans.ttf)
  --pkg-dir <path>         Built wasm-bindgen bundle to serve (default: www/pkg)
  --expect-backend <name>  Expected renderer backend: 2d or webgl2 (default: 2d)
  --out-dir <path>         Screenshot/profile output directory (default: target/web-smoke)
  --timeout-ms <ms>        Hard timeout (default: 90000)
  --port <port>            HTTP port; 0 chooses an ephemeral port (default: 0)
  --allow-missing-chrome   Exit 0 with SKIP when no browser is installed
  --keep-profile           Keep the temporary Chrome profile for debugging
  -h, --help               Show this help`);
}

function fail(message) {
  console.error(`[web-smoke] ${message}`);
  process.exit(1);
}

function parseArgs(argv) {
  const options = {
    chrome: process.env.Y901_CHROME || process.env.CHROME_PATH || '',
    font: path.join(root, 'crates', 'y901-render', 'testdata', 'fonts', 'DejaVuSans.ttf'),
    pkgDir: path.join(wwwDir, 'pkg'),
    expectBackend: '2d',
    outDir: path.join(root, 'target', 'web-smoke'),
    timeoutMs: 90_000,
    port: 0,
    allowMissingChrome: false,
    keepProfile: false,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    const value = () => {
      i += 1;
      if (i >= argv.length) fail(`missing value for ${arg}`);
      return argv[i];
    };
    if (arg === '-h' || arg === '--help') {
      usage();
      process.exit(0);
    } else if (arg === '--chrome') {
      options.chrome = value();
    } else if (arg === '--font') {
      options.font = value();
    } else if (arg === '--pkg-dir') {
      options.pkgDir = value();
    } else if (arg === '--expect-backend') {
      options.expectBackend = value();
      if (options.expectBackend !== '2d' && options.expectBackend !== 'webgl2') {
        fail('--expect-backend must be `2d` or `webgl2`');
      }
    } else if (arg === '--out-dir') {
      options.outDir = value();
    } else if (arg === '--timeout-ms') {
      options.timeoutMs = Number(value());
      if (!Number.isFinite(options.timeoutMs) || options.timeoutMs <= 0) {
        fail('--timeout-ms must be a positive number');
      }
    } else if (arg === '--port') {
      options.port = Number(value());
      if (!Number.isInteger(options.port) || options.port < 0 || options.port > 65535) {
        fail('--port must be an integer in 0..=65535');
      }
    } else if (arg === '--allow-missing-chrome') {
      options.allowMissingChrome = true;
    } else if (arg === '--keep-profile') {
      options.keepProfile = true;
    } else {
      fail(`unknown option ${arg}\n\n${usage()}`);
    }
  }
  if (options.chrome) options.chrome = path.resolve(options.chrome);
  options.font = path.resolve(options.font);
  options.pkgDir = path.resolve(options.pkgDir);
  options.outDir = path.resolve(options.outDir);
  return options;
}

function findChrome(explicit) {
  if (explicit) {
    if (existsSync(explicit)) return explicit;
    fail(`Chrome executable does not exist: ${explicit}`);
  }

  const candidates = [];
  if (process.platform === 'win32') {
    for (const base of [process.env.LOCALAPPDATA, process.env.PROGRAMFILES, process.env['PROGRAMFILES(X86)']]) {
      if (!base) continue;
      candidates.push(
        path.join(base, 'Google', 'Chrome', 'Application', 'chrome.exe'),
        path.join(base, 'Microsoft', 'Edge', 'Application', 'msedge.exe'),
      );
    }
    for (const name of ['chrome.exe', 'msedge.exe']) {
      try {
        const found = execFileSync('where.exe', [name], {
          encoding: 'utf8',
          windowsHide: true,
          stdio: ['ignore', 'pipe', 'ignore'],
        })
          .split(/\r?\n/)
          .find(Boolean);
        if (found) candidates.push(found.trim());
      } catch {
        // Not on PATH; the well-known locations above are still checked.
      }
    }
  } else if (process.platform === 'darwin') {
    candidates.push(
      '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
      '/Applications/Chromium.app/Contents/MacOS/Chromium',
      '/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge',
    );
  } else {
    for (const name of ['google-chrome', 'google-chrome-stable', 'chromium', 'chromium-browser']) {
      try {
        const found = execFileSync('which', [name], { encoding: 'utf8' }).trim();
        if (found) candidates.push(found);
      } catch {
        // Try the next command name.
      }
    }
  }

  const unique = [...new Set(candidates)];
  return unique.find((candidate) => candidate && existsSync(candidate)) || '';
}

function contentType(file) {
  switch (path.extname(file)) {
    case '.html':
      return 'text/html; charset=utf-8';
    case '.js':
      return 'text/javascript; charset=utf-8';
    case '.wasm':
      return 'application/wasm';
    case '.ttf':
      return 'font/ttf';
    case '.json':
      return 'application/json; charset=utf-8';
    default:
      return 'application/octet-stream';
  }
}

function resolveRequest(requestPath, options) {
  const pathname = decodeURIComponent(new URL(requestPath, 'http://127.0.0.1').pathname);
  if (pathname === '/' || pathname === '/debug.html') {
    return path.join(wwwDir, 'debug.html');
  }
  if (pathname === '/fonts/default.ttf') {
    return options.font;
  }
  if (pathname.startsWith('/pkg/')) {
    const relative = pathname.slice('/pkg/'.length);
    const pkgRoot = options.pkgDir;
    const file = path.resolve(pkgRoot, relative);
    if (!file.startsWith(path.resolve(pkgRoot) + path.sep)) return null;
    return file;
  }
  return null;
}

async function startServer(options, requestLog) {
  const server = createServer(async (request, response) => {
    const pathname = new URL(request.url || '/', 'http://127.0.0.1').pathname;
    const file = resolveRequest(pathname, options);
    if (!file) {
      requestLog.push({ path: pathname, status: 404 });
      response.writeHead(404);
      response.end('not found');
      return;
    }
    try {
      const data = await readFile(file);
      requestLog.push({ path: pathname, status: 200 });
      response.writeHead(200, {
        'content-type': contentType(file),
        'cache-control': 'no-store',
        'content-length': data.length,
      });
      response.end(data);
    } catch (error) {
      requestLog.push({ path: pathname, status: 500 });
      response.writeHead(500);
      response.end(String(error));
    }
  });
  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(options.port, '127.0.0.1', resolve);
  });
  return server;
}

function runChrome(chrome, url, options, screenshotPath) {
  const profileDir = path.join(options.outDir, `chrome-profile-${process.pid}-${Date.now()}`);
  mkdirSync(profileDir, { recursive: true });
  const args = [
    '--headless=new',
    '--no-sandbox',
    '--disable-extensions',
    '--disable-dev-shm-usage',
    '--no-first-run',
    '--no-default-browser-check',
    '--no-proxy-server',
    '--hide-scrollbars',
    '--mute-audio',
    `--user-data-dir=${profileDir}`,
    '--window-size=1200,900',
    '--virtual-time-budget=30000',
    `--screenshot=${screenshotPath}`,
    '--dump-dom',
  ];
  if (options.expectBackend === '2d') {
    args.splice(2, 0, '--disable-gpu');
  } else {
    args.push('--enable-unsafe-swiftshader', '--use-angle=swiftshader');
  }
  args.push(url);
  const child = spawn(chrome, args, {
    windowsHide: true,
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let stdout = '';
  let stderr = '';
  child.stdout.setEncoding('utf8');
  child.stderr.setEncoding('utf8');
  child.stdout.on('data', (chunk) => {
    stdout += chunk;
  });
  child.stderr.on('data', (chunk) => {
    stderr = (stderr + chunk).slice(-64 * 1024);
  });

  let timedOut = false;
  const timeout = setTimeout(() => {
    timedOut = true;
    child.kill();
  }, options.timeoutMs);
  const exited = new Promise((resolve) => {
    child.once('error', (error) => resolve({ code: -1, error }));
    child.once('close', (code) => resolve({ code, error: null }));
  });

  return {
    profileDir,
    async wait() {
      const result = await exited;
      clearTimeout(timeout);
      return { ...result, stdout, stderr, timedOut };
    },
  };
}

function elementText(html, id) {
  const match = html.match(new RegExp(`id="${id}"[^>]*>([^<]*)<`));
  return match ? match[1].trim() : '';
}

const options = parseArgs(process.argv.slice(2));
const pkgJs = path.join(options.pkgDir, 'y901_shell.js');
const pkgWasm = path.join(options.pkgDir, 'y901_shell_bg.wasm');
if (!existsSync(pkgJs) || !existsSync(pkgWasm)) {
  fail(
    `${options.pkgDir} is missing a wasm-bindgen bundle; ` +
      'run `pwsh scripts/web-build.ps1 -Profile dev -DevTools` (or add `-WebGl`) first',
  );
}
if (!existsSync(options.font)) {
  fail(`font fixture is missing: ${options.font}`);
}

const chrome = findChrome(options.chrome);
if (!chrome) {
  const message = 'no Chrome/Chromium executable found; pass --chrome <path> or set CHROME_PATH';
  if (options.allowMissingChrome) {
    console.log(`[web-smoke] SKIP: ${message}`);
    process.exit(0);
  }
  fail(message);
}

mkdirSync(options.outDir, { recursive: true });
const screenshotPath = path.join(options.outDir, `debug-${options.expectBackend}.png`);
const requestLog = [];
const server = await startServer(options, requestLog);
const address = server.address();
const port = typeof address === 'object' && address ? address.port : options.port;
const url = `http://127.0.0.1:${port}/debug.html`;
console.log(`[web-smoke] serving ${wwwDir} + ${options.pkgDir} at ${url}`);
console.log(`[web-smoke] chrome: ${chrome}`);
console.log(`[web-smoke] expect backend: ${options.expectBackend}`);

let result;
let profileDir = '';
try {
  const run = runChrome(chrome, url, options, screenshotPath);
  profileDir = run.profileDir;
  result = await run.wait();
} finally {
  await new Promise((resolve) => server.close(resolve));
  if (profileDir && !options.keepProfile) {
    try {
      rmSync(profileDir, { recursive: true, force: true });
    } catch {
      // Chrome may still be releasing files on Windows; the profile is disposable.
    }
  }
}

const failures = [];
if (result.code !== 0) {
  failures.push(`Chrome exited with ${result.code}${result.timedOut ? ' (timeout)' : ''}`);
}
if (result.timedOut) failures.push(`Chrome exceeded --timeout-ms ${options.timeoutMs}`);

const dom = result.stdout;
if (!dom.includes('<title>Y901 debug ready</title>')) {
  failures.push(
    'debug.html did not reach `Y901 debug ready`; did you build www/pkg with `-Profile dev -DevTools`?',
  );
}
if (!/id="mount-state"[^>]*>mounted</.test(dom)) {
  failures.push('mount-state is not `mounted`');
}
const frameError = elementText(dom, 'v-frame-error');
if (frameError !== 'none') {
  failures.push(`frame error is \`${frameError || '<missing>'}\``);
}
const backend = elementText(dom, 'v-renderer');
if (backend !== options.expectBackend) {
  failures.push(
    `renderer backend is \`${backend || '<missing>'}\`, expected \`${options.expectBackend}\``,
  );
}
const canvas = dom.match(/id="dev-canvas"[^>]*width="(\d+)"[^>]*height="(\d+)"/);
if (!canvas || Number(canvas[1]) <= 0 || Number(canvas[2]) <= 0) {
  failures.push('canvas dimensions are missing or zero');
}
const statusText = elementText(dom, 'status');
if (!/snapshot|快照/i.test(statusText) || /失败|ERROR/i.test(statusText)) {
  failures.push(`debug status is not a successful snapshot: \`${statusText || '<missing>'}\``);
}

const requiredAssets = [
  '/debug.html',
  '/pkg/y901_shell.js',
  '/pkg/y901_shell_bg.wasm',
  '/fonts/default.ttf',
];
for (const required of requiredAssets) {
  if (!requestLog.some((entry) => entry.path === required && entry.status === 200)) {
    failures.push(`asset ${required} was not served with HTTP 200`);
  }
}

let screenshotBytes = 0;
try {
  screenshotBytes = statSync(screenshotPath).size;
} catch {
  // Reported below.
}
if (screenshotBytes < 10_000) {
  failures.push(`screenshot is missing or suspiciously small (${screenshotBytes} bytes)`);
}

if (failures.length > 0) {
  console.error('[web-smoke] FAILED');
  for (const failure of failures) console.error(`  - ${failure}`);
  console.error(`[web-smoke] requests: ${requestLog.map((entry) => `${entry.path}=${entry.status}`).join(', ')}`);
  if (result.stderr.trim()) {
    console.error('[web-smoke] chrome stderr (tail):');
    console.error(result.stderr.trim().split(/\r?\n/).slice(-20).join('\n'));
  }
  if (dom) {
    console.error(`[web-smoke] DOM head: ${dom.slice(0, 400).replace(/\s+/g, ' ')}`);
  }
  process.exit(1);
}

const canvasText = canvas ? `${canvas[1]}x${canvas[2]}` : '?';
console.log(
  `[web-smoke] OK title="Y901 debug ready" mount=mounted backend=${backend} ` +
    `canvas=${canvasText} frame_error=${frameError}`,
);
console.log(
  `[web-smoke] assets: debug=200 js=200 wasm=200 font=200 ` +
    `screenshot=${screenshotPath} (${screenshotBytes} bytes)`,
);
