#!/usr/bin/env node
// Native Safari acceptance for the production Workbench Web bundle.
//
// This is deliberately not Playwright WebKit. It drives Apple's real
// safaridriver over W3C WebDriver, serves examples/workbench/web locally, and
// checks the release bundle's ARIA DOM, canvas pixels and Ctrl+K focus return.
//
// Usage on macOS:
//   sudo /usr/bin/safaridriver --enable
//   node scripts/web-safari-smoke.mjs --start-driver \
//     --output-dir=target/web-safari
//
// On a machine without Safari, run the dependency-free self-test:
//   node scripts/web-safari-smoke.mjs --self-test
//
// Exit codes: 0 = pass; 1 = failure or missing Safari session. There is no
// SKIP mode: a release gate must not turn "Safari could not run" into green.

import { spawn, spawnSync } from 'node:child_process';
import { createServer } from 'node:http';
import {
  mkdir,
  mkdtemp,
  readFile,
  rm,
  writeFile,
} from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, extname, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { computeBundleHash } from './bundle-hash.mjs';
import { encodePng, inspectPng } from './png-evidence.mjs';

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

const root = resolve(ARG.get('root') ?? 'examples/workbench/web');
const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const pagePath = ARG.get('page') ?? 'index.html?profile=release';
const outputDir = resolve(ARG.get('output-dir') ?? 'target/web-safari');
const timeoutMs = Number(ARG.get('timeout-ms') ?? '45000');
const startDriver = ARG.get('start-driver') === '1';
const driverCommand = ARG.get('driver-command') ?? '/usr/bin/safaridriver';
const driverPort = Number(
  ARG.get('driver-port') ?? String(4444 + Math.floor(Math.random() * 400))
);
const driverUrl = (
  ARG.get('driver-url') ?? `http://127.0.0.1:${driverPort}`
).replace(/\/+$/, '');
const selfTest = ARG.get('self-test') === '1';
const allowNonReleaseSession = ARG.get('allow-non-release-session') === '1';
const sourceCommit = String(
  ARG.get('commit') ?? process.env.GITHUB_SHA ?? ''
).trim();
const workflowRunId = String(
  ARG.get('run-id') ?? process.env.GITHUB_RUN_ID ?? 'local'
).trim();
const workflowRunAttempt = String(
  ARG.get('run-attempt') ?? process.env.GITHUB_RUN_ATTEMPT ?? '0'
).trim();
const executionSource =
  process.env.GITHUB_ACTIONS === 'true' ? 'github-actions' : 'local';
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

const REQUIRED_IDS = [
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
const DEBUG_EXPORTS = [
  'y901_clipboard_probe',
  'y901_renderer_probe',
  'y901_renderer_probe_for',
  'y901_event_probe',
  'y901_event_probe_for',
  'y901_tree_probe',
  'y901_tree_probe_for',
  'y901_tree_action_for',
  'y901_debug_snapshot',
  'y901_debug_snapshot_for',
  'y901_debug_bundle',
  'y901_debug_bundle_for',
  'y901_text_input_probe',
  'y901_text_input_probe_for',
  'y901_text_area_probe',
  'y901_text_area_probe_for',
];

const MIME = new Map([
  ['.html', 'text/html; charset=utf-8'],
  ['.js', 'text/javascript; charset=utf-8'],
  ['.mjs', 'text/javascript; charset=utf-8'],
  ['.wasm', 'application/wasm'],
  ['.json', 'application/json; charset=utf-8'],
  ['.css', 'text/css; charset=utf-8'],
  ['.png', 'image/png'],
  ['.svg', 'image/svg+xml'],
  ['.woff2', 'font/woff2'],
]);

function assert(condition, message) {
  if (!condition) throw new Error(message);
}

function sendJson(response, status, value) {
  response.writeHead(status, {
    'content-type': 'application/json; charset=utf-8',
    'cache-control': 'no-store',
  });
  response.end(JSON.stringify(value));
}

function singleLine(value) {
  return String(value ?? '')
    .replace(/[\r\n]+/g, ' ')
    .trim();
}

function toPosix(value) {
  return String(value).split(sep).join('/');
}

function readGitProvenance(repo) {
  const headResult = spawnSync('git', ['-C', repo, 'rev-parse', 'HEAD'], {
    encoding: 'utf8',
    windowsHide: true,
  });
  const statusResult = spawnSync('git', ['-C', repo, 'status', '--porcelain'], {
    encoding: 'utf8',
    windowsHide: true,
  });
  const head =
    headResult.status === 0 ? String(headResult.stdout ?? '').trim() : '';
  const statusText =
    statusResult.status === 0 ? String(statusResult.stdout ?? '') : '';
  const dirtyLines = statusText
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);
  return {
    available:
      headResult.status === 0 &&
      statusResult.status === 0 &&
      /^[0-9a-f]{40}$/i.test(head),
    head,
    worktreeDirty: dirtyLines.length,
    error: singleLine(
      headResult.stderr || statusResult.stderr || headResult.error || ''
    ),
  };
}

function readBundleProvenance(bundleRoot, repo) {
  const computed = computeBundleHash(bundleRoot);
  const relativeRoot = toPosix(relative(repo, bundleRoot));
  return {
    schema: computed.schema,
    root: relativeRoot === '' ? '.' : relativeRoot,
    hash: computed.hash,
    files: computed.files,
  };
}

