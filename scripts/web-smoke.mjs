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
//   pwsh scripts/web-build.ps1 -Profile dev -A11y
//   pwsh scripts/web-build.ps1 -Profile dev -DevTools -A11y
//   Node.js 22+ for `--page a11y-form` and `--interaction` CDP checks.
//
// Usage:
//   node scripts/web-smoke.mjs
//   node scripts/web-smoke.mjs --pkg-dir www/pkg-webgl --expect-backend webgl2
//   node scripts/web-smoke.mjs --interaction
//   node scripts/web-smoke.mjs --page a11y-form
//   node scripts/web-smoke.mjs --page a11y-form --interaction
//   node scripts/web-smoke.mjs --chrome "C:\Program Files\Google\Chrome\Application\chrome.exe"
//   node scripts/web-smoke.mjs --font crates/y901-render/testdata/fonts/DejaVuSans.ttf

import { spawn, execFileSync } from 'node:child_process';
import { createServer } from 'node:http';
import { existsSync, mkdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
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
  --page <name>            Page to load: debug or a11y-form (default: debug)
  --pkg-dir <path>         Built wasm-bindgen bundle to serve (default: www/pkg)
  --a11y-pkg-dir <path>    a11y-form bundle served as /pkg-a11y (default: www/pkg-a11y)
  --expect-backend <name>  Expected renderer backend: 2d or webgl2 (default: 2d)
  --interaction            Drive real browser pointer, keyboard, IME, clipboard,
                           DPR, focus and lifecycle checks through CDP
                           (requires a -DevTools build)
  --out-dir <path>         Screenshot/profile output directory (default: target/web-smoke)
  --dump-dom <path>        Write the serialized DOM to this file (debugging aid)
  --dump-ax <path>         Write the Chrome accessibility tree to this file (a11y-form only)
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
    page: 'debug',
    pkgDir: path.join(wwwDir, 'pkg'),
    a11yPkgDir: path.join(wwwDir, 'pkg-a11y'),
    expectBackend: '2d',
    interaction: false,
    outDir: path.join(root, 'target', 'web-smoke'),
    dumpDom: '',
    dumpAx: '',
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
    } else if (arg === '--page') {
      options.page = value();
      if (options.page !== 'debug' && options.page !== 'a11y-form') {
        fail('--page must be `debug` or `a11y-form`');
      }
    } else if (arg === '--pkg-dir') {
      options.pkgDir = value();
    } else if (arg === '--a11y-pkg-dir') {
      options.a11yPkgDir = value();
    } else if (arg === '--expect-backend') {
      options.expectBackend = value();
      if (options.expectBackend !== '2d' && options.expectBackend !== 'webgl2') {
        fail('--expect-backend must be `2d` or `webgl2`');
      }
    } else if (arg === '--interaction') {
      options.interaction = true;
    } else if (arg === '--out-dir') {
      options.outDir = value();
    } else if (arg === '--dump-dom') {
      options.dumpDom = value();
    } else if (arg === '--dump-ax') {
      options.dumpAx = value();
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
  options.a11yPkgDir = path.resolve(options.a11yPkgDir);
  options.outDir = path.resolve(options.outDir);
  if (options.dumpDom) options.dumpDom = path.resolve(options.dumpDom);
  if (options.dumpAx) options.dumpAx = path.resolve(options.dumpAx);
  if (options.dumpAx && options.page !== 'a11y-form') {
    fail('--dump-ax is only supported with `--page a11y-form`');
  }
  if (options.page === 'a11y-form' && options.expectBackend === 'webgl2') {
    fail('--page a11y-form only supports --expect-backend 2d');
  }
  if (options.page === 'a11y-form' && typeof WebSocket !== 'function') {
    fail('--page a11y-form requires Node.js 22+ (global WebSocket for CDP AXTree)');
  }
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
  if (pathname === '/a11y-form.html') {
    return path.join(wwwDir, 'a11y-form.html');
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
  if (pathname.startsWith('/pkg-a11y/')) {
    const relative = pathname.slice('/pkg-a11y/'.length);
    const pkgRoot = options.a11yPkgDir;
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

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function waitForDevToolsPort(profileDir, timeoutMs) {
  const file = path.join(profileDir, 'DevToolsActivePort');
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const text = readFileSync(file, 'utf8').trim();
      if (text) return text.split(/\r?\n/)[0];
    } catch {
      // Chrome has not written the file yet.
    }
    await sleep(100);
  }
  throw new Error(`Chrome did not publish ${file}`);
}

async function fetchTargets(debugPort, timeoutMs) {
  const deadline = Date.now() + timeoutMs;
  let lastError = null;
  while (Date.now() < deadline) {
    try {
      const response = await fetch(`http://127.0.0.1:${debugPort}/json/list`);
      if (response.ok) return await response.json();
      lastError = new Error(`DevTools HTTP ${response.status}`);
    } catch (error) {
      lastError = error;
    }
    await sleep(100);
  }
  throw new Error(`DevTools target list unavailable: ${lastError || 'timeout'}`);
}

function runChromeCdp(chrome, url, options, screenshotPath) {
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
    '--force-renderer-accessibility',
    `--user-data-dir=${profileDir}`,
    '--window-size=1200,900',
    '--remote-debugging-port=0',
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
  let stderr = '';
  child.stderr.setEncoding('utf8');
  child.stderr.on('data', (chunk) => {
    stderr = (stderr + chunk).slice(-64 * 1024);
  });
  const exited = new Promise((resolve) => {
    child.once('error', (error) => resolve({ code: -1, error }));
    child.once('close', (code) => resolve({ code, error: null }));
  });

  return {
    profileDir,
    async wait() {
      let socket = null;
      let sequence = 0;
      const pending = new Map();
      const diagnostics = {
        exceptions: [],
        consoleErrors: [],
        consoleWarnings: [],
      };
      const send = (method, params = {}) => {
        const id = ++sequence;
        socket.send(JSON.stringify({ id, method, params }));
        return new Promise((resolve, reject) => {
          const timer = setTimeout(() => {
            if (pending.has(id)) {
              pending.delete(id);
              reject(new Error(`CDP timeout: ${method}`));
            }
          }, 20_000);
          timer.unref?.();
          pending.set(id, { resolve, reject, timer });
        });
      };
      const evaluate = async (expression) => {
        const result = await send('Runtime.evaluate', {
          expression,
          awaitPromise: true,
          returnByValue: true,
        });
        if (result.exceptionDetails) {
          const description =
            result.exceptionDetails.exception?.description ||
            result.exceptionDetails.text ||
            JSON.stringify(result.exceptionDetails);
          throw new Error(`Runtime.evaluate failed: ${description}`);
        }
        return result.result?.value;
      };
      try {
        const debugPort = await waitForDevToolsPort(profileDir, Math.min(20_000, options.timeoutMs));
        const targets = await fetchTargets(debugPort, Math.min(20_000, options.timeoutMs));
        const target = targets.find(
          (entry) => entry.type === 'page' && entry.url.startsWith(url),
        );
        if (!target) {
          throw new Error(`Chrome page target not found; targets=${JSON.stringify(targets)}`);
        }
        socket = new WebSocket(target.webSocketDebuggerUrl);
        await new Promise((resolve, reject) => {
          socket.addEventListener('open', resolve, { once: true });
          socket.addEventListener('error', reject, { once: true });
        });
        socket.addEventListener('message', (event) => {
          const message = JSON.parse(event.data);
          if (!message.id) {
            if (message.method === 'Runtime.exceptionThrown') {
              const details = message.params?.exceptionDetails;
              diagnostics.exceptions.push(
                details?.exception?.description || details?.text || 'unknown exception',
              );
            } else if (message.method === 'Runtime.consoleAPICalled') {
              const text = (message.params?.args || [])
                .map((arg) =>
                  arg.value !== undefined
                    ? String(arg.value)
                    : arg.description || arg.type || '',
                )
                .join(' ');
              if (message.params?.type === 'error') {
                diagnostics.consoleErrors.push(text);
              } else if (
                message.params?.type === 'warning' &&
                text.includes('[y901]')
              ) {
                diagnostics.consoleWarnings.push(text);
              }
            }
            return;
          }
          const handler = pending.get(message.id);
          if (!handler) return;
          pending.delete(message.id);
          clearTimeout(handler.timer);
          if (message.error) handler.reject(new Error(JSON.stringify(message.error)));
          else handler.resolve(message.result);
        });
        socket.addEventListener('close', () => {
          for (const [id, handler] of pending) {
            clearTimeout(handler.timer);
            pending.delete(id);
            handler.reject(new Error('CDP socket closed'));
          }
        });
        await send('Page.enable');
        await send('Runtime.enable');
        await send('Accessibility.enable');

        let title = '';
        let mirrorNodes = 0;
        let ready = false;
        const deadline = Date.now() + options.timeoutMs;
        while (Date.now() < deadline) {
          const state =
            options.page === 'a11y-form'
              ? await evaluate(
                  "({title: document.title, " +
                    "mirrorNodes: document.querySelectorAll('#y901-a11y [data-y901-id]').length})",
                )
              : await evaluate(
                  '({title: document.title, ready: Boolean(window.y901Dev && window.y901Dev.ready)})',
                );
          title = state?.title || '';
          mirrorNodes = state?.mirrorNodes || 0;
          if (options.page === 'a11y-form') {
            ready = title === 'Y901 a11y form ready' && mirrorNodes >= 10;
          } else {
            ready = title === 'Y901 debug ready' && state?.ready === true;
          }
          if (ready) break;
          if (title.includes(' FAIL ')) {
            throw new Error(`page reported failure: ${title}`);
          }
          await sleep(100);
        }
        if (!ready) {
          const buildHint =
            options.page === 'a11y-form'
              ? 'build www/pkg-a11y with `-Profile dev -DevTools -A11y` for --interaction'
              : 'did you build www/pkg with `-Profile dev -DevTools`?';
          throw new Error(
            `page did not become ready (title=${JSON.stringify(title)}, ` +
              `mirrorNodes=${mirrorNodes}); ${buildHint}`,
          );
        }

        const dom = await evaluate('document.documentElement.outerHTML');
        const axTree = await send('Accessibility.getFullAXTree');
        let interaction = null;
        if (options.interaction) {
          const driver = createInteractionDriver(send, evaluate, options);
          try {
            if (options.page === 'a11y-form') {
              await runA11yInteraction(driver);
            } else {
              await runDebugInteraction(driver);
            }
          } catch (error) {
            driver.failures.push(`interaction aborted: ${error?.message || error}`);
          }
          interaction = {
            failures: driver.failures,
            summary: driver.summary,
          };
        }
        const screenshot = await send('Page.captureScreenshot', {
          format: 'png',
          fromSurface: true,
        });
        writeFileSync(screenshotPath, Buffer.from(screenshot.data, 'base64'));
        try {
          socket.send(JSON.stringify({ id: ++sequence, method: 'Browser.close', params: {} }));
        } catch {
          // Chrome may already have closed the socket.
        }
        const closeResult = await Promise.race([
          exited,
          sleep(3_000).then(() => ({ code: null, error: null, timedOut: true })),
        ]);
        if (closeResult.timedOut) child.kill();
        return {
          code: 0,
          error: null,
          stderr,
          timedOut: false,
          stdout: dom || '',
          axTree,
          diagnostics,
          interaction,
        };
      } catch (error) {
        child.kill();
        return {
          code: 1,
          error,
          stderr,
          timedOut: false,
          stdout: '',
          axTree: null,
          diagnostics,
          interaction: null,
          cdpError: String(error?.stack || error),
        };
      } finally {
        try {
          socket?.close();
        } catch {
          // Best-effort cleanup; Chrome owns the socket.
        }
      }
    },
  };
}

function elementText(html, id) {
  const match = html.match(new RegExp(`id="${id}"[^>]*>([^<]*)<`));
  return match ? match[1].trim() : '';
}

function attrsOfTag(tag) {
  const attrs = {};
  for (const match of tag.matchAll(/([a-zA-Z0-9:_-]+)="([^"]*)"/g)) {
    attrs[match[1]] = match[2];
  }
  return attrs;
}