async function createStaticServer(rootDir) {
  const rootPath = resolve(rootDir);
  const server = createServer(async (request, response) => {
    try {
      const requestUrl = new URL(request.url ?? '/', 'http://127.0.0.1');
      let pathname = decodeURIComponent(requestUrl.pathname);
      if (pathname.endsWith('/')) pathname += 'index.html';
      const candidate = resolve(rootPath, `.${pathname}`);
      if (candidate !== rootPath && !candidate.startsWith(rootPath + sep)) {
        response.writeHead(403, { 'content-type': 'text/plain; charset=utf-8' });
        response.end('forbidden');
        return;
      }
      let data;
      try {
        data = await readFile(candidate);
      } catch {
        response.writeHead(404, { 'content-type': 'text/plain; charset=utf-8' });
        response.end('not found');
        return;
      }
      response.writeHead(200, {
        'content-type':
          MIME.get(extname(candidate).toLowerCase()) ?? 'application/octet-stream',
        'cache-control': 'no-store',
      });
      response.end(data);
    } catch (error) {
      response.writeHead(500, { 'content-type': 'text/plain; charset=utf-8' });
      response.end(`server error: ${singleLine(error?.message ?? error)}`);
    }
  });
  await new Promise((resolveReady, rejectReady) => {
    server.once('error', rejectReady);
    server.listen(0, '127.0.0.1', resolveReady);
  });
  const address = server.address();
  assert(address && typeof address === 'object', 'static server address missing');
  return {
    port: address.port,
    close: () =>
      new Promise((resolveClose) => {
        server.close(() => resolveClose());
        server.closeAllConnections?.();
      }),
  };
}

function startSafariDriver(command, port) {
  const child = spawn(command, ['--port', String(port)], {
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let log = '';
  child.stdout.setEncoding('utf8');
  child.stderr.setEncoding('utf8');
  child.stdout.on('data', (chunk) => {
    log += chunk;
  });
  child.stderr.on('data', (chunk) => {
    log += chunk;
  });
  child.on('error', (error) => {
    log += `spawn error: ${error.message}\n`;
  });
  return {
    child,
    log: () => log,
  };
}

function createWebDriver(baseUrl) {
  async function request(method, path, body, requestTimeoutMs = 15000) {
    const response = await fetch(`${baseUrl}${path}`, {
      method,
      headers: body === undefined ? undefined : { 'content-type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body),
      signal: AbortSignal.timeout(requestTimeoutMs),
    });
    const text = await response.text();
    let parsed = null;
    if (text) {
      try {
        parsed = JSON.parse(text);
      } catch {
        parsed = { value: { error: 'invalid-json', message: text } };
      }
    }
    const value = parsed?.value;
    if (!response.ok || value?.error) {
      throw new Error(
        `${method} ${path} -> HTTP ${response.status}: ` +
          `${singleLine(value?.message ?? text ?? 'empty response')}`
      );
    }
    return value;
  }

  return { request };
}

async function waitForDriver(client, deadline, driver) {
  let last = '';
  while (Date.now() < deadline) {
    if (driver && driver.child.exitCode !== null) {
      throw new Error(
        `safaridriver exited ${driver.child.exitCode} before becoming ready: ` +
          singleLine(driver.log())
      );
    }
    try {
      const status = await client.request('GET', '/status');
      if (status?.ready !== false) return status;
      last = singleLine(status?.message);
    } catch (error) {
      last = singleLine(error?.message ?? error);
    }
    await sleep(100);
  }
  throw new Error(
    `safaridriver did not become ready within ${timeoutMs}ms: ${last || 'no status'}`
  );
}

async function executeScript(client, sessionId, script) {
  return client.request('POST', `/session/${sessionId}/execute/sync`, {
    // W3C WebDriver wraps `script` in a function body; a bare IIFE expression
    // evaluates but returns null. SafariDriver follows the spec strictly.
    script: `return (${script});`,
    args: [],
  });
}

const PAGE_STATE_EXPRESSION = `(() => ({
  ready: window.y901WorkbenchReady === true,
  title: document.title,
  readyState: document.readyState,
  href: location.href
}))()`;

const DOM_EXPRESSION = `(() => {
  const root = document.getElementById('y901-a11y');
  const requiredIds = ${JSON.stringify(REQUIRED_IDS)};
  const byId = (id) =>
    root?.querySelector('[data-y901-id="' + id + '"]') || null;
  const nodes = {};
  const missing = [];
  for (const id of requiredIds) {
    const node = byId(id);
    if (!node) {
      missing.push(id);
      nodes[id] = { found: false };
      continue;
    }
    nodes[id] = {
      found: true,
      role: node.getAttribute('role') || '',
      focused: node.getAttribute('data-y901-focused') === 'true',
      ariaHidden: node.getAttribute('aria-hidden') || ''
    };
  }
  const active = document.activeElement;
  const canvas = document.getElementById('y901-canvas');
  const activeId = active?.id || '';
  return {
    containerFound: Boolean(root),
    missing,
    nodes,
    windowToolbarPresent: Boolean(byId('workbench.window-toolbar')),
    activeElement: {
      id: activeId,
      tag: active?.tagName || '',
      inA11y: Boolean(root?.contains(active))
    },
    runtimeFocus:
      active === canvas ||
      activeId === 'y901-ime' ||
      activeId.startsWith('y901-ime-') ||
      Boolean(active?.hasAttribute?.('data-y901-focus-proxy')) ||
      Boolean(active?.hasAttribute?.('data-y901-editable-owner')),
    focusedIds: Array.from(
      root?.querySelectorAll('[data-y901-focused="true"]') || []
    ).map((node) => node.getAttribute('data-y901-id') || '')
  };
})()`;

const RELEASE_SURFACE_EXPRESSION = `(() => {
  const module = window.y901Workbench;
  const names = ${JSON.stringify(DEBUG_EXPORTS)};
  const exports = {};
  for (const name of names) exports[name] = typeof module?.[name];
  return {
    modulePresent: Boolean(module),
    leakedExports: Object.entries(exports)
      .filter(([, type]) => type !== 'undefined')
      .map(([name, type]) => name + ':' + type),
    debugNamespaceExports: Object.keys(module || {}).filter(
      (name) =>
        name.startsWith('y901_debug_') ||
        name.startsWith('y901_renderer_probe') ||
        name.startsWith('y901_event_probe') ||
        name.startsWith('y901_tree_probe') ||
        name.startsWith('y901_tree_action') ||
        name.startsWith('y901_clipboard_probe') ||
        name.startsWith('y901_text_input_probe') ||
        name.startsWith('y901_text_area_probe')
    ),
    leakedBridges: [
      ['y901TreeProbe', typeof window.y901TreeProbe],
      ['y901DebugSnapshot', typeof window.y901DebugSnapshot],
      ['y901DebugBundle', typeof window.y901DebugBundle],
      ['y901RendererProbe', typeof window.y901RendererProbe],
      ['y901EventProbe', typeof window.y901EventProbe]
    ].filter(([, type]) => type !== 'undefined')
  };
})()`;

const PIXEL_EXPRESSION = `(() => {
  const canvas = document.getElementById('y901-canvas');
  if (!canvas) return { error: 'missing canvas' };
  const ctx = canvas.getContext('2d');
  if (!ctx) return { error: 'missing 2d context' };
  const data = ctx.getImageData(0, 0, canvas.width, canvas.height).data;
  const base = [data[0], data[1], data[2], data[3]];
  const colors = new Set();
  let nonBackground = 0;
  let sampled = 0;
  for (let i = 0; i < data.length; i += 4 * 7) {
    sampled++;
    const key = (data[i] << 16) | (data[i + 1] << 8) | data[i + 2];
    if (colors.size < 64) colors.add(key);
    if (
      Math.abs(data[i] - base[0]) > 8 ||
      Math.abs(data[i + 1] - base[1]) > 8 ||
      Math.abs(data[i + 2] - base[2]) > 8 ||
      Math.abs(data[i + 3] - base[3]) > 8
    ) {
      nonBackground++;
    }
  }
  return {
    width: canvas.width,
    height: canvas.height,
    sampled,
    colors: colors.size,
    nonBackground
  };
})()`;

const PALETTE_ARIA_EXPRESSION = `(() => {
  const byId = (id) =>
    document.querySelector('[data-y901-id="' + id + '"]');
  const dialog = byId('workbench.palette');
  const search = byId('workbench.palette#search');
  const listbox = byId('workbench.palette#listbox');
  return {
    dialogRole: dialog?.getAttribute('role') || '',
    searchRole: search?.getAttribute('role') || '',
    listboxRole: listbox?.getAttribute('role') || '',
    listboxParent: listbox?.parentElement?.getAttribute('data-y901-id') || '',
    dialogActive: dialog?.getAttribute('aria-activedescendant') || '',
    listboxActive: listbox?.getAttribute('aria-activedescendant') || '',
    directOptions: dialog
      ? dialog.querySelectorAll(':scope > [role="option"]').length
      : -1,
    listboxOptions: listbox
      ? listbox.querySelectorAll(':scope > [role="option"]').length
      : -1
  };
})()`;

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

function requiredNodesOk(state) {
  return Boolean(
    state &&
      state.containerFound === true &&
      Array.isArray(state.missing) &&
      state.missing.length === 0 &&
      REQUIRED_IDS.every((id) => {
        const node = state.nodes?.[id];
        return (
          node?.found === true &&
          node.role === EXPECTED_ROLES[id] &&
          String(node.ariaHidden).toLowerCase() !== 'true'
        );
      })
  );
}

function releaseSurfaceOk(state) {
  return Boolean(
    state &&
      state.modulePresent &&
      state.leakedExports.length === 0 &&
      state.debugNamespaceExports.length === 0 &&
      state.leakedBridges.length === 0
  );
}

function focusReturned(before, after) {
  return Boolean(
    before &&
      after &&
      after.runtimeFocus &&
      (before.focusedIds.length === 0 ||
        before.focusedIds.every((id) => after.focusedIds.includes(id)))
  );
}

async function waitFor(description, fn, predicate) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      last = await fn();
      if (predicate(last)) return last;
    } catch (error) {
      lastError = singleLine(error?.message ?? error);
    }
    await sleep(100);
  }
  throw new Error(
    `${description} timed out; last=${JSON.stringify(last)}; ` +
      `lastError=${lastError || 'none'}`
  );
}

async function saveScreenshot(client, sessionId, path) {
  const data = await client.request('GET', `/session/${sessionId}/screenshot`);
  assert(typeof data === 'string' && data.length > 1024, 'Safari screenshot empty');
  const png = Buffer.from(data, 'base64');
  let meta;
  try {
    meta = inspectPng(png);
  } catch (error) {
    throw new Error(`Safari screenshot is not a valid PNG: ${error.message}`);
  }
  await writeFile(path, png);
  return {
    bytes: png.length,
    sha256: meta.sha256,
    width: meta.width,
    height: meta.height,
  };
}

async function sendCtrlK(client, sessionId) {
  await client.request('POST', `/session/${sessionId}/actions`, {
    actions: [
      {
        type: 'key',
        id: 'keyboard',
        actions: [
          { type: 'keyDown', value: '\uE009' },
          { type: 'keyDown', value: 'k' },
          { type: 'keyUp', value: 'k' },
          { type: 'keyUp', value: '\uE009' },
        ],
      },
    ],
  });
}

function mockDomState(index) {
  const nodes = {};
  for (const id of REQUIRED_IDS) {
    nodes[id] = {
      found: true,
      role: EXPECTED_ROLES[id],
      focused: false,
      ariaHidden: '',
    };
  }
  const state = {
    containerFound: true,
    missing: [],
    nodes,
    windowToolbarPresent: false,
    activeElement: {
      id: 'y901-canvas',
      tag: 'CANVAS',
      inA11y: false,
    },
    runtimeFocus: false,
    focusedIds: [],
  };
  if (index >= 2) {
    state.runtimeFocus = true;
    state.focusedIds = ['workbench.table'];
  }
  if (index === 3) {
    state.nodes['workbench.palette'].focused = true;
    state.activeElement = {
      id: 'workbench.palette#search',
      tag: 'INPUT',
      inA11y: true,
    };
    state.focusedIds = ['workbench.palette#search'];
  }
  return state;
}