function escapeRegExp(value) {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

function findTagById(html, id) {
  const tag = new RegExp(`<div[^>]*\\sid="${escapeRegExp(id)}"[^>]*>`).exec(html);
  return tag ? attrsOfTag(tag[0]) : null;
}

function findMirrorNode(html, dataId) {
  const tag = new RegExp(
    `<div[^>]*\\bdata-y901-id="${escapeRegExp(dataId)}"[^>]*>`,
  ).exec(html);
  return tag ? attrsOfTag(tag[0]) : null;
}

function mirrorInnerText(html, dataId) {
  const match = new RegExp(
    `<div[^>]*\\bdata-y901-id="${escapeRegExp(dataId)}"[^>]*>([\\s\\S]*?)</div>`,
  ).exec(html);
  return match ? match[1].replace(/<[^>]*>/g, '').trim() : '';
}

function mirrorSubtree(html) {
  const marker = 'id="y901-a11y"';
  const start = html.indexOf(marker);
  if (start < 0) return '';
  const end = html.indexOf('</body>', start);
  return end < 0 ? html.slice(start) : html.slice(start, end);
}

function axProperty(node, name) {
  const property = (node.properties || []).find((entry) => entry.name === name);
  return property?.value?.value ?? property?.value;
}

function axNodes(tree, role) {
  return (tree.nodes || []).filter(
    (node) => node.ignored !== true && node.role?.value === role,
  );
}

function findAxNode(tree, role, name) {
  return axNodes(tree, role).find((node) => node.name?.value === name) || null;
}

function flattenUiTree(node, out = []) {
  if (!node || typeof node !== 'object') return out;
  out.push(node);
  for (const child of node.children || []) flattenUiTree(child, out);
  return out;
}

function findUiNode(tree, id) {
  return flattenUiTree(tree).find((node) => node.id === id) || null;
}

function focusedUiIdentifier(tree) {
  return flattenUiTree(tree).find((node) => node.focused)?.id || '';
}

function createInteractionDriver(send, evaluate, options) {
  const failures = [];
  const summary = {};

  const check = (condition, message) => {
    if (!condition) failures.push(message);
    return Boolean(condition);
  };

  const flush = async () => {
    await evaluate(
      'new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true))))',
    );
    await sleep(25);
  };

  const waitFor = async (label, probe, timeoutMs = Math.min(options.timeoutMs, 20_000)) => {
    const deadline = Date.now() + timeoutMs;
    let lastError = null;
    while (Date.now() < deadline) {
      try {
        const value = await probe();
        if (value) return value;
      } catch (error) {
        lastError = error;
      }
      await sleep(100);
    }
    throw new Error(
      `timed out waiting for ${label}` +
        (lastError ? `: ${lastError.message || lastError}` : ''),
    );
  };

  const dispatchMouse = (type, x, y, extra = {}) =>
    send('Input.dispatchMouseEvent', {
      type,
      x,
      y,
      button: 'none',
      buttons: 0,
      ...extra,
    });

  const dispatchKey = (type, key, code, vk, modifiers = 0, text) => {
    const params = {
      type,
      key,
      code,
      windowsVirtualKeyCode: vk,
      nativeVirtualKeyCode: vk,
      modifiers,
    };
    if (text !== undefined) {
      params.text = text;
      params.unmodifiedText = text;
    }
    return send('Input.dispatchKeyEvent', params);
  };

  const pressKey = async (key, code, vk, modifiers = 0) => {
    await dispatchKey('keyDown', key, code, vk, modifiers);
    await dispatchKey('keyUp', key, code, vk, modifiers);
    await flush();
  };

  const pointForNode = async (treeExpression, canvasId, nodeId) => {
    const tree = await evaluate(treeExpression);
    const node = findUiNode(tree, nodeId);
    if (!node || !node.rect) {
      throw new Error(`UI node ${nodeId} was not found in the semantic tree`);
    }
    const geometry = await evaluate(`(() => {
      const canvas = document.getElementById(${JSON.stringify(canvasId)});
      if (!canvas) return null;
      const rect = canvas.getBoundingClientRect();
      return {
        left: rect.left + canvas.clientLeft,
        top: rect.top + canvas.clientTop,
        dpr: window.devicePixelRatio,
      };
    })()`);
    if (!geometry) throw new Error(`canvas #${canvasId} was not found`);
    const dpr = Number(geometry.dpr) > 0 ? Number(geometry.dpr) : 1;
    const x = geometry.left + (node.rect.x + node.rect.w / 2) / dpr;
    const y = geometry.top + (node.rect.y + node.rect.h / 2) / dpr;
    return { x, y, dpr, node, geometry };
  };

  const clickNode = async (treeExpression, canvasId, nodeId) => {
    const point = await pointForNode(treeExpression, canvasId, nodeId);
    await dispatchMouse('mouseMoved', point.x, point.y);
    await dispatchMouse('mousePressed', point.x, point.y, {
      button: 'left',
      buttons: 1,
      clickCount: 1,
    });
    await dispatchMouse('mouseReleased', point.x, point.y, {
      button: 'left',
      buttons: 0,
      clickCount: 1,
    });
    await flush();
    return point;
  };

  return {
    send,
    evaluate,
    options,
    failures,
    summary,
    check,
    flush,
    waitFor,
    dispatchMouse,
    dispatchKey,
    pressKey,
    pointForNode,
    clickNode,
  };
}

function readActiveElementExpression() {
  return `(() => {
    const active = document.activeElement;
    return {
      id: active?.id || '',
      tag: active?.tagName || '',
      type: active?.type || '',
    };
  })()`;
}

async function runDebugInteraction(driver) {
  const {
    evaluate,
    check,
    flush,
    waitFor,
    send,
    pressKey,
    dispatchMouse,
    pointForNode,
    clickNode,
    summary,
  } = driver;
  const treeExpression = 'window.y901Dev.tree()';
  const stateExpression = `(() => {
    const canvas = document.getElementById('dev-canvas');
    const rect = canvas.getBoundingClientRect();
    return {
      title: document.title,
      dpr: window.devicePixelRatio,
      innerWidth: window.innerWidth,
      innerHeight: window.innerHeight,
      canvas: {
        clientWidth: canvas.clientWidth,
        clientHeight: canvas.clientHeight,
        width: canvas.width,
        height: canvas.height,
        rectWidth: rect.width,
        rectHeight: rect.height,
      },
      snapshot: window.y901Dev.snapshot(),
    };
  })()`;

  const initial = await evaluate(stateExpression);
  const initialCanvas = initial.canvas;
  const initialSnap = initial.snapshot;
  const initialFrame = initialSnap.debug?.lastFrame || {};
  const initialInput = initialSnap.debug?.input || {};
  const expectedWidth = Math.round(initialCanvas.clientWidth * initial.dpr);
  const expectedHeight = Math.round(initialCanvas.clientHeight * initial.dpr);
  const imeId = initialSnap.instance?.imeId || 'y901-ime-dev';

  check(initial.title === 'Y901 debug ready', `debug page title is \`${initial.title}\``);
  check(
    initialSnap.renderer?.renderer === driver.options.expectBackend,
    `debug renderer is \`${initialSnap.renderer?.renderer || '<missing>'}\`, ` +
      `expected \`${driver.options.expectBackend}\``,
  );
  check(!initialFrame.error, `initial frame reported an error: \`${initialFrame.error}\``);
  check(initialCanvas.width > 0 && initialCanvas.height > 0, 'initial canvas backing size is zero');
  check(
    Math.abs(initialCanvas.width - expectedWidth) <= 1 &&
      Math.abs(initialCanvas.height - expectedHeight) <= 1,
    `initial canvas backing size ${initialCanvas.width}x${initialCanvas.height} does not match ` +
      `CSS ${initialCanvas.clientWidth}x${initialCanvas.clientHeight} at DPR ${initial.dpr}`,
  );
  check(
    Math.abs((initialSnap.renderer?.canvasWidth ?? -1) - initialCanvas.width) <= 1 &&
      Math.abs((initialSnap.renderer?.canvasHeight ?? -1) - initialCanvas.height) <= 1,
    'renderer canvas identity does not match the DOM canvas backing size',
  );
  check(
    initialSnap.tree?.viewport?.width === initialCanvas.width &&
      initialSnap.tree?.viewport?.height === initialCanvas.height,
    'semantic tree viewport does not match the DOM canvas backing size',
  );
  check(
    Math.abs((initialSnap.renderer?.dpr ?? -1) - initial.dpr) <= 0.01,
    'renderer DPR does not match window.devicePixelRatio',
  );
  check(Number(initialInput.resize) >= 1, 'initial layout did not observe a resize event');
  summary.initial = {
    backend: initialSnap.renderer?.renderer,
    dpr: initial.dpr,
    canvas: `${initialCanvas.width}x${initialCanvas.height}`,
  };

  const beforeClick = initialSnap;
  await clickNode(treeExpression, 'dev-canvas', 'user-in');
  const afterClickTree = await evaluate(treeExpression);
  const activeAfterClick = await evaluate(readActiveElementExpression());
  const afterClick = await evaluate('window.y901Dev.snapshot()');
  check(
    focusedUiIdentifier(afterClickTree) === 'user-in',
    'clicking user-in did not move semantic focus to user-in',
  );
  check(
    activeAfterClick.id === imeId &&
      activeAfterClick.tag === 'INPUT' &&
      activeAfterClick.type === 'text',
    `clicking user-in did not focus hidden text proxy ${imeId} ` +
      `(got id=${activeAfterClick.id}, tag=${activeAfterClick.tag}, type=${activeAfterClick.type})`,
  );
  check(
    afterClick.debug?.input?.mouseDown === beforeClick.debug.input.mouseDown + 1 &&
      afterClick.debug?.input?.mouseUp === beforeClick.debug.input.mouseUp + 1,
    'real pointer click did not produce exactly one pointer down/up pair',
  );
  check(
    afterClick.hostEvents?.mouseDown === beforeClick.hostEvents.mouseDown + 1,
    'real pointer click did not reach the host event probe',
  );

  await pressKey('Tab', 'Tab', 9);
  const tabTree = await evaluate(treeExpression);
  const activeAfterTab = await evaluate(readActiveElementExpression());
  check(
    focusedUiIdentifier(tabTree) === 'pass-in',
    'Tab did not move focus from user-in to pass-in',
  );
  check(
    activeAfterTab.id === imeId && activeAfterTab.type === 'text',
    'focusing the non-sensitive pass-in field did not keep the text IME proxy',
  );

  await pressKey('Tab', 'Tab', 9, 8);
  const backTabTree = await evaluate(treeExpression);
  const activeAfterShiftTab = await evaluate(readActiveElementExpression());
  check(
    focusedUiIdentifier(backTabTree) === 'user-in',
    'Shift+Tab did not move focus back to user-in',
  );
  check(
    activeAfterShiftTab.id === imeId && activeAfterShiftTab.type === 'text',
    'returning to the non-sensitive input did not restore the hidden text proxy',
  );

  await pressKey('a', 'KeyA', 65, 2);
  await send('Input.insertText', { text: 'clipboard 往返' });
  await flush();
  let node = findUiNode(await evaluate(treeExpression), 'user-in');
  check(
    node?.value === 'clipboard 往返',
    `inserting text did not update user-in (got ${JSON.stringify(node?.value)})`,
  );

  await pressKey('a', 'KeyA', 65, 2);
  await pressKey('c', 'KeyC', 67, 2);
  await pressKey('Backspace', 'Backspace', 8);
  node = findUiNode(await evaluate(treeExpression), 'user-in');
  check(node?.value === '', 'Backspace after Ctrl+A did not clear the selected text');
  await pressKey('v', 'KeyV', 86, 2);
  node = findUiNode(await evaluate(treeExpression), 'user-in');
  check(
    node?.value === 'clipboard 往返',
    `Ctrl+C/Ctrl+V roundtrip did not restore the text (got ${JSON.stringify(node?.value)})`,
  );

  const beforeSave = await evaluate('window.y901Dev.snapshot()');
  await pressKey('s', 'KeyS', 83, 2);
  const afterSave = await evaluate('window.y901Dev.snapshot()');
  check(
    afterSave.hostEvents?.commandCount === beforeSave.hostEvents.commandCount + 1 &&
      afterSave.hostEvents?.lastCommand === 'save',
    'Ctrl+S did not dispatch exactly one `save` command',
  );

  const beforeScale = await evaluate(stateExpression);
  await send('Emulation.setDeviceMetricsOverride', {
    width: 960,
    height: 720,
    deviceScaleFactor: 2,
    mobile: false,
  });
  const scaled = await waitFor('DPR=2 canvas resize', async () => {
    const state = await evaluate(stateExpression);
    if (state.dpr !== 2 || state.snapshot?.renderer?.dpr !== 2) return null;
    const expectedW = Math.round(state.canvas.clientWidth * 2);
    const expectedH = Math.round(state.canvas.clientHeight * 2);
    if (Math.abs(state.canvas.width - expectedW) > 1) return null;
    if (Math.abs(state.canvas.height - expectedH) > 1) return null;
    return state;
  });
  check(
    scaled.innerWidth === 960 && scaled.innerHeight === 720,
    `CDP viewport override is ${scaled.innerWidth}x${scaled.innerHeight}, expected 960x720`,
  );
  check(
    scaled.snapshot.renderer?.canvasWidth === scaled.canvas.width &&
      scaled.snapshot.renderer?.canvasHeight === scaled.canvas.height,
    'renderer canvas size is stale after DPR change',
  );
  check(
    scaled.snapshot.tree?.viewport?.width === scaled.canvas.width &&
      scaled.snapshot.tree?.viewport?.height === scaled.canvas.height,
    'semantic tree viewport is stale after DPR change',
  );
  check(
    scaled.snapshot.debug?.input?.resize > beforeScale.snapshot.debug.input.resize,
    'DPR change did not produce a Resize event',
  );
  check(
    scaled.snapshot.debug?.input?.windowEvents > beforeScale.snapshot.debug.input.windowEvents,
    'DPR change did not produce a ScaleChanged window event',
  );

  await clickNode(treeExpression, 'dev-canvas', 'pass-in');
  const dprClickTree = await evaluate(treeExpression);
  const dprActive = await evaluate(readActiveElementExpression());
  check(
    focusedUiIdentifier(dprClickTree) === 'pass-in',
    'hit testing failed after DPR=2 resize (clicking pass-in)',
  );
  check(
    dprActive.id === imeId && dprActive.type === 'text',
    'DPR=2 click did not focus pass-in through the text IME proxy',
  );
  await clickNode(treeExpression, 'dev-canvas', 'user-in');
  const dprReturnTree = await evaluate(treeExpression);
  const dprReturnActive = await evaluate(readActiveElementExpression());
  check(
    focusedUiIdentifier(dprReturnTree) === 'user-in' &&
      dprReturnActive.id === imeId &&
      dprReturnActive.type === 'text',
    'DPR=2 click did not restore focus to user-in and the text proxy',
  );
  summary.scale = {
    dpr: scaled.dpr,
    viewport: `${scaled.innerWidth}x${scaled.innerHeight}`,
    canvas: `${scaled.canvas.width}x${scaled.canvas.height}`,
  };

  const pointerStart = await evaluate('window.y901Dev.snapshot()');
  const point = await pointForNode(treeExpression, 'dev-canvas', 'user-in');
  await dispatchMouse('mouseMoved', point.x, point.y);
  await dispatchMouse('mousePressed', point.x, point.y, {
    button: 'left',
    buttons: 1,
    clickCount: 1,
  });
  await flush();
  const pointerDown = await evaluate('window.y901Dev.snapshot()');
  check(
    pointerDown.debug?.input?.mouseDown === pointerStart.debug.input.mouseDown + 1 &&
      pointerDown.debug?.input?.mouseUp === pointerStart.debug.input.mouseUp,
    'press without release did not register exactly one pointer down',
  );
  check(
    pointerDown.debug?.input?.pointerCancel === pointerStart.debug.input.pointerCancel,
    'pointer was cancelled before the lifecycle event',
  );

  await evaluate("window.dispatchEvent(new Event('blur'))");
  await flush();
  const blurred = await evaluate('window.y901Dev.snapshot()');
  check(
    blurred.debug?.input?.pointerCancel === pointerDown.debug.input.pointerCancel + 1,
    'window blur did not cancel the active pointer exactly once',
  );
  check(
    blurred.debug?.input?.mouseUp === pointerDown.debug.input.mouseUp,
    'window blur fabricated a mouse-up event',
  );
  check(
    blurred.debug?.input?.lifecycle === pointerDown.debug.input.lifecycle + 1,
    'window blur did not emit a lifecycle event',
  );

  await dispatchMouse('mouseReleased', point.x, point.y, {
    button: 'left',
    buttons: 0,
    clickCount: 1,
  });
  await flush();
  const released = await evaluate('window.y901Dev.snapshot()');
  check(
    released.debug?.input?.mouseUp === blurred.debug.input.mouseUp &&
      released.debug?.input?.pointerCancel === blurred.debug.input.pointerCancel,
    'late mouse release after blur cancellation was not ignored',
  );

  await evaluate("window.dispatchEvent(new Event('focus'))");
  await flush();
  const focused = await evaluate('window.y901Dev.snapshot()');
  const activeAfterFocus = await evaluate(readActiveElementExpression());
  check(
    focused.debug?.input?.lifecycle === blurred.debug.input.lifecycle + 1,
    'window focus did not emit an activation lifecycle event',
  );
  check(
    activeAfterFocus.id === imeId && activeAfterFocus.type === 'text',
    'window focus did not restore the hidden text proxy after returning to the page',
  );
  summary.pointer = {
    pointerCancel: blurred.debug.input.pointerCancel - pointerDown.debug.input.pointerCancel,
    blurMouseUp: blurred.debug.input.mouseUp - pointerDown.debug.input.mouseUp,
    lifecycle: focused.debug.input.lifecycle - blurred.debug.input.lifecycle,
  };

  const beforeVisibility = await evaluate('window.y901Dev.snapshot()');
  const hiddenValue = await evaluate(`(() => {
    window.__y901HiddenForSmoke = true;
    Object.defineProperty(document, 'hidden', {
      configurable: true,
      get: () => window.__y901HiddenForSmoke,
    });
    document.dispatchEvent(new Event('visibilitychange'));
    return document.hidden;
  })()`);
  check(hiddenValue === true, 'visibility override did not report document.hidden=true');
  await flush();
  const hidden = await evaluate('window.y901Dev.snapshot()');
  check(
    hidden.debug?.input?.lifecycle === beforeVisibility.debug.input.lifecycle + 1,
    'hiding the document did not emit a suspend lifecycle event',
  );

  const visibleValue = await evaluate(`(() => {
    window.__y901HiddenForSmoke = false;
    document.dispatchEvent(new Event('visibilitychange'));
    return document.hidden;
  })()`);
  check(visibleValue === false, 'visibility override did not report document.hidden=false');
  await flush();
  const visible = await evaluate('window.y901Dev.snapshot()');
  check(
    visible.debug?.input?.lifecycle === hidden.debug.input.lifecycle + 1,
    'showing the document did not emit a resume lifecycle event',
  );
  const restoredHidden = await evaluate(`(() => {
    delete document.hidden;
    delete window.__y901HiddenForSmoke;
    return document.hidden;
  })()`);
  check(restoredHidden === false, 'document.hidden override was not restored');
  summary.lifecycle = {
    blur: 1,
    focus: 1,
    hidden: 1,
    visible: 1,
  };

  await evaluate('window.y901Dev.refresh()');
  const finalSnap = await evaluate('window.y901Dev.snapshot()');
  check(
    !finalSnap.debug?.lastFrame?.error,
    `final frame reported an error: \`${finalSnap.debug?.lastFrame?.error}\``,
  );
  check(
    finalSnap.debug?.frames > initialSnap.debug.frames,
    'debug runtime did not advance frames during interaction',
  );
}

async function runA11yInteraction(driver) {
  const {
    evaluate,
    check,
    flush,
    send,
    clickNode,
    summary,
  } = driver;
  const treeExpression = 'JSON.parse(window.y901TreeProbe())';
  const probes = await evaluate(`({
    tree: typeof window.y901TreeProbe,
    text: typeof window.y901TextInputProbe,
    event: typeof window.y901EventProbe,
    clipboard: typeof window.y901ClipboardProbe,
  })`);
  const missingProbes = Object.entries(probes)
    .filter(([, kind]) => kind !== 'function')
    .map(([name]) => name);
  check(
    missingProbes.length === 0,
    'a11y --interaction requires a `-DevTools -A11y` build; missing probes: ' +
      missingProbes.join(', '),
  );
  if (missingProbes.length > 0) return;
  summary.probes = Object.keys(probes).join('+');

  await clickNode(treeExpression, 'y901-canvas', 'form.email.input');
  const emailTree = await evaluate(treeExpression);
  const emailActive = await evaluate(readActiveElementExpression());
  check(
    focusedUiIdentifier(emailTree) === 'form.email.input',
    'clicking the email field did not focus form.email.input',
  );
  check(
    emailActive.id === 'y901-ime' &&
      emailActive.tag === 'INPUT' &&
      emailActive.type === 'text',
    `email focus proxy is wrong (id=${emailActive.id}, tag=${emailActive.tag}, type=${emailActive.type})`,
  );
  const emailMirrorFocused = await evaluate(`(() => {
    const node = document.querySelector('#y901-a11y [data-y901-id="form.email.input"]');
    return node?.getAttribute('data-y901-focused') || '';
  })()`);
  check(
    emailMirrorFocused === 'true',
    'ARIA mirror did not mark form.email.input as focused',
  );

  await send('Input.insertText', { text: 'abc@example.com' });
  await flush();
  const emailProbe = JSON.parse(await evaluate("window.y901TextInputProbe('form.email.input')"));
  check(
    emailProbe.text === 'abc@example.com' && emailProbe.focused === true,
    `email TextInput probe did not observe the inserted text: ${JSON.stringify(emailProbe)}`,
  );
  check(emailProbe.preedit === '', 'email TextInput probe reported stale preedit');
  const emailMirrorText = await evaluate(`(() => {
    const node = document.querySelector('#y901-a11y [data-y901-id="form.email.input"]');
    return node?.textContent?.trim() || '';
  })()`);
  check(
    emailMirrorText === 'abc@example.com',
    `ARIA mirror email value is \`${emailMirrorText}\`, expected \`abc@example.com\``,
  );
  const emailAxTree = await send('Accessibility.getFullAXTree');
  const emailBoxes = axNodes(emailAxTree, 'textbox').filter((node) => node.name?.value === '邮箱');
  check(emailBoxes.length >= 1, 'Chrome AXTree has no `邮箱` textbox after interaction');
  check(
    emailBoxes.every((node) => node.value?.value === 'abc@example.com'),
    'Chrome AXTree email value did not update after text insertion',
  );
  check(
    emailBoxes.some((node) => axProperty(node, 'focused') === true),
    'Chrome AXTree did not report the focused email textbox',
  );
  summary.email = 'typed+mirror+AXTree';

  await clickNode(treeExpression, 'y901-canvas', 'form.password.input');
  const passwordTree = await evaluate(treeExpression);
  const passwordActive = await evaluate(readActiveElementExpression());
  check(
    focusedUiIdentifier(passwordTree) === 'form.password.input',
    'clicking the password field did not focus form.password.input',
  );
  check(
    passwordActive.id === 'y901-ime' &&
      passwordActive.tag === 'INPUT' &&
      passwordActive.type === 'password',
    `password focus proxy is wrong (id=${passwordActive.id}, tag=${passwordActive.tag}, type=${passwordActive.type})`,
  );
  const passwordMirrorBefore = await evaluate(`(() => {
    const node = document.querySelector('#y901-a11y [data-y901-id="form.password.input"]');
    return {
      text: node?.textContent?.trim() || '',
      focused: node?.getAttribute('data-y901-focused') || '',
    };
  })()`);
  check(
    passwordMirrorBefore.focused === 'true' &&
      passwordMirrorBefore.text === '敏感内容已隐藏',
    'password ARIA mirror did not stay focused and redacted',
  );

  await send('Input.insertText', { text: 'typedsecret' });
  await flush();
  const passwordProbe = JSON.parse(
    await evaluate("window.y901TextInputProbe('form.password.input')"),
  );
  check(
    passwordProbe.text.includes('typedsecret') && passwordProbe.focused === true,
    'password TextInput probe did not observe the inserted text',
  );
  const passwordMirrorAfter = await evaluate(`(() => {
    const node = document.querySelector('#y901-a11y [data-y901-id="form.password.input"]');
    const mirror = document.getElementById('y901-a11y');
    return {
      text: node?.textContent?.trim() || '',
      html: mirror?.outerHTML || '',
    };
  })()`);
  check(
    passwordMirrorAfter.text === '敏感内容已隐藏',
    'password ARIA mirror text is not redacted after typing',
  );
  check(
    !passwordMirrorAfter.html.includes('typedsecret') &&
      !passwordMirrorAfter.html.includes('SENSITIVE_FORM_SECRET_901'),
    'typed or initial sensitive password leaked into the ARIA mirror',
  );
  const passwordAxTree = await send('Accessibility.getFullAXTree');
  const serializedPasswordAx = JSON.stringify(passwordAxTree);
  check(
    !serializedPasswordAx.includes('typedsecret') &&
      !serializedPasswordAx.includes('SENSITIVE_FORM_SECRET_901'),
    'typed or initial sensitive password leaked into the Chrome AXTree',
  );
  const passwordBoxes = axNodes(passwordAxTree, 'textbox').filter(
    (node) => node.name?.value === '敏感密码',
  );
  check(
    passwordBoxes.some((node) => node.value?.value === '敏感内容已隐藏'),
    'Chrome AXTree lost the redacted password placeholder after typing',
  );
  summary.password = 'type=password+mirror-redacted+AXTree-redacted';

  const clipboard = await evaluate(`(() => {
    const data = new DataTransfer();
    data.setData('text/plain', 'CLIP_BRIDGE_OK');
    const event = new ClipboardEvent('paste', {
      clipboardData: data,
      bubbles: true,
      cancelable: true,
    });
    window.dispatchEvent(event);
    return {
      value: typeof window.y901ClipboardProbe === 'function'
        ? window.y901ClipboardProbe()
        : null,
      defaultPrevented: event.defaultPrevented,
    };
  })()`);
  check(
    clipboard.defaultPrevented === true,
    'window paste bridge did not consume the ClipboardEvent',
  );
  check(
    clipboard.value === 'CLIP_BRIDGE_OK',
    `workspace clipboard cache is ${JSON.stringify(clipboard.value)}, expected \`CLIP_BRIDGE_OK\``,
  );
  summary.clipboard = 'paste-bridge';
}

const options = parseArgs(process.argv.slice(2));
const page =
  options.page === 'a11y-form'
    ? {
        pathname: '/a11y-form.html',
        pkgDir: options.a11yPkgDir,
        title: 'Y901 a11y form ready',
        screenshot: 'a11y-form.png',
      }
    : {
        pathname: '/debug.html',
        pkgDir: options.pkgDir,
        title: 'Y901 debug ready',
        screenshot: `debug-${options.expectBackend}.png`,
      };
const pkgJs = path.join(page.pkgDir, 'y901_shell.js');
const pkgWasm = path.join(page.pkgDir, 'y901_shell_bg.wasm');
if (!existsSync(pkgJs) || !existsSync(pkgWasm)) {
  fail(
    `${page.pkgDir} is missing a wasm-bindgen bundle; ` +
      (options.page === 'a11y-form'
        ? 'run `pwsh scripts/web-build.ps1 -Profile dev -A11y` first'
        : 'run `pwsh scripts/web-build.ps1 -Profile dev -DevTools` (or add `-WebGl`) first'),
  );
}
if (options.page === 'debug' && !existsSync(options.font)) {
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
const screenshotPath = path.join(options.outDir, page.screenshot);
const requestLog = [];
const server = await startServer(options, requestLog);
const address = server.address();
const port = typeof address === 'object' && address ? address.port : options.port;
const url = `http://127.0.0.1:${port}${page.pathname}`;
console.log(`[web-smoke] serving ${wwwDir} + ${page.pkgDir} at ${url}`);
console.log(`[web-smoke] chrome: ${chrome}`);
console.log(
  `[web-smoke] page: ${options.page}` +
    (options.page === 'debug' ? ` (expect backend: ${options.expectBackend})` : '') +
    (options.interaction ? ' (interaction checks enabled)' : ''),
);

let result;
let profileDir = '';
try {
  const run =
    options.page === 'a11y-form' || options.interaction
      ? runChromeCdp(chrome, url, options, screenshotPath)
      : runChrome(chrome, url, options, screenshotPath);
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
if (result.cdpError) failures.push(`Chrome DevTools failure: ${result.cdpError}`);
if (result.diagnostics) {
  for (const exception of result.diagnostics.exceptions) {
    failures.push(`browser exception: ${exception}`);
  }
  for (const error of result.diagnostics.consoleErrors) {
    failures.push(`browser console error: ${error}`);
  }
  for (const warning of result.diagnostics.consoleWarnings) {
    failures.push(`browser console warning: ${warning}`);
  }
}
if (result.interaction) {
  for (const failure of result.interaction.failures) {
    failures.push(`interaction: ${failure}`);
  }
}

const dom = result.stdout;
if (options.dumpDom) {
  writeFileSync(options.dumpDom, dom);
  console.log(`[web-smoke] DOM written to ${options.dumpDom}`);
}
if (options.dumpAx && result.axTree) {
  writeFileSync(options.dumpAx, JSON.stringify(result.axTree, null, 2));
  console.log(`[web-smoke] accessibility tree written to ${options.dumpAx}`);
}

let canvas = null;
let frameError = 'none';
let backend = options.expectBackend;
if (options.page === 'debug') {
  if (!dom.includes(`<title>${page.title}</title>`)) {
    failures.push(
      'debug.html did not reach `Y901 debug ready`; did you build www/pkg with `-Profile dev -DevTools`?',
    );
  }
  if (!/id="mount-state"[^>]*>mounted</.test(dom)) {
    failures.push('mount-state is not `mounted`');
  }
  frameError = elementText(dom, 'v-frame-error');
  if (frameError !== 'none') {
    failures.push(`frame error is \`${frameError || '<missing>'}\``);
  }
  backend = elementText(dom, 'v-renderer');
  if (backend !== options.expectBackend) {
    failures.push(
      `renderer backend is \`${backend || '<missing>'}\`, expected \`${options.expectBackend}\``,
    );
  }
  canvas = dom.match(/id="dev-canvas"[^>]*width="(\d+)"[^>]*height="(\d+)"/);
  if (!canvas || Number(canvas[1]) <= 0 || Number(canvas[2]) <= 0) {
    failures.push('canvas dimensions are missing or zero');
  }
  const statusText = elementText(dom, 'status');
  if (!/snapshot|快照/i.test(statusText) || /失败|ERROR/i.test(statusText)) {
    failures.push(`debug status is not a successful snapshot: \`${statusText || '<missing>'}\``);
  }
} else {
  if (!dom.includes(`<title>${page.title}</title>`)) {
    failures.push(
      'a11y-form.html did not reach `Y901 a11y form ready`; ' +
        'did you build www/pkg-a11y with `-Profile dev -A11y`?',
    );
  }
  const a11yCanvas = dom.match(/id="y901-canvas"[^>]*width="(\d+)"[^>]*height="(\d+)"/);
  if (!a11yCanvas || Number(a11yCanvas[1]) <= 0 || Number(a11yCanvas[2]) <= 0) {
    failures.push('a11y canvas dimensions are missing or zero');
  }

  const container = findTagById(dom, 'y901-a11y');
  if (!container) {
    failures.push('hidden ARIA mirror #y901-a11y is missing');
  } else {
    if (container.role !== 'application') {
      failures.push(
        `#y901-a11y role is \`${container.role || '<missing>'}\`, expected \`application\``,
      );
    }
    if (!/overflow:hidden/.test(container.style || '')) {
      failures.push('#y901-a11y is not visually hidden (missing overflow:hidden)');
    }
  }

  const live = findTagById(dom, 'y901-live');
  if (!live) {
    failures.push('live region #y901-live is missing');
  } else {
    if (live.role !== 'alert') {
      failures.push(`#y901-live role is \`${live.role || '<missing>'}\`, expected \`alert\``);
    }
    if (live['aria-live'] !== 'assertive' || live['aria-atomic'] !== 'true') {
      failures.push('#y901-live must be aria-live="assertive" aria-atomic="true"');
    }
  }

  const email = findMirrorNode(dom, 'form.email.input');
  if (!email) {
    failures.push('mirror node form.email.input is missing');
  } else {
    if (email.role !== 'textbox') failures.push('form.email.input role is not `textbox`');
    if (email['aria-label'] !== '邮箱') {
      failures.push(
        `form.email.input label is \`${email['aria-label'] || '<missing>'}\`, expected \`邮箱\``,
      );
    }
    if (email['aria-required'] !== 'true') {
      failures.push('form.email.input is missing aria-required="true"');
    }
    if (email['aria-invalid'] !== 'true') {
      failures.push('form.email.input is missing aria-invalid="true"');
    }
    if (!(email['aria-description'] || '').includes('请输入邮箱')) {
      failures.push('form.email.input is missing its error description');
    }
  }

  const phone = findMirrorNode(dom, 'form.phone.input');
  if (!phone) {
    failures.push('mirror node form.phone.input is missing');
  } else {
    if (phone.role !== 'textbox') failures.push('form.phone.input role is not `textbox`');
    if (phone['aria-label'] !== '电话') {
      failures.push(
        `form.phone.input label is \`${phone['aria-label'] || '<missing>'}\`, expected \`电话\``,
      );
    }
    if (phone['aria-required'] !== 'true') {
      failures.push('form.phone.input is missing aria-required="true"');
    }
    if (phone['aria-invalid'] !== undefined) {
      failures.push('form.phone.input must stay valid (unexpected aria-invalid)');
    }
    if (mirrorInnerText(dom, 'form.phone.input') !== '13800138000') {
      failures.push('form.phone.input does not expose its non-sensitive value');
    }
  }

  const password = findMirrorNode(dom, 'form.password.input');
  if (!password) {
    failures.push('mirror node form.password.input is missing');
  } else {
    if (password.role !== 'textbox') failures.push('form.password.input role is not `textbox`');
    if (password['aria-label'] !== '敏感密码') {
      failures.push(
        `form.password.input label is \`${password['aria-label'] || '<missing>'}\`, expected \`敏感密码\``,
      );
    }
    if (password['aria-required'] !== 'true') {
      failures.push('form.password.input is missing aria-required="true"');
    }
    if (password['aria-invalid'] !== 'true') {
      failures.push('form.password.input is missing aria-invalid="true"');
    }
    if (password['data-y901-sensitive'] !== 'true') {
      failures.push('form.password.input is not marked data-y901-sensitive="true"');
    }
    if (password['aria-description'] !== '敏感内容已隐藏') {
      failures.push('form.password.input description is not redacted');
    }
    if (mirrorInnerText(dom, 'form.password.input') !== '敏感内容已隐藏') {
      failures.push('form.password.input text is not redacted');
    }
  }

  const mirror = mirrorSubtree(dom);
  if (!mirror) {
    failures.push('unable to isolate the hidden ARIA mirror subtree');
  } else {
    if (mirror.includes('SENSITIVE_FORM_SECRET_901')) {
      failures.push('sensitive password value leaked into the ARIA mirror');
    }
    if (!mirror.includes('13800138000')) {
      failures.push('non-sensitive phone value is missing from the ARIA mirror');
    }
  }

  const table = findMirrorNode(dom, 'form-summary');
  if (!table) {
    failures.push('mirror node form-summary is missing');
  } else {
    if (table.role !== 'table') failures.push('form-summary role is not `table`');
    if (table['aria-label'] !== '校验结果') {
      failures.push(
        `form-summary label is \`${table['aria-label'] || '<missing>'}\`, expected \`校验结果\``,
      );
    }
    if (table['aria-activedescendant'] !== 'y901-a11y-form-summary_u23_r0c0') {
      failures.push(
        `form-summary aria-activedescendant is ` +
          `\`${table['aria-activedescendant'] || '<missing>'}\``,
      );
    }
    if (table['aria-description'] !== '当前单元格：第 1 行，第 1 列') {
      failures.push('form-summary is missing its active-cell description');
    }
  }
  const activeCell = findTagById(dom, 'y901-a11y-form-summary_u23_r0c0');
  if (!activeCell) {
    failures.push('active table cell y901-a11y-form-summary_u23_r0c0 is missing');
  } else if (activeCell.role !== 'cell') {
    failures.push(`active table cell role is \`${activeCell.role || '<missing>'}\`, expected \`cell\``);
  } else if (activeCell['aria-label'] !== '邮箱') {
    failures.push(
      `active table cell label is \`${activeCell['aria-label'] || '<missing>'}\`, expected \`邮箱\``,
    );
  }

  const header0 = findMirrorNode(dom, 'form-summary#hc0');
  const header1 = findMirrorNode(dom, 'form-summary#hc1');
  if (!header0 || header0.role !== 'columnheader' || header0['aria-label'] !== '字段') {
    failures.push('form-summary header cell `字段` is missing or has the wrong role/label');
  }
  if (!header1 || header1.role !== 'columnheader' || header1['aria-label'] !== '状态') {
    failures.push('form-summary header cell `状态` is missing or has the wrong role/label');
  }

  const expectedRows = [
    ['form-summary#r0', 'true', [['form-summary#r0c0', '邮箱'], ['form-summary#r0c1', '必填 / 无效']]],
    ['form-summary#r1', 'false', [['form-summary#r1c0', '电话'], ['form-summary#r1c1', '必填 / 有效']]],
    [
      'form-summary#r2',
      'false',
      [['form-summary#r2c0', '敏感密码'], ['form-summary#r2c1', '必填 / 脱敏']],
    ],
  ];
  for (const [rowId, selected, cells] of expectedRows) {
    const row = findMirrorNode(dom, rowId);
    if (!row || row.role !== 'row' || row['aria-selected'] !== selected) {
      failures.push(`table row ${rowId} is missing or has the wrong selected state`);
      continue;
    }
    for (const [cellId, label] of cells) {
      const cell = findMirrorNode(dom, cellId);
      if (!cell || cell.role !== 'cell' || cell['aria-label'] !== label) {
        failures.push(`table cell ${cellId} is missing or has the wrong role/label`);
      }
    }
  }

  if (!result.axTree) {
    failures.push('Chrome accessibility tree was not collected');
  } else {
    const tree = result.axTree;
    const application = findAxNode(tree, 'application', 'Y901 application');
    if (!application) {
      failures.push('Chrome AXTree is missing the named application root');
    }

    const alerts = axNodes(tree, 'alert');
    const alert = alerts.find(
      (node) => axProperty(node, 'live') === 'assertive' && axProperty(node, 'atomic') === true,
    );
    if (!alert) {
      failures.push('Chrome AXTree is missing the assertive/atomic alert region');
    }

    const emailAx = findAxNode(tree, 'textbox', '邮箱');
    if (!emailAx) {
      failures.push('Chrome AXTree is missing the `邮箱` textbox');
    } else {
      if (emailAx.description?.value !== '请输入邮箱') {
        failures.push('Chrome AXTree `邮箱` description is not the current error text');
      }
      if (axProperty(emailAx, 'required') !== true) {
        failures.push('Chrome AXTree `邮箱` is not required');
      }
      if (axProperty(emailAx, 'invalid') !== 'true') {
        failures.push('Chrome AXTree `邮箱` is not invalid');
      }
    }

    const phoneAx = findAxNode(tree, 'textbox', '电话');
    if (!phoneAx) {
      failures.push('Chrome AXTree is missing the `电话` textbox');
    } else {
      if (phoneAx.value?.value !== '13800138000') {
        failures.push('Chrome AXTree `电话` does not expose its non-sensitive value');
      }
      if (axProperty(phoneAx, 'required') !== true) {
        failures.push('Chrome AXTree `电话` is not required');
      }
      const invalid = axProperty(phoneAx, 'invalid');
      if (invalid !== undefined && invalid !== 'false') {
        failures.push('Chrome AXTree `电话` is unexpectedly invalid');
      }
    }

    const passwordAx = findAxNode(tree, 'textbox', '敏感密码');
    if (!passwordAx) {
      failures.push('Chrome AXTree is missing the `敏感密码` textbox');
    } else {
      if (passwordAx.value?.value !== '敏感内容已隐藏') {
        failures.push('Chrome AXTree `敏感密码` value is not redacted');
      }
      if (passwordAx.description?.value !== '敏感内容已隐藏') {
        failures.push('Chrome AXTree `敏感密码` description is not redacted');
      }
      if (axProperty(passwordAx, 'required') !== true) {
        failures.push('Chrome AXTree `敏感密码` is not required');
      }
      if (axProperty(passwordAx, 'invalid') !== 'true') {
        failures.push('Chrome AXTree `敏感密码` is not invalid');
      }
    }

    if (JSON.stringify(tree).includes('SENSITIVE_FORM_SECRET_901')) {
      failures.push('sensitive password value leaked into the Chrome AXTree');
    }

    const tableAx = findAxNode(tree, 'table', '校验结果');
    if (!tableAx) {
      failures.push('Chrome AXTree is missing the `校验结果` table');
    } else {
      if (tableAx.description?.value !== '当前单元格：第 1 行，第 1 列') {
        failures.push('Chrome AXTree table description is not the current active cell');
      }
      const activeDescendant = axProperty(tableAx, 'activedescendant');
      const activeId = activeDescendant?.relatedNodes?.[0]?.idref;
      if (activeId !== 'y901-a11y-form-summary_u23_r0c0') {
        failures.push(
          `Chrome AXTree table active descendant is \`${activeId || '<missing>'}\``,
        );
      }
    }

    const columnHeaders = axNodes(tree, 'columnheader').map((node) => node.name?.value || '');
    for (const expected of ['字段', '状态']) {
      if (!columnHeaders.includes(expected)) {
        failures.push(`Chrome AXTree is missing column header \`${expected}\``);
      }
    }
    const rows = axNodes(tree, 'row');
    if (rows.length !== 4) {
      failures.push(`Chrome AXTree has ${rows.length} rows, expected 4`);
    }
    const expectedCells = new Set([
      '邮箱',
      '必填 / 无效',
      '电话',
      '必填 / 有效',
      '敏感密码',
      '必填 / 脱敏',
    ]);
    const cells = axNodes(tree, 'cell').map((node) => node.name?.value || '');
    for (const expected of expectedCells) {
      if (!cells.includes(expected)) {
        failures.push(`Chrome AXTree is missing cell \`${expected}\``);
      }
    }
    if (cells.length !== expectedCells.size) {
      failures.push(`Chrome AXTree has ${cells.length} cells, expected ${expectedCells.size}`);
    }
  }
}

const requiredAssets =
  options.page === 'debug'
    ? ['/debug.html', '/pkg/y901_shell.js', '/pkg/y901_shell_bg.wasm', '/fonts/default.ttf']
    : ['/a11y-form.html', '/pkg-a11y/y901_shell.js', '/pkg-a11y/y901_shell_bg.wasm'];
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
const minimumScreenshotBytes = options.page === 'debug' ? 10_000 : 2_000;
if (screenshotBytes < minimumScreenshotBytes) {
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
    if (!options.dumpDom) {
      const domPath = path.join(options.outDir, `dom-${options.page}.html`);
      try {
        writeFileSync(domPath, dom);
        console.error(`[web-smoke] full DOM written to ${domPath}`);
      } catch {
        // The DOM excerpt above is still enough to start debugging.
      }
    }
  }
  process.exit(1);
}

if (options.page === 'debug') {
  const canvasText = canvas ? `${canvas[1]}x${canvas[2]}` : '?';
  console.log(
    `[web-smoke] OK title="Y901 debug ready" mount=mounted backend=${backend} ` +
      `canvas=${canvasText} frame_error=${frameError}`,
  );
  console.log(
    `[web-smoke] assets: debug=200 js=200 wasm=200 font=200 ` +
      `screenshot=${screenshotPath} (${screenshotBytes} bytes)`,
  );
} else {
  console.log(
    `[web-smoke] OK page=a11y-form title="Y901 a11y form ready" mirror=application ` +
      `live=alert sensitive=redacted screenshot=${screenshotPath} (${screenshotBytes} bytes)`,
  );
  console.log('[web-smoke] assets: html=200 js=200 wasm=200');
}
if (result.interaction) {
  console.log(`[web-smoke] interaction: ${JSON.stringify(result.interaction.summary)}`);
}