async function createMockSafariDriver({
  failSession = false,
  browserName = 'safari',
} = {}) {
  const calls = [];
  let domCalls = 0;
  let pageUrl = 'http://127.0.0.1/mock';
  const server = createServer(async (request, response) => {
    let bodyText = '';
    try {
      for await (const chunk of request) bodyText += chunk;
    } catch {
      bodyText = '';
    }
    let body = null;
    if (bodyText) {
      try {
        body = JSON.parse(bodyText);
      } catch {
        sendJson(response, 400, {
          value: { error: 'invalid argument', message: 'mock body is not JSON' },
        });
        return;
      }
    }
    const pathname = new URL(
      request.url ?? '/',
      'http://127.0.0.1'
    ).pathname;
    calls.push(`${request.method} ${pathname}`);
    if (request.method === 'GET' && pathname === '/status') {
      sendJson(response, 200, {
        value: { ready: true, message: 'mock SafariDriver ready' },
      });
      return;
    }
    if (request.method === 'POST' && pathname === '/session') {
      if (failSession) {
        sendJson(response, 500, {
          value: {
            error: 'session not created',
            message: 'mock SafariDriver cannot create a session',
          },
        });
      } else {
        sendJson(response, 200, {
          value: {
            sessionId: 'mock-session',
            capabilities: {
              browserName,
              browserVersion: 'mock-27.2',
              platformName: 'macOS',
            },
          },
        });
      }
      return;
    }
    if (!pathname.startsWith('/session/mock-session')) {
      sendJson(response, 404, {
        value: {
          error: 'unknown command',
          message: `mock ${request.method} ${pathname}`,
        },
      });
      return;
    }
    if (request.method === 'POST' && pathname === '/session/mock-session/url') {
      pageUrl = String(body?.url ?? pageUrl);
      sendJson(response, 200, { value: null });
      return;
    }
    if (
      request.method === 'POST' &&
      pathname === '/session/mock-session/execute/sync'
    ) {
      const script = String(body?.script ?? '');
      if (script.includes('window.y901WorkbenchReady')) {
        sendJson(response, 200, {
          value: {
            ready: true,
            title: 'Y901 mock workbench',
            readyState: 'complete',
            href: pageUrl,
          },
        });
        return;
      }
      if (script.includes('focusedIds')) {
        domCalls += 1;
        sendJson(response, 200, { value: mockDomState(domCalls) });
        return;
      }
      if (script.includes('leakedBridges')) {
        sendJson(response, 200, {
          value: {
            modulePresent: true,
            leakedExports: [],
            debugNamespaceExports: [],
            leakedBridges: [],
          },
        });
        return;
      }
      if (script.includes('getImageData')) {
        sendJson(response, 200, {
          value: {
            width: 1200,
            height: 800,
            sampled: 5000,
            colors: 16,
            nonBackground: 500,
          },
        });
        return;
      }
      if (script.includes('listboxOptions')) {
        sendJson(response, 200, {
          value: {
            dialogRole: 'dialog',
            searchRole: 'textbox',
            listboxRole: 'listbox',
            listboxParent: 'workbench.palette',
            dialogActive: '',
            listboxActive: 'workbench.palette#option0',
            directOptions: 0,
            listboxOptions: 4,
          },
        });
        return;
      }
      sendJson(response, 500, {
        value: {
          error: 'unknown command',
          message:
            'mock execute/sync does not understand script: ' +
            singleLine(script),
        },
      });
      return;
    }
    if (
      request.method === 'POST' &&
      pathname === '/session/mock-session/element'
    ) {
      sendJson(response, 200, {
        value: {
          'element-6066-11e4-a52e-4f735466cecf': 'mock-canvas',
        },
      });
      return;
    }
    if (
      request.method === 'POST' &&
      pathname === '/session/mock-session/element/mock-canvas/click'
    ) {
      sendJson(response, 200, { value: null });
      return;
    }
    if (
      request.method === 'POST' &&
      pathname === '/session/mock-session/actions'
    ) {
      sendJson(response, 200, { value: null });
      return;
    }
    if (
      request.method === 'GET' &&
      pathname === '/session/mock-session/screenshot'
    ) {
      sendJson(response, 200, {
        value: encodePng({
          width: 1200,
          height: 800,
          seed: 10 + domCalls,
        }).toString('base64'),
      });
      return;
    }
    if (
      request.method === 'DELETE' &&
      pathname === '/session/mock-session'
    ) {
      sendJson(response, 200, { value: null });
      return;
    }
    if (
      request.method === 'POST' &&
      pathname === '/session/mock-session/timeouts'
    ) {
      sendJson(response, 200, { value: null });
      return;
    }
    if (
      request.method === 'POST' &&
      pathname === '/session/mock-session/window/rect'
    ) {
      sendJson(response, 200, { value: null });
      return;
    }
    sendJson(response, 404, {
      value: {
        error: 'unknown command',
        message: `mock unhandled ${request.method} ${pathname}`,
      },
    });
  });
  await new Promise((resolveReady, rejectReady) => {
    server.once('error', rejectReady);
    server.listen(0, '127.0.0.1', resolveReady);
  });
  const address = server.address();
  assert(address && typeof address === 'object', 'mock driver address missing');
  return {
    url: `http://127.0.0.1:${address.port}`,
    calls,
    close: () =>
      new Promise((resolveClose) => {
        server.close(() => resolveClose());
        server.closeAllConnections?.();
      }),
  };
}

function runNodeChild(args, timeoutMs) {
  return new Promise((resolveChild, rejectChild) => {
    const child = spawn(process.execPath, args, {
      stdio: ['ignore', 'pipe', 'pipe'],
      windowsHide: true,
    });
    let stdout = '';
    let stderr = '';
    child.stdout.setEncoding('utf8');
    child.stderr.setEncoding('utf8');
    child.stdout.on('data', (chunk) => {
      stdout += chunk;
    });
    child.stderr.on('data', (chunk) => {
      stderr += chunk;
    });
    let timedOut = false;
    const timer = setTimeout(() => {
      timedOut = true;
      child.kill('SIGKILL');
    }, timeoutMs);
    child.on('error', (error) => {
      clearTimeout(timer);
      rejectChild(error);
    });
    child.on('close', (code, signal) => {
      clearTimeout(timer);
      if (timedOut) {
        rejectChild(
          new Error(
            `mock Safari child timed out after ${timeoutMs}ms; ` +
              `stdout=${singleLine(stdout)}; ` +
              `stderr=${singleLine(stderr)}`
          )
        );
        return;
      }
      resolveChild({ code, signal, stdout, stderr });
    });
  });
}

async function runMockWebDriverSelfTest() {
  const scriptPath = fileURLToPath(import.meta.url);
  const outputDir = await mkdtemp(join(tmpdir(), 'y901-safari-mock-'));
  const driver = await createMockSafariDriver();
  try {
    const result = await runNodeChild(
      [
        scriptPath,
        `--root=${root}`,
        `--output-dir=${outputDir}`,
        `--driver-url=${driver.url}`,
        '--timeout-ms=15000',
        '--commit=0123456789abcdef0123456789abcdef01234567',
        '--run-id=mock-run',
        '--run-attempt=1',
        '--allow-non-release-session',
      ],
      20000
    );
    assert(
      result.code === 0,
      `mock Safari success run exited ${result.code ?? result.signal}; ` +
        `stdout=${singleLine(result.stdout)}; ` +
        `stderr=${singleLine(result.stderr)}`
    );
    assert(
      result.stdout.includes('SAFARI_SMOKE_RESULT='),
      'mock Safari success run did not print SAFARI_SMOKE_RESULT'
    );
    assert(
      result.stdout.includes('[safari-smoke] PASS'),
      'mock Safari success run did not print PASS'
    );
    const resultJson = JSON.parse(
      await readFile(join(outputDir, 'safari-workbench-result.json'), 'utf8')
    );
    assert(
      resultJson.mode === 'safari-workbench-release' &&
        String(resultJson.browserName).toLowerCase() === 'safari' &&
        resultJson.commit ===
          '0123456789abcdef0123456789abcdef01234567' &&
        resultJson.runId === 'mock-run' &&
        resultJson.git &&
        resultJson.git.available === true &&
        Number.isInteger(resultJson.git.worktreeDirty) &&
        resultJson.bundle &&
        resultJson.bundle.root === 'examples/workbench/web' &&
        /^[0-9a-f]{64}$/.test(resultJson.bundle.hash) &&
        resultJson.bundle.files > 0 &&
        resultJson.debugSurfaceAbsent === true &&
        resultJson.focusReturned === true &&
        resultJson.screenshots.initial.bytes > 1024 &&
        resultJson.screenshots.final.bytes > 1024 &&
        /^[0-9a-f]{64}$/.test(resultJson.screenshots.initial.sha256) &&
        /^[0-9a-f]{64}$/.test(resultJson.screenshots.final.sha256) &&
        resultJson.screenshots.initial.width > 0 &&
        resultJson.screenshots.final.height > 0 &&
      'mock Safari result JSON is incomplete'
    );
    await readFile(join(outputDir, 'safari-workbench-initial.png'));
    await readFile(join(outputDir, 'safari-workbench-final.png'));
    const evidenceCheck = await runNodeChild(
      [
        fileURLToPath(
          new URL('./check-safari-evidence.mjs', import.meta.url)
        ),
        `--dir=${outputDir}`,
      ],
      10000
    );
    assert(
      evidenceCheck.code === 1,
      'mock Safari evidence unexpectedly satisfied the release contract'
    );
    assert(
      `${evidenceCheck.stdout}${evidenceCheck.stderr}`.includes(
        'browserVersion is a mock'
      ),
      'mock Safari evidence failed for the wrong reason'
    );
    assert(
      driver.calls.includes('POST /session/mock-session/actions'),
      'mock Safari run did not send key actions'
    );
    assert(
      driver.calls.includes('DELETE /session/mock-session'),
      'mock Safari run did not delete the session'
    );
  } finally {
    await driver.close();
    await rm(outputDir, { recursive: true, force: true });
  }

  const failureDir = await mkdtemp(join(tmpdir(), 'y901-safari-mock-fail-'));
  const failingDriver = await createMockSafariDriver({ failSession: true });
  try {
    const failed = await runNodeChild(
      [
        scriptPath,
        `--root=${root}`,
        `--output-dir=${failureDir}`,
        `--driver-url=${failingDriver.url}`,
        '--timeout-ms=15000',
        '--commit=0123456789abcdef0123456789abcdef01234567',
        '--run-id=mock-run',
        '--run-attempt=1',
        '--allow-non-release-session',
      ],
      20000
    );
    assert(
      failed.code !== 0,
      `mock Safari failure run unexpectedly passed; ` +
        `stdout=${singleLine(failed.stdout)}`
    );
    assert(
      failed.stderr.includes('[safari-smoke] FAIL'),
      'mock Safari failure run did not print FAIL'
    );
    const failure = JSON.parse(
      await readFile(join(failureDir, 'safari-workbench-failure.json'), 'utf8')
    );
    assert(
      failure.mode === 'safari-workbench-release' &&
        failure.error.includes('mock SafariDriver cannot create a session'),
      'mock Safari failure JSON is incomplete'
    );
    assert(
      !failingDriver.calls.includes('DELETE /session/mock-session'),
      'mock Safari failure run should not invent a session id'
    );
  } finally {
    await failingDriver.close();
    await rm(failureDir, { recursive: true, force: true });
  }

  const wrongBrowserDir = await mkdtemp(
    join(tmpdir(), 'y901-safari-mock-wrong-browser-')
  );
  const wrongBrowserDriver = await createMockSafariDriver({
    browserName: 'chrome',
  });
  try {
    const wrongBrowser = await runNodeChild(
      [
        scriptPath,
        `--root=${root}`,
        `--output-dir=${wrongBrowserDir}`,
        `--driver-url=${wrongBrowserDriver.url}`,
        '--timeout-ms=15000',
        '--commit=0123456789abcdef0123456789abcdef01234567',
        '--run-id=mock-run',
        '--run-attempt=1',
        '--allow-non-release-session',
      ],
      20000
    );
    assert(
      wrongBrowser.code !== 0,
      'mock Chrome session must not satisfy the Safari gate'
    );
    const failure = JSON.parse(
      await readFile(
        join(wrongBrowserDir, 'safari-workbench-failure.json'),
        'utf8'
      )
    );
    assert(
      failure.error.includes('WebDriver session is not Safari'),
      'wrong-browser failure did not identify the Safari capability check'
    );
  } finally {
    await wrongBrowserDriver.close();
    await rm(wrongBrowserDir, { recursive: true, force: true });
  }
}

async function runSelfTest() {
  assert(
    paletteAriaOk({
      dialogRole: 'dialog',
      searchRole: 'textbox',
      listboxRole: 'listbox',
      listboxParent: 'workbench.palette',
      dialogActive: '',
      listboxActive: 'workbench.palette#option0',
      directOptions: 0,
      listboxOptions: 4,
    }),
    'paletteAriaOk rejected a valid palette'
  );
  assert(
    !paletteAriaOk({
      dialogRole: 'dialog',
      searchRole: 'textbox',
      listboxRole: 'listbox',
      listboxParent: 'workbench.palette',
      dialogActive: 'workbench.palette#option0',
      listboxActive: 'workbench.palette#option0',
      directOptions: 0,
      listboxOptions: 4,
    }),
    'paletteAriaOk accepted an active descendant on the dialog'
  );
  assert(
    requiredNodesOk(mockDomState(0)),
    'requiredNodesOk rejected a valid required-node surface'
  );
  const wrongRole = mockDomState(0);
  wrongRole.nodes['workbench.table'].role = 'group';
  assert(
    !requiredNodesOk(wrongRole),
    'requiredNodesOk accepted a wrong required-node role'
  );
  const hiddenNode = mockDomState(0);
  hiddenNode.nodes['workbench.root'].ariaHidden = 'true';
  assert(
    !requiredNodesOk(hiddenNode),
    'requiredNodesOk accepted an aria-hidden required node'
  );
  assert(
    releaseSurfaceOk({
      modulePresent: true,
      leakedExports: [],
      debugNamespaceExports: [],
      leakedBridges: [],
    }),
    'releaseSurfaceOk rejected a clean release surface'
  );
  assert(
    !releaseSurfaceOk({
      modulePresent: true,
      leakedExports: ['y901_debug_bundle:function'],
      debugNamespaceExports: [],
      leakedBridges: [],
    }),
    'releaseSurfaceOk accepted a debug export'
  );
  assert(
    !releaseSurfaceOk({
      modulePresent: true,
      leakedExports: ['y901_renderer_probe:function'],
      debugNamespaceExports: [],
      leakedBridges: [],
    }),
    'releaseSurfaceOk accepted a renderer probe export'
  );
  assert(
    !releaseSurfaceOk({
      modulePresent: true,
      leakedExports: ['y901_event_probe_for:function'],
      debugNamespaceExports: [],
      leakedBridges: [],
    }),
    'releaseSurfaceOk accepted an event probe export'
  );
  assert(
    !releaseSurfaceOk({
      modulePresent: true,
      leakedExports: ['y901_text_input_probe_for:function'],
      debugNamespaceExports: [],
      leakedBridges: [],
    }),
    'releaseSurfaceOk accepted a text input probe export'
  );
  assert(
    !releaseSurfaceOk({
      modulePresent: true,
      leakedExports: [],
      debugNamespaceExports: ['y901_clipboard_probe'],
      leakedBridges: [],
    }),
    'releaseSurfaceOk accepted a clipboard probe namespace export'
  );
  assert(
    !releaseSurfaceOk({
      modulePresent: true,
      leakedExports: [],
      debugNamespaceExports: [],
      leakedBridges: [
        'y901RendererProbe:function',
        'y901EventProbe:function',
      ],
    }),
    'releaseSurfaceOk accepted renderer/event debug bridges'
  );
  assert(
    focusReturned(
      { runtimeFocus: true, focusedIds: ['workbench.table'] },
      { runtimeFocus: true, focusedIds: ['workbench.table'] }
    ),
    'focusReturned rejected a restored focus set'
  );
  assert(
    !focusReturned(
      { runtimeFocus: true, focusedIds: ['workbench.table'] },
      { runtimeFocus: true, focusedIds: [] }
    ),
    'focusReturned accepted a lost focus set'
  );

  const server = await createStaticServer(root);
  try {
    const index = await fetch(`http://127.0.0.1:${server.port}/index.html`);
    assert(index.ok, `self-test index HTTP ${index.status}`);
    assert(
      String(index.headers.get('content-type')).startsWith('text/html'),
      'self-test index MIME mismatch'
    );
    const forbidden = await fetch(
      `http://127.0.0.1:${server.port}/..%2F..%2FCargo.toml`
    );
    assert(forbidden.status === 403, `self-test traversal HTTP ${forbidden.status}`);
  } finally {
    await server.close();
  }
  await runMockWebDriverSelfTest();
  console.log('[safari-smoke] SELF-TEST PASS');
}

async function run() {
  if (selfTest) {
    await runSelfTest();
    return;
  }

  await mkdir(outputDir, { recursive: true });
  for (const stale of [
    'safari-workbench-result.json',
    'safari-workbench-failure.json',
    'safari-workbench-initial.png',
    'safari-workbench-final.png',
    'safari-workbench-failure.png',
  ]) {
    await rm(resolve(outputDir, stale), { force: true });
  }
  const client = createWebDriver(driverUrl);
  let server = null;
  let driver = null;
  let sessionId = '';
  let resultWritten = false;
  let git = null;
  let bundle = null;

  try {
    assert(
      /^[0-9a-f]{40}$/i.test(sourceCommit),
      'Safari smoke requires GITHUB_SHA or --commit=<40-hex-commit>'
    );
    assert(workflowRunId !== '', 'Safari smoke run id is empty');
    assert(workflowRunAttempt !== '', 'Safari smoke run attempt is empty');
    git = readGitProvenance(repoRoot);
    bundle = readBundleProvenance(root, repoRoot);
    if (!allowNonReleaseSession) {
      assert(
        git.available,
        `Safari release smoke requires git provenance in ${repoRoot}: ${git.error}`
      );
      assert(
        git.head.toLowerCase() === sourceCommit.toLowerCase(),
        `Safari release smoke HEAD ${git.head} does not match --commit ${sourceCommit}`
      );
      assert(
        git.worktreeDirty === 0,
        `Safari release smoke requires WORKTREE_DIRTY=0, got ${git.worktreeDirty}`
      );
      assert(
        bundle.root === 'examples/workbench/web',
        `Safari release smoke must hash examples/workbench/web, got ${bundle.root}`
      );
    }
    server = await createStaticServer(root);
    driver = startDriver ? startSafariDriver(driverCommand, driverPort) : null;
    await waitForDriver(client, Date.now() + timeoutMs, driver);
    // Safari cold start can legitimately take longer than an ordinary command.
    const session = await client.request(
      'POST',
      '/session',
      {
        capabilities: {
          alwaysMatch: {
            browserName: 'safari',
          },
        },
      },
      Math.max(timeoutMs, 60000)
    );
    sessionId = session?.sessionId ?? '';
    assert(sessionId, 'Safari WebDriver returned no sessionId');
    const browserName = String(
      session?.capabilities?.browserName ?? ''
    );
    assert(
      browserName.toLowerCase() === 'safari',
      `WebDriver session is not Safari: ${browserName || '<missing>'}`
    );
    const browserVersion =
      session?.capabilities?.browserVersion ??
      session?.capabilities?.version ??
      'unknown';
    const platformName = session?.capabilities?.platformName ?? 'unknown';
    if (!allowNonReleaseSession) {
      assert(
        /^\d+(?:\.\d+)+/.test(browserVersion),
        `Safari WebDriver returned an unusable browserVersion: ${browserVersion}`
      );
      assert(
        /mac/i.test(platformName),
        `Safari WebDriver did not report a macOS platform: ${platformName}`
      );
    }

    for (const [path, body] of [
      ['/timeouts', { implicit: 0, pageLoad: timeoutMs, script: timeoutMs }],
      ['/window/rect', { x: 0, y: 0, width: 1200, height: 800 }],
    ]) {
      try {
        await client.request('POST', `/session/${sessionId}${path}`, body);
      } catch (error) {
        console.warn(
          `[safari-smoke] optional ${path} failed: ${singleLine(error?.message ?? error)}`
        );
      }
    }

    const pageUrl = new URL(pagePath, `http://127.0.0.1:${server.port}/`).href;
    await client.request(
      'POST',
      `/session/${sessionId}/url`,
      { url: pageUrl },
      timeoutMs
    );

    const ready = await waitFor(
      'Workbench release ready',
      () => executeScript(client, sessionId, PAGE_STATE_EXPRESSION),
      (state) => state?.ready === true
    );

    const initialDom = await waitFor(
      'Workbench release ARIA DOM',
      () => executeScript(client, sessionId, DOM_EXPRESSION),
      requiredNodesOk
    );
    assert(
      !initialDom.windowToolbarPresent,
      'Workbench release should not render the multi-window toolbar'
    );

    const releaseSurface = await executeScript(
      client,
      sessionId,
      RELEASE_SURFACE_EXPRESSION
    );
    assert(
      releaseSurfaceOk(releaseSurface),
      `release bundle leaked debug surface: ${JSON.stringify(releaseSurface)}`
    );

    const pixels = await waitFor(
      'Workbench canvas pixels',
      () => executeScript(client, sessionId, PIXEL_EXPRESSION),
      (state) =>
        state &&
        !state.error &&
        state.width > 0 &&
        state.height > 0 &&
        state.colors >= 4 &&
        state.nonBackground >= 50
    );

    const initialScreenshot = await saveScreenshot(
      client,
      sessionId,
      resolve(outputDir, 'safari-workbench-initial.png')
    );

    const canvas = await client.request('POST', `/session/${sessionId}/element`, {
      using: 'css selector',
      value: '#y901-canvas',
    });
    const canvasId =
      canvas?.['element-6066-11e4-a52e-4f735466cecf'] ?? canvas?.ELEMENT;
    assert(canvasId, 'Safari did not return the canvas element id');
    await client.request(
      'POST',
      `/session/${sessionId}/element/${encodeURIComponent(canvasId)}/click`,
      {}
    );

    const focusedBeforePalette = await waitFor(
      'Workbench runtime keyboard focus',
      () => executeScript(client, sessionId, DOM_EXPRESSION),
      (state) => state?.runtimeFocus === true
    );

    await sendCtrlK(client, sessionId);
    const openedDom = await waitFor(
      'Ctrl+K palette open',
      () => executeScript(client, sessionId, DOM_EXPRESSION),
      (state) => state?.nodes?.['workbench.palette']?.focused === true
    );

    const paletteAria = await waitFor(
      'Workbench palette ARIA',
      () => executeScript(client, sessionId, PALETTE_ARIA_EXPRESSION),
      paletteAriaOk
    );

    await sendCtrlK(client, sessionId);
    const closedDom = await waitFor(
      'Ctrl+K palette close',
      () => executeScript(client, sessionId, DOM_EXPRESSION),
      (state) =>
        state?.nodes?.['workbench.palette']?.focused !== true &&
        state?.runtimeFocus === true
    );
    assert(
      focusReturned(focusedBeforePalette, closedDom),
      `palette close did not restore focus: before=${JSON.stringify(
        focusedBeforePalette.focusedIds
      )} after=${JSON.stringify(closedDom.focusedIds)}`
    );

    const finalScreenshot = await saveScreenshot(
      client,
      sessionId,
      resolve(outputDir, 'safari-workbench-final.png')
    );

    const result = {
      mode: 'safari-workbench-release',
      profile: 'release',
      commit: sourceCommit.toLowerCase(),
      runId: workflowRunId,
      runAttempt: workflowRunAttempt,
      executionSource,
      git: {
        available: git.available,
        head: git.head.toLowerCase(),
        worktreeDirty: git.worktreeDirty,
      },
      bundle,
      generatedAt: new Date().toISOString(),
      browserName,
      browserVersion,
      platformName,
      url: ready.href,
      title: ready.title,
      canvas: {
        width: pixels.width,
        height: pixels.height,
        sampled: pixels.sampled,
        colors: pixels.colors,
        nonBackground: pixels.nonBackground,
      },
      requiredIds: REQUIRED_IDS,
      requiredNodes: closedDom.nodes,
      expectedRoles: EXPECTED_ROLES,
      missingAriaIds: closedDom.missing,
      windowToolbarPresent: closedDom.windowToolbarPresent,
      debugSurfaceAbsent: releaseSurfaceOk(releaseSurface),
      releaseSurface,
      paletteOpenedByCtrlK:
        openedDom.nodes?.['workbench.palette']?.focused === true,
      paletteClosedByCtrlK:
        openedDom.nodes?.['workbench.palette']?.focused === true &&
        closedDom.nodes?.['workbench.palette']?.focused !== true,
      paletteOpenFocused:
        openedDom.nodes?.['workbench.palette']?.focused === true,
      focusReturned: focusReturned(focusedBeforePalette, closedDom),
      focusBeforePalette: focusedBeforePalette.focusedIds,
      focusAfterPalette: closedDom.focusedIds,
      runtimeFocusAfterPalette: closedDom.runtimeFocus,
      paletteAria,
      screenshots: {
        initial: initialScreenshot,
        final: finalScreenshot,
      },
    };
    const resultPath = resolve(outputDir, 'safari-workbench-result.json');
    await writeFile(resultPath, `${JSON.stringify(result, null, 2)}\n`);
    resultWritten = true;
    console.log(`SAFARI_SMOKE_RESULT=${JSON.stringify(result)}`);
    console.log('[safari-smoke] PASS');
  } catch (error) {
    const message = singleLine(error?.message ?? error);
    const diagnostic = {
      mode: 'safari-workbench-release',
      error: message,
      commit: sourceCommit.toLowerCase(),
      runId: workflowRunId,
      runAttempt: workflowRunAttempt,
      executionSource,
      git: git
        ? {
            available: git.available,
            head: git.head.toLowerCase(),
            worktreeDirty: git.worktreeDirty,
          }
        : null,
      bundle,
      sessionId,
      pagePath,
      driverLog: driver ? singleLine(driver.log()) : '',
    };
    await writeFile(
      resolve(outputDir, 'safari-workbench-failure.json'),
      `${JSON.stringify(diagnostic, null, 2)}\n`
    );
    if (sessionId) {
      try {
        await saveScreenshot(
          client,
          sessionId,
          resolve(outputDir, 'safari-workbench-failure.png')
        );
      } catch {
        // The session may already be gone; the JSON diagnostic is still useful.
      }
    }
    throw error;
  } finally {
    if (sessionId) {
      try {
        await client.request('DELETE', `/session/${sessionId}`);
      } catch {
        // Best-effort cleanup.
      }
    }
    if (driver) {
      if (driver.child.exitCode === null) {
        driver.child.kill('SIGTERM');
        await Promise.race([
          new Promise((resolveExit) => driver.child.once('exit', resolveExit)),
          sleep(2000),
        ]);
        if (driver.child.exitCode === null) driver.child.kill('SIGKILL');
      }
    }
    if (server) await server.close();
    if (!resultWritten && !selfTest) {
      console.error(`[safari-smoke] FAIL: see ${outputDir}`);
    }
  }
}

run().catch((error) => {
  console.error(`[safari-smoke] FAIL: ${singleLine(error?.message ?? error)}`);
  if (error?.stack) console.error(error.stack);
  process.exitCode = 1;
});
