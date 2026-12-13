// Cross-browser acceptance for the Web backend.
//
// This runner intentionally tests browser-native input against the existing
// acceptance pages instead of inventing a synthetic-only harness:
//   interaction.html -> real pointer, text, Backspace, Unicode, Ctrl+C/V
//   a11y.html        -> Tab/Shift+Tab, ARIA mirror, IME focus proxy, password bridge
//   textarea.html    -> multiline IME proxy, append/newline, Ctrl+A replace,
//                       input/textarea focus switching
//   multi.html       -> two runtimes on one page with isolated focus/state
//   a11y-editable.html / multi-editable.html
//                    -> experimental editable ARIA mirror: DOM focus ownership,
//                       plaintext-only single/multiline editing, sensitive fallback,
//                       two-runtime uniqueness and disposal
//   textarea-editable.html
//                    -> multiline TextArea editable mirror, trailing-newline
//                       sentinel and legitimate U+200B preservation
//   webgl.html       -> optional WebGL2 scene + idle skip + context loss/restore
//
// Playwright is an optional local test dependency; the normal Rust gate does
// not install it. The PowerShell wrapper resolves the module and browsers.
//
// Usage:
//   node scripts/web-playwright-smoke.mjs --base-url=http://127.0.0.1:9000 \
//     --browsers=firefox,webkit --output-dir=target/web-cross-browser
//     --bundle-root=www --expected-bundle-hash=<sha256>
//   Add --chromium-channel=chrome to launch stable Google Chrome through
//   Playwright's system channel instead of the bundled Chromium build.

import { mkdir, writeFile } from 'node:fs/promises';
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { join, resolve } from 'node:path';
import { tmpdir } from 'node:os';
import { pathToFileURL } from 'node:url';
import { computeBundleHash } from './bundle-hash.mjs';

const ARG = new Map();
for (const raw of process.argv.slice(2)) {
  const match = /^--([^=]+)=(.*)$/.exec(raw);
  if (match) ARG.set(match[1], match[2]);
}

const baseUrl = (ARG.get('base-url') ?? 'http://127.0.0.1:8080').replace(/\/+$/, '');
const browsers = (ARG.get('browsers') ?? 'firefox,webkit')
  .split(',')
  .map((name) => name.trim())
  .filter(Boolean);
const outputDir = resolve(ARG.get('output-dir') ?? 'target/web-cross-browser');
const timeoutMs = Number(ARG.get('timeout-ms') ?? '15000');
const editableMirrorStage = ARG.get('editable-mirror') !== '0';
const chromiumChannel = (ARG.get('chromium-channel') ?? '').trim();
const allowSkip =
  ARG.get('allow-skip') === '1' ||
  process.env.Y901_ALLOW_SKIP === '1';
const bundleRoot = (ARG.get('bundle-root') ?? '').trim();
const expectedBundleHash = (ARG.get('expected-bundle-hash') ?? '')
  .trim()
  .toLowerCase();
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
const uniqueMarker = (prefix) =>
  `${prefix}-${globalThis.crypto.randomUUID().slice(0, 8)}`;

function assert(condition, message) {
  if (!condition) throw new Error(message);
}

function bindBundle(rootPath, expectedHash) {
  const resolvedRoot = rootPath ? resolve(rootPath) : '';
  const expected = String(expectedHash ?? '').trim().toLowerCase();
  if (!resolvedRoot || !existsSync(resolvedRoot)) {
    return {
      root: resolvedRoot,
      expectedHash: expected,
      actualHash: '',
      files: 0,
      bound: false,
      error: 'bundle root is missing',
    };
  }
  try {
    const computed = computeBundleHash(resolvedRoot);
    return {
      root: resolvedRoot,
      expectedHash: expected,
      actualHash: computed.hash,
      files: computed.files,
      bound:
        /^[0-9a-f]{64}$/.test(expected) && computed.hash === expected,
      error: '',
    };
  } catch (error) {
    return {
      root: resolvedRoot,
      expectedHash: expected,
      actualHash: '',
      files: 0,
      bound: false,
      error: error?.message ?? String(error),
    };
  }
}

function runBundleSelfTest() {
  const root = mkdtempSync(join(tmpdir(), 'y901-playwright-bundle-'));
  const failures = [];
  const check = (name, condition) => {
    if (condition) {
      console.log(`[web-cross-browser] bundle self-test ok: ${name}`);
    } else {
      failures.push(name);
    }
  };
  try {
    mkdirSync(join(root, 'pkg', 'snippets', 'a'), { recursive: true });
    writeFileSync(join(root, 'interaction.html'), '<!doctype html>\n');
    writeFileSync(join(root, 'pkg', 'y901_shell.js'), 'export {};\n');
    writeFileSync(join(root, 'pkg', 'snippets', 'a', 'inline0.js'), 'a\n');
    const initial = computeBundleHash(root);
    const accepted = bindBundle(root, initial.hash);
    check('expected hash matches recomputed bundle', accepted.bound === true);
    check(
      'wrong expected hash is rejected',
      bindBundle(root, '0'.repeat(64)).bound === false
    );
    check(
      'missing expected hash is rejected',
      bindBundle(root, '').bound === false
    );
    writeFileSync(join(root, 'pkg', 'snippets', 'a', 'inline0.js'), 'b\n');
    const changedSnippet = computeBundleHash(root);
    check(
      'recursive hash covers snippets',
      changedSnippet.hash !== initial.hash
    );
    check(
      'stale expected hash after snippet change is rejected',
      bindBundle(root, initial.hash).bound === false
    );
    writeFileSync(join(root, 'interaction.html'), '<!doctype html><p>x</p>\n');
    const changedPage = computeBundleHash(root);
    check(
      'recursive hash covers www pages',
      changedPage.hash !== changedSnippet.hash
    );
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
  if (failures.length > 0) {
    console.error(
      `[web-cross-browser] bundle self-test FAIL: ${failures.join(', ')}`
    );
    process.exit(1);
  }
  console.log('[web-cross-browser] BUNDLE SELF-TEST PASS');
  process.exit(0);
}

if (ARG.get('self-test') === '1') {
  runBundleSelfTest();
}

function browserImplementation(name) {
  if (name === 'webkit') return 'WebKit/MiniBrowser (not Safari)';
  if (name === 'chromium') {
    return chromiumChannel === 'chrome'
      ? 'Google Chrome (system channel)'
      : 'Playwright Chromium (bundled)';
  }
  if (name === 'firefox') return 'Playwright Firefox';
  return name;
}

function browserLaunchMode(name) {
  if (name === 'chromium') {
    return chromiumChannel === 'chrome'
      ? 'system-channel-chrome'
      : 'bundled-chromium';
  }
  return 'playwright-bundled';
}

function findNode(node, id) {
  if (!node || typeof node !== 'object') return null;
  if (node.id === id) return node;
  for (const child of node.children ?? []) {
    const found = findNode(child, id);
    if (found) return found;
  }
  for (const popup of node.popups ?? []) {
    const found = findNode(popup, id);
    if (found) return found;
  }
  return null;
}

async function loadPlaywright() {
  const modulePath =
    process.env.PLAYWRIGHT_MODULE ??
    join(process.cwd(), 'node_modules', 'playwright', 'index.mjs');
  assert(modulePath, 'PLAYWRIGHT_MODULE is empty');
  assert(
    modulePath.startsWith('file:') || /[\\/]index\.mjs$/.test(modulePath),
    `PLAYWRIGHT_MODULE must point at playwright/index.mjs: ${modulePath}`
  );
  const url = modulePath.startsWith('file:')
    ? modulePath
    : pathToFileURL(modulePath).href;
  try {
    return await import(url);
  } catch (error) {
    throw new Error(
      `cannot import Playwright from ${modulePath}: ${error?.message ?? error}`
    );
  }
}

async function newCheckedPage(browser, name) {
  const page = await browser.newPage({ viewport: { width: 1200, height: 760 } });
  // Chrome requests /favicon.ico even when the acceptance page has no icon;
  // answer it here so a browser-only 404 does not mask real page errors.
  await page.route('**/favicon.ico', (route) =>
    route.fulfill({ status: 204, body: '' })
  );
  const errors = [];
  page.on('pageerror', (error) => errors.push(`pageerror: ${error.message}`));
  page.on('console', (message) => {
    if (message.type() === 'error') errors.push(`console: ${message.text()}`);
  });
  return { page, errors, name };
}

async function finishPage(checked, screenshotSuffix) {
  const { page, errors, name } = checked;
  try {
    const screenshot = await page.screenshot({
      path: join(outputDir, `${name}-${screenshotSuffix}.png`),
      fullPage: false,
    });
    assert(
      screenshot.length > 1024,
      `${name}/${screenshotSuffix} screenshot is empty or truncated (${screenshot.length} bytes)`
    );
    assert(
      errors.length === 0,
      `${name} emitted browser errors: ${errors.slice(0, 5).join(' | ')}`
    );
    return screenshot;
  } finally {
    await page.close();
  }
}

async function waitForTitle(page, readyText, failText, label) {
  const deadline = Date.now() + timeoutMs;
  let last = '';
  while (Date.now() < deadline) {
    last = await page.title();
    if (last.includes(readyText)) return last;
    if (last.includes(failText)) {
      throw new Error(`${label} failed before ready: ${last}`);
    }
    await sleep(50);
  }
  throw new Error(`${label} title timeout: ${last}`);
}

async function openPage(checked, path, readyText, failText, label) {
  const response = await checked.page.goto(`${baseUrl}${path}`, {
    waitUntil: 'domcontentloaded',
  });
  assert(response?.ok(), `${label} HTTP status ${response?.status() ?? 'none'}`);
  return waitForTitle(checked.page, readyText, failText, label);
}

async function readTree(page, instanceId = null) {
  const raw = await page.evaluate((id) => {
    if (id) {
      return window.y901Multi?.treeProbeFor
        ? window.y901Multi.treeProbeFor(id)
        : null;
    }
    return typeof window.y901TreeProbe === 'function'
      ? window.y901TreeProbe()
      : null;
  }, instanceId);
  return raw ? JSON.parse(raw) : null;
}

async function waitForTree(page, predicate, label, instanceId = null) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      last = await readTree(page, instanceId);
      if (last && predicate(last)) return last;
    } catch (error) {
      lastError = error?.message ?? String(error);
    }
    await sleep(50);
  }
  throw new Error(
    `${label} timeout; lastError=${lastError || 'none'}; tree=${JSON.stringify(last)}`
  );
}

async function waitForStableNode(page, nodeId, instanceId = null, settleMs = 2000) {
  const deadline = Date.now() + settleMs;
  let previousRect = '';
  let latest = null;
  while (Date.now() < deadline) {
    latest = await readTree(page, instanceId);
    const node = latest ? findNode(latest, nodeId) : null;
    const rect = node?.rect ? JSON.stringify(node.rect) : '';
    if (rect && rect === previousRect) return latest;
    previousRect = rect;
    await sleep(50);
  }
  if (latest) return latest;
  throw new Error(`stable ${nodeId} layout timeout`);
}

async function readTextInput(page, instanceId, id) {
  const raw = await page.evaluate(
    ({ runtimeId, nodeId }) => {
      if (runtimeId) {
        return window.y901Multi?.textInputProbeFor
          ? window.y901Multi.textInputProbeFor(runtimeId, nodeId)
          : null;
      }
      return typeof window.y901TextInputProbe === 'function'
        ? window.y901TextInputProbe(nodeId)
        : null;
    },
    { runtimeId: instanceId, nodeId: id }
  );
  return raw ? JSON.parse(raw) : null;
}

async function waitForTextInput(
  page,
  predicate,
  label,
  instanceId = null,
  id = 'user-in'
) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      last = await readTextInput(page, instanceId, id);
      if (last && predicate(last)) return last;
    } catch (error) {
      lastError = error?.message ?? String(error);
    }
    await sleep(50);
  }
  throw new Error(
    `${label} timeout; lastError=${lastError || 'none'}; input=${JSON.stringify(last)}`
  );
}

async function readTextArea(page, id = 'note-in') {
  const raw = await page.evaluate((nodeId) => {
    return typeof window.y901TextAreaProbe === 'function'
      ? window.y901TextAreaProbe(nodeId)
      : null;
  }, id);
  return raw ? JSON.parse(raw) : null;
}

async function waitForTextArea(
  page,
  predicate,
  label,
  id = 'note-in'
) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      last = await readTextArea(page, id);
      if (last && predicate(last)) return last;
    } catch (error) {
      lastError = error?.message ?? String(error);
    }
    await sleep(50);
  }
  throw new Error(
    `${label} timeout; lastError=${lastError || 'none'}; textarea=${JSON.stringify(last)}`
  );
}

async function readImeProxyDom(page) {
  return page.evaluate(() => {
    const snapshot = (element) => {
      if (!element) return null;
      return {
        value: String(element.value ?? ''),
        ariaHidden: element.getAttribute('aria-hidden') ?? '',
        ariaLabel: element.getAttribute('aria-label') ?? '',
        active: document.activeElement === element,
        selectionStart: element.selectionStart,
        selectionEnd: element.selectionEnd,
        selectionDirection: element.selectionDirection ?? '',
      };
    };
    return {
      activeId: document.activeElement?.id ?? '',
      input: snapshot(document.getElementById('y901-ime')),
      textarea: snapshot(document.getElementById('y901-ime-multiline')),
    };
  });
}

async function waitForImeProxyDom(page, predicate, label) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      last = await readImeProxyDom(page);
      if (last && predicate(last)) return last;
    } catch (error) {
      lastError = error?.message ?? String(error);
    }
    await sleep(50);
  }
  throw new Error(
    `${label} timeout; lastError=${lastError || 'none'}; proxy=${JSON.stringify(last)}`
  );
}

async function readEventProbe(page) {
  const raw = await page.evaluate(() =>
    typeof window.y901EventProbe === 'function'
      ? window.y901EventProbe()
      : null
  );
  return raw ? JSON.parse(raw) : null;
}

async function waitForEventProbe(page, predicate, label) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  while (Date.now() < deadline) {
    last = await readEventProbe(page);
    if (last && predicate(last)) return last;
    await sleep(50);
  }
  throw new Error(`${label} timeout; eventProbe=${JSON.stringify(last)}`);
}

async function readRendererProbe(page) {
  const raw = await page.evaluate(() =>
    typeof window.y901RendererProbe === 'function'
      ? window.y901RendererProbe()
      : '{}'
  );
  return raw ? JSON.parse(raw) : {};
}

async function waitForRendererProbe(page, predicate, label) {
  const deadline = Date.now() + timeoutMs;
  let last = {};
  while (Date.now() < deadline) {
    last = await readRendererProbe(page);
    if (predicate(last)) return last;
    await sleep(50);
  }
  throw new Error(`${label} timeout; rendererProbe=${JSON.stringify(last)}`);
}

async function canvasStats(page, canvasId) {
  let stats = null;
  const deadline = Date.now() + Math.min(timeoutMs, 5000);
  do {
    stats = await page.evaluate((id) => {
      const canvas = document.getElementById(id);
      if (!canvas) return { error: `missing canvas ${id}` };
      const dpr = window.devicePixelRatio || 1;
      const expectedWidth = Math.round(canvas.clientWidth * dpr);
      const expectedHeight = Math.round(canvas.clientHeight * dpr);
      let context;
      try {
        context = canvas.getContext('2d');
      } catch (error) {
        return { error: `getContext(2d) threw: ${error}` };
      }
      if (!context) return { error: 'canvas has no readable 2D context' };
      const width = canvas.width;
      const height = canvas.height;
      const pixels = context.getImageData(0, 0, width, height).data;
      let sampled = 0;
      let nonBackground = 0;
      for (let offset = 0; offset < pixels.length; offset += 4 * 97) {
        sampled += 1;
        const r = pixels[offset];
        const g = pixels[offset + 1];
        const b = pixels[offset + 2];
        if (Math.abs(r - 17) > 5 || Math.abs(g - 17) > 5 || Math.abs(b - 17) > 5) {
          nonBackground += 1;
        }
      }
      return {
        width,
        height,
        expectedWidth,
        expectedHeight,
        clientWidth: canvas.clientWidth,
        clientHeight: canvas.clientHeight,
        dpr,
        sampled,
        nonBackground,
        error: '',
      };
    }, canvasId);
    if (
      !stats.error &&
      Math.abs(stats.width - stats.expectedWidth) <= 1 &&
      Math.abs(stats.height - stats.expectedHeight) <= 1 &&
      stats.nonBackground > 20
    ) {
      return stats;
    }
    await sleep(50);
  } while (Date.now() < deadline);
  assert(!stats.error, `${canvasId}: ${stats.error}`);
  assert(
    Math.abs(stats.width - stats.expectedWidth) <= 1 &&
      Math.abs(stats.height - stats.expectedHeight) <= 1,
    `${canvasId}: backing size ${stats.width}x${stats.height} != CSS*dpr ` +
      `${stats.expectedWidth}x${stats.expectedHeight}`
  );
  assert(
    stats.nonBackground > 20,
    `${canvasId}: canvas looks blank (nonBackground=${stats.nonBackground}/${stats.sampled})`
  );
  return stats;
}

async function canvasPixelStats(page, canvasId) {
  const stats = await page.evaluate((id) => {
    const source = document.getElementById(id);
    if (!source) return { error: `missing canvas ${id}` };
    try {
      const scratch = document.createElement('canvas');
      scratch.width = source.width;
      scratch.height = source.height;
      const context = scratch.getContext('2d');
      if (!context) return { error: '2D readback context unavailable' };
      context.drawImage(source, 0, 0);
      const pixels = context.getImageData(0, 0, scratch.width, scratch.height).data;
      let sampled = 0;
      let nonBackground = 0;
      for (let offset = 0; offset < pixels.length; offset += 4 * 97) {
        sampled += 1;
        if (
          Math.abs(pixels[offset] - 17) > 5 ||
          Math.abs(pixels[offset + 1] - 17) > 5 ||
          Math.abs(pixels[offset + 2] - 17) > 5
        ) {
          nonBackground += 1;
        }
      }
      return { sampled, nonBackground, width: scratch.width, height: scratch.height };
    } catch (error) {
      return { error: String(error?.message ?? error) };
    }
  }, canvasId);
  assert(!stats.error, `${canvasId} pixel readback failed: ${stats.error}`);
  assert(
    stats.nonBackground > 20,
    `${canvasId} pixel readback looks blank (${stats.nonBackground}/${stats.sampled})`
  );
  return stats;
}

async function clickTreeInput(
  page,
  canvasId,
  tree,
  nodeId = 'user-in',
  instanceId = null,
  edgeInset = 4
) {
  tree = await waitForStableNode(page, nodeId, instanceId);
  const node = findNode(tree, nodeId);
  assert(node?.rect, `${nodeId}: missing UI rect`);
  const box = await page.locator(`#${canvasId}`).boundingBox();
  assert(box, `#${canvasId}: missing layout box`);
  const dpr = await page.evaluate(() => window.devicePixelRatio || 1);
  const x = box.x + (node.rect.x + node.rect.w - edgeInset) / dpr;
  const y = box.y + (node.rect.y + node.rect.h / 2) / dpr;
  await page.mouse.click(x, y);
  await waitForTree(
    page,
    (next) => findNode(next, nodeId)?.focused === true,
    `click ${nodeId} and wait for focus`,
    instanceId
  );
  return { x, y };
}

async function clickCanvasInput(page, canvasId, nodeId = 'user-in') {
  const tree = await waitForTree(
    page,
    (next) => Boolean(findNode(next, nodeId)),
    `wait for ${nodeId} in semantic tree`
  );
  return clickTreeInput(page, canvasId, tree, nodeId);
}

async function activeElementId(page) {
  return page.evaluate(() => document.activeElement?.id ?? '');
}

async function readFocusSurface(page, containerId, imeId) {
  return page.evaluate(
    ({ container, ime }) => {
      const root = document.getElementById(container);
      const imeNode = document.getElementById(ime);
      const textareaNode = document.getElementById(`${ime}-multiline`);
      const probeSecrets = ['hunter2', 'multiline-secret-42', 'second-line-9'];
      const pageSecret = window.y901A11yFormConfig?.sensitiveSecret;
      if (pageSecret && !probeSecrets.includes(pageSecret)) {
        probeSecrets.push(pageSecret);
      }
      const proxy = (node) => {
        if (!node) return { exists: false };
        const value = String(node.value ?? '');
        return {
          exists: true,
          id: node.id || '',
          type: node.type ?? '',
          active: document.activeElement === node,
          ariaHidden: node.getAttribute('aria-hidden') ?? '',
          label: node.getAttribute('aria-label') ?? '',
          description: node.getAttribute('aria-description') ?? '',
          valueLength: value.length,
          valueEmpty: value === '',
        };
      };
      const scopes = [root, imeNode, textareaNode].filter(Boolean);
      const leak = {
        containerText: probeSecrets.some((secret) =>
          String(root?.textContent ?? '').includes(secret)
        ),
        proxyValues: probeSecrets.some((secret) =>
          scopes.some((node) => String(node.value ?? '').includes(secret))
        ),
        attributes: probeSecrets.some((secret) =>
          scopes.some((node) =>
            [
              'aria-label',
              'aria-description',
              'aria-roledescription',
              'aria-valuetext',
              'data-y901-value',
              'data-y901-action-args',
              'value',
            ].some((name) => String(node.getAttribute(name) ?? '').includes(secret))
          )
        ),
      };
      leak.any = leak.containerText || leak.proxyValues || leak.attributes;
      const focusedIds = root
        ? [...root.querySelectorAll('[data-y901-focused="true"]')].map(
            (node) => node.id
          )
        : [];
      return {
        activeId: document.activeElement?.id ?? '',
        containerExists: Boolean(root),
        nodeCount: root ? root.querySelectorAll('[aria-hidden], [role]').length : 0,
        focusedIds,
        ime: proxy(imeNode),
        textarea: proxy(textareaNode),
        secretLeak: leak,
      };
    },
    { container: containerId, ime: imeId }
  );
}

async function waitForFocusSurface(page, predicate, label, containerId, imeId) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  while (Date.now() < deadline) {
    last = await readFocusSurface(page, containerId, imeId);
    if (predicate(last)) return last;
    await sleep(50);
  }
  throw new Error(`${label} timeout; surface=${JSON.stringify(last)}`);
}

async function readEditableMirrorState(
  page,
  containerId = 'y901-a11y',
  imeId = 'y901-ime'
) {
  return page.evaluate(
    ({ container, ime }) => {
      const root = document.getElementById(container);
      const active = document.activeElement;
      const isElement = Boolean(active && active.nodeType === 1);
      const hasTailSentinel = (node) =>
        Boolean(
          node &&
            node.getAttribute('aria-multiline') === 'true' &&
            node.getAttribute('data-y901-tail-sentinel') === '1'
        );
      const visibleText = (node) => {
        const text = node?.textContent ?? '';
        return hasTailSentinel(node) && text.endsWith('\u200B')
          ? text.slice(0, -1)
          : text;
      };
      const owned = Array.from(
        root?.querySelectorAll('[data-y901-editable-owner]') ?? []
      ).map((node) => ({
        id: node.getAttribute('data-y901-id') ?? '',
        domId: node.id || '',
        owner: node.getAttribute('data-y901-editable-owner') ?? '',
        contenteditable: node.getAttribute('contenteditable') ?? '',
        multiline: node.getAttribute('aria-multiline') ?? '',
        style: node.getAttribute('style') ?? '',
        tabindex: node.getAttribute('tabindex') ?? '',
        tailSentinel: hasTailSentinel(node),
        text: visibleText(node),
      }));
      const contenteditable = Array.from(
        root?.querySelectorAll('[contenteditable]') ?? []
      ).map((node) => ({
        id: node.getAttribute('data-y901-id') ?? '',
        value: node.getAttribute('contenteditable') ?? '',
        multiline: node.getAttribute('aria-multiline') ?? '',
        style: node.getAttribute('style') ?? '',
      }));
      const selection = document.getSelection();
      const stripTailSentinel = hasTailSentinel(active);
      const offsetOf = (node, offset) => {
        if (!isElement || !node) return -1;
        const range = document.createRange();
        range.selectNodeContents(active);
        try {
          range.setEnd(node, offset);
        } catch {
          return -1;
        }
        const text = range.toString();
        return stripTailSentinel && text.endsWith('\u200B')
          ? text.length - 1
          : text.length;
      };
      const proxy = (element) =>
        element
          ? {
              exists: true,
              id: element.id || '',
              type: String(element.type || ''),
              valueLength: String(element.value || '').length,
              valueEmpty: String(element.value || '') === '',
              ariaHidden: element.getAttribute('aria-hidden') ?? '',
              active: document.activeElement === element,
              insideContainer: Boolean(root?.contains(element)),
            }
          : { exists: false };
      const secret = String(window.y901EditableConfig?.sensitiveSecret ?? '');
      const sensitiveNodes = [root, document.getElementById(ime), document.getElementById(`${ime}-multiline`)].filter(Boolean);
      const secretLeak = {
        configured: secret !== '',
        containerText:
          secret !== '' && String(root?.textContent ?? '').includes(secret),
        proxyValues:
          secret !== '' &&
          sensitiveNodes.some((node) => String(node.value ?? '').includes(secret)),
        attributes:
          secret !== '' &&
          sensitiveNodes.some((node) =>
            [
              'aria-label',
              'aria-description',
              'aria-roledescription',
              'aria-valuetext',
              'data-y901-value',
              'data-y901-action-args',
              'value',
            ].some((name) => String(node.getAttribute(name) ?? '').includes(secret))
          ),
      };
      secretLeak.any =
        secretLeak.containerText || secretLeak.proxyValues || secretLeak.attributes;
      return {
        containerExists: Boolean(root),
        activeTag: isElement ? active.tagName || '' : '',
        activeId: isElement ? active.id || '' : '',
        activeRole: isElement ? active.getAttribute('role') ?? '' : '',
        activeLabel: isElement
          ? active.getAttribute('aria-label') ?? ''
          : '',
        activeY901Id: isElement
          ? active.getAttribute('data-y901-id') ?? ''
          : '',
        activeOwner: isElement
          ? active.getAttribute('data-y901-editable-owner') ?? ''
          : '',
        activeContenteditable: isElement
          ? active.getAttribute('contenteditable') ?? ''
          : '',
        activeMultiline: isElement
          ? active.getAttribute('aria-multiline') ?? ''
          : '',
        activeStyle: isElement ? active.getAttribute('style') ?? '' : '',
        activeTailSentinel: isElement ? hasTailSentinel(active) : false,
        activeInsideContainer: Boolean(isElement && root?.contains(active)),
        activeText: isElement ? visibleText(active) : '',
        selection: {
          anchorOffset: selection
            ? offsetOf(selection.anchorNode, selection.anchorOffset)
            : -1,
          focusOffset: selection
            ? offsetOf(selection.focusNode, selection.focusOffset)
            : -1,
          direction: selection?.direction ?? '',
          collapsed: selection
            ? selection.anchorNode === selection.focusNode &&
              selection.anchorOffset === selection.focusOffset
            : false,
        },
        owned,
        contenteditable,
        ime: proxy(document.getElementById(ime)),
        textarea: proxy(document.getElementById(`${ime}-multiline`)),
        secretLeak,
      };
    },
    { container: containerId, ime: imeId }
  );
}

async function waitForEditableMirror(
  page,
  predicate,
  label,
  containerId = 'y901-a11y',
  imeId = 'y901-ime'
) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      last = await readEditableMirrorState(page, containerId, imeId);
      if (last && predicate(last)) return last;
    } catch (error) {
      lastError = error?.message ?? String(error);
    }
    await sleep(50);
  }
  throw new Error(
    `${label} timeout; lastError=${lastError || 'none'}; ` +
      `mirror=${JSON.stringify(last)}`
  );
}

// Playwright has no cross-engine native IME primitive. This DOM-level check
// dispatches the same composition boundary events the backend listens for and
// asserts preedit/commit state; physical OS IME candidate UI remains manual.
async function runDomComposition(
  page,
  { id, multiline, preedit, commit, label }
) {
  const before = await readEditableMirrorState(page);
  assert(
    before.activeY901Id === id && before.activeOwner !== '',
    `${label}: editable mirror is not the active DOM focus surface`
  );
  const initial = before.activeText;

  const dispatch = (type, text, data) =>
    page.evaluate(
      ({ type, text, data }) => {
        const mirror = document.activeElement;
        if (
          !mirror ||
          !mirror.hasAttribute('data-y901-editable-owner')
        ) {
          throw new Error('editable mirror is no longer the active element');
        }
        if (text !== null) {
          mirror.textContent = text;
          const node = mirror.firstChild;
          if (!node) {
            throw new Error('editable mirror has no text node');
          }
          const range = document.createRange();
          range.setStart(node, Math.min(text.length, node.textContent.length));
          range.collapse(true);
          const selection = document.getSelection();
          if (!selection) {
            throw new Error('document selection is unavailable');
          }
          selection.removeAllRanges();
          selection.addRange(range);
        }
        return mirror.dispatchEvent(
          new CompositionEvent(type, {
            bubbles: true,
            data,
          })
        );
      },
      { type, text, data }
    );

  const wait = (predicate, message) =>
    multiline
      ? waitForTextArea(page, predicate, message, id)
      : waitForTextInput(page, predicate, message, null, id);

  await dispatch('compositionstart', null, '');
  await dispatch('compositionupdate', `${initial}${preedit}`, preedit);
  const composing = await wait(
    (state) => state.text === initial && state.preedit === preedit,
    `${label}: preedit`
  );

  await dispatch('compositionend', `${initial}${commit}`, commit);
  const committed = await wait(
    (state) => state.text === `${initial}${commit}` && state.preedit === '',
    `${label}: commit`
  );
  const after = await waitForEditableMirror(
    page,
    (state) =>
      state.activeY901Id === id &&
      state.activeText === `${initial}${commit}`,
    `${label}: mirror commit`
  );

  return {
    status: 'PASS',
    source: 'synthetic DOM CompositionEvent',
    initial,
    preedit: composing.preedit,
    composingText: composing.text,
    text: committed.text,
    mirrorText: after.activeText,
    cursor: committed.cursor,
  };
}

function utf16OffsetFromUtf8Byte(text, byteOffset) {
  let bytes = 0;
  let offset = 0;
  for (const ch of text) {
    if (bytes >= byteOffset) return offset;
    const size = Buffer.byteLength(ch, 'utf8');
    if (bytes + size > byteOffset) return offset;
    bytes += size;
    offset += ch.length;
  }
  return offset;
}

async function runInteraction(browser, name) {
  const checked = await newCheckedPage(browser, name);
  const { page } = checked;
  await openPage(
    checked,
    '/interaction.html',
    'Y901 interaction ready',
    'Y901 interaction FAIL',
    'interaction'
  );
  const render = await canvasStats(page, 'y901-canvas');
  const initialTree = await waitForTree(
    page,
    (tree) => Boolean(findNode(tree, 'user-in')),
    'interaction semantic tree'
  );
  const initial = String(findNode(initialTree, 'user-in').value ?? '');
  assert(initial === 'admin', `interaction initial value should be admin, got ${initial}`);

  await clickTreeInput(page, 'y901-canvas', initialTree, 'user-in');
  assert(
    (await activeElementId(page)) === 'y901-ime',
    'interaction click must move DOM focus to y901-ime'
  );

  await page.keyboard.type('Z');
  const typed = await waitForTextInput(
    page,
    (input) => input.text === `${initial}Z`,
    'interaction type Z'
  );
  await page.keyboard.press('Backspace');
  const restored = await waitForTextInput(
    page,
    (input) => input.text === initial,
    'interaction Backspace'
  );

  await page.keyboard.insertText('\u6d4b');
  const unicodeTyped = await waitForTextInput(
    page,
    (input) => input.text === `${initial}\u6d4b`,
    'interaction Unicode insertText'
  );
  await page.keyboard.press('Backspace');
  const unicodeRestored = await waitForTextInput(
    page,
    (input) => input.text === initial,
    'interaction Unicode Backspace'
  );

  await page.keyboard.press('Control+A');
  await page.keyboard.press('Control+C');
  const deadline = Date.now() + timeoutMs;
  let clipboardOut = '';
  while (Date.now() < deadline) {
    clipboardOut = await page.evaluate(() =>
      typeof window.y901ClipboardProbe === 'function'
        ? window.y901ClipboardProbe()
        : ''
    );
    if (clipboardOut === initial) break;
    await sleep(50);
  }
  assert(
    clipboardOut === initial,
    `Ctrl+C should cache ${initial}, got ${clipboardOut}`
  );

  await page.locator('#external-in').click();
  await page.locator('#external-in').selectText();
  await page.keyboard.press('Control+V');
  let externalPasted = '';
  const pasteDeadline =
    Date.now() + (name === 'webkit' ? 1000 : timeoutMs);
  while (Date.now() < pasteDeadline) {
    externalPasted = await page.locator('#external-in').inputValue();
    if (externalPasted === initial) break;
    await sleep(50);
  }
  let clipboardOutbound = 'PASS';
  let clipboardOutboundReason = '';
  if (externalPasted !== initial) {
    if (name === 'webkit') {
      // Playwright WebKit on Windows is a headless MiniBrowser.  Y901's
      // synchronous execCommand("copy") reports false from the rAF callback,
      // and navigator.clipboard.writeText resolves without changing the host
      // clipboard.  This cannot be claimed as Safari/macOS support.
      clipboardOutbound = 'SKIP';
      clipboardOutboundReason =
        'Playwright WebKit MiniBrowser does not accept execCommand(copy) from the rAF callback';
    } else {
      throw new Error(
        `Ctrl+C should paste ${initial} into #external-in, got ${externalPasted}`
      );
    }
  }

  const marker = uniqueMarker('EXTERNAL');
  await page.evaluate((value) => {
    const external = document.getElementById('external-in');
    external.value = value;
    external.focus();
    external.select();
  }, marker);
  await page.keyboard.press('Control+C');
  await page.waitForTimeout(80);
  await clickCanvasInput(page, 'y901-canvas');
  await page.keyboard.press('Control+A');
  await page.keyboard.press('Control+V');
  const pasted = await waitForTextInput(
    page,
    (input) => input.text === marker,
    'external clipboard -> Y901 paste'
  );

  const result = {
    canvas: render,
    initial,
    typed: typed.text,
    restored: restored.text,
    unicodeTyped: unicodeTyped.text,
    unicodeRestored: unicodeRestored.text,
    clipboardOut,
    clipboardOutbound,
    clipboardOutboundReason,
    externalPasted: clipboardOutbound === 'PASS' ? externalPasted : 'SKIP',
    clipboardIn: pasted.text,
  };
  await finishPage(checked, 'interaction');
  return result;
}

async function runA11y(browser, name) {
  const checked = await newCheckedPage(browser, name);
  const { page } = checked;
  await openPage(
    checked,
    '/a11y.html',
    'Y901 a11y ready',
    'Y901 a11y FAIL',
    'a11y'
  );
  const render = await canvasStats(page, 'y901-canvas');
  const tree = await waitForTree(
    page,
    (next) => Boolean(findNode(next, 'user-in')),
    'a11y semantic tree'
  );
  await clickTreeInput(page, 'y901-canvas', tree, 'user-in');

  const initial = await waitForFocusSurface(
    page,
    (surface) =>
      surface.containerExists &&
      surface.focusedIds.length === 1 &&
      surface.focusedIds[0] === 'y901-a11y-user-in' &&
      surface.activeId === 'y901-ime' &&
      surface.ime?.type === 'text' &&
      surface.ime.description.length > 0,
    'a11y initial focus mirror',
    'y901-a11y',
    'y901-ime'
  );

  await page.keyboard.press('Tab');
  const password = await waitForFocusSurface(
    page,
    (surface) =>
      surface.focusedIds.length === 1 &&
      surface.focusedIds[0] === 'y901-a11y-pass-in' &&
      surface.activeId === 'y901-ime' &&
      surface.ime?.type === 'password' &&
      surface.ime.description.includes('\u654f\u611f\u5185\u5bb9\u5df2\u9690\u85cf') &&
      surface.ime.valueEmpty === true &&
      surface.textarea?.exists === true &&
      surface.textarea.active === false &&
      surface.textarea.ariaHidden === 'true' &&
      surface.textarea.valueEmpty === true &&
      surface.secretLeak?.any === false,
    'Tab -> password focus + password IME bridge',
    'y901-a11y',
    'y901-ime'
  );

  await page.keyboard.press('Tab');
  const port = await waitForFocusSurface(
    page,
    (surface) =>
      surface.focusedIds.length === 1 &&
      surface.focusedIds[0] === 'y901-a11y-port-in' &&
      surface.activeId === 'y901-ime' &&
      surface.ime?.type === 'text' &&
      surface.ime.description.includes('8080'),
    'Tab -> port focus',
    'y901-a11y',
    'y901-ime'
  );

  await page.keyboard.press('Shift+Tab');
  const back = await waitForFocusSurface(
    page,
    (surface) =>
      surface.focusedIds.length === 1 &&
      surface.focusedIds[0] === 'y901-a11y-pass-in' &&
      surface.activeId === 'y901-ime' &&
      surface.ime?.type === 'password' &&
      surface.ime.valueEmpty === true &&
      surface.textarea?.exists === true &&
      surface.textarea.active === false &&
      surface.textarea.ariaHidden === 'true' &&
      surface.textarea.valueEmpty === true &&
      surface.secretLeak?.any === false,
    'Shift+Tab -> password focus',
    'y901-a11y',
    'y901-ime'
  );

  await clickTreeInput(page, 'y901-canvas', tree, 'save');
  await waitForFocusSurface(
    page,
    (surface) =>
      surface.focusedIds.length === 1 &&
      surface.focusedIds[0] === 'y901-a11y-save' &&
      surface.activeId === 'y901-ime',
    'click save and wait for ARIA focus',
    'y901-a11y',
    'y901-ime'
  );
  const beforeActivation = await waitForEventProbe(
    page,
    (probe) => probe.commandCount >= 1 && probe.lastCommand === 'save',
    'wait for canvas save command'
  );
  const activationTarget = await page.evaluate(() => {
    const root = document.getElementById('y901-a11y');
    const node = root?.querySelector('[data-y901-id="save"]');
    if (!node) return { found: false };
    const target = {
      found: true,
      id: node.getAttribute('data-y901-id') || '',
      domId: node.id || '',
      role: node.getAttribute('role') || '',
      label: node.getAttribute('aria-label') || '',
      activeIdBefore: document.activeElement?.id || '',
    };
    node.click();
    return target;
  });
  assert(activationTarget.found, 'a11y save node is missing');
  const activationProbe = await waitForEventProbe(
    page,
    (probe) =>
      probe.commandCount > beforeActivation.commandCount &&
      probe.lastCommand === 'save',
    'wait for delegated ARIA save activation'
  );
  await sleep(120);
  const afterActivation = await waitForFocusSurface(
    page,
    (surface) =>
      surface.activeId === 'y901-ime' &&
      surface.focusedIds.length === 1 &&
      surface.focusedIds[0] === 'y901-a11y-save',
    'ARIA save activation keeps focus on IME bridge',
    'y901-a11y',
    'y901-ime'
  );
  assert(
    activationTarget.id === 'save' &&
      activationTarget.domId === 'y901-a11y-save' &&
      activationTarget.role === 'button' &&
      activationTarget.label === '\u4fdd\u5b58',
    `ARIA save target mismatch: ${JSON.stringify(activationTarget)}`
  );
  assert(
    activationProbe.commandCount - beforeActivation.commandCount === 1,
    'delegated ARIA click must emit exactly one save command'
  );

  const result = {
    canvas: render,
    ariaNodeCount: initial.nodeCount,
    initialFocus: initial.focusedIds[0],
    passwordFocus: password.focusedIds[0],
    passwordImeType: password.ime.type,
    portFocus: port.focusedIds[0],
    portImeType: port.ime.type,
    shiftTabFocus: back.focusedIds[0],
    activation: {
      target: activationTarget.id,
      domId: activationTarget.domId,
      role: activationTarget.role,
      label: activationTarget.label,
      command: activationProbe.lastCommand,
      delta: activationProbe.commandCount - beforeActivation.commandCount,
      activeIdBefore: activationTarget.activeIdBefore,
      activeIdAfter: afterActivation.activeId,
      focusedAfter: afterActivation.focusedIds,
    },
  };
  await finishPage(checked, 'a11y');
  return result;
}

async function runEditableMirror(browser, name) {
  const checked = await newCheckedPage(browser, name);
  const { page } = checked;
  await openPage(
    checked,
    '/a11y-editable.html',
    'Y901 editable mirror ready',
    'Y901 editable mirror FAIL',
    'editable-mirror'
  );
  const config = await page.evaluate(() => window.y901EditableConfig ?? null);
  assert(
    config?.emailId &&
      config?.phoneId &&
      config?.sensitiveId &&
      config?.emailLabel &&
      config?.phoneLabel &&
      config?.sensitiveSecret,
    `editable mirror config missing: ${JSON.stringify({
      emailId: Boolean(config?.emailId),
      phoneId: Boolean(config?.phoneId),
      sensitiveId: Boolean(config?.sensitiveId),
      emailLabel: Boolean(config?.emailLabel),
      phoneLabel: Boolean(config?.phoneLabel),
      sensitiveSecret: Boolean(config?.sensitiveSecret),
    })}`
  );
  const render = await canvasStats(page, 'y901-canvas');
  const tree = await waitForTree(
    page,
    (next) => {
      const node = findNode(next, config.emailId);
      return Boolean(node?.rect && node.rect.w > 0 && node.rect.h > 0);
    },
    'editable mirror semantic tree'
  );

  await clickTreeInput(page, 'y901-canvas', tree, config.emailId);
  const emailInitial = await waitForTextInput(
    page,
    (state) => state.focused === true,
    'email TextInput focus',
    null,
    config.emailId
  );
  const emailMirror = await waitForEditableMirror(
    page,
    (state) =>
      state.activeInsideContainer &&
      state.activeY901Id === config.emailId &&
      state.activeRole === 'textbox' &&
      state.activeLabel === config.emailLabel &&
      state.activeContenteditable === 'plaintext-only' &&
      state.activeOwner !== '' &&
      state.owned.length === 1 &&
      state.contenteditable.length === 1 &&
      state.ime.exists &&
      state.ime.active === false &&
      state.ime.ariaHidden === 'true' &&
      state.textarea.exists &&
      state.textarea.active === false &&
      state.textarea.ariaHidden === 'true' &&
      state.ime.valueEmpty === true &&
      state.textarea.valueEmpty === true &&
      state.secretLeak.any === false,
    'email editable mirror focus'
  );
  assert(
    emailMirror.activeText === emailInitial.text,
    `email mirror text mismatch: mirror=${JSON.stringify(
      emailMirror.activeText
    )} widget=${JSON.stringify(emailInitial.text)}`
  );

  await page.keyboard.type('abc');
  const ascii = await waitForTextInput(
    page,
    (state) => state.text === `${emailInitial.text}abc`,
    'editable mirror ASCII input',
    null,
    config.emailId
  );
  const asciiMirror = await waitForEditableMirror(
    page,
    (state) =>
      state.activeY901Id === config.emailId &&
      state.activeText === ascii.text &&
      state.selection.focusOffset ===
        utf16OffsetFromUtf8Byte(ascii.text, ascii.cursor),
    'editable mirror ASCII sync'
  );

  await page.keyboard.press('Backspace');
  const backspaceText = Array.from(ascii.text).slice(0, -1).join('');
  const backspace = await waitForTextInput(
    page,
    (state) => state.text === backspaceText,
    'editable mirror Backspace',
    null,
    config.emailId
  );
  const backspaceMirror = await waitForEditableMirror(
    page,
    (state) =>
      state.activeY901Id === config.emailId &&
      state.activeText === backspace.text &&
      state.selection.focusOffset ===
        utf16OffsetFromUtf8Byte(backspace.text, backspace.cursor),
    'editable mirror Backspace sync'
  );

  await page.keyboard.insertText('\u4f60');
  const unicode = await waitForTextInput(
    page,
    (state) => state.text === `${backspace.text}\u4f60`,
    'editable mirror Unicode insertText',
    null,
    config.emailId
  );
  const unicodeMirror = await waitForEditableMirror(
    page,
    (state) =>
      state.activeY901Id === config.emailId &&
      state.activeText === unicode.text &&
      state.selection.focusOffset ===
        utf16OffsetFromUtf8Byte(unicode.text, unicode.cursor),
    'editable mirror Unicode sync'
  );

  await page.keyboard.press('Enter');
  await sleep(250);
  const enter = await readTextInput(page, null, config.emailId);
  const enterMirror = await readEditableMirrorState(page);
  assert(
    enter.text === unicode.text &&
      enterMirror.activeText === unicode.text &&
      !/[\r\n\u2028\u2029]/.test(enterMirror.activeText),
    `editable mirror accepted a newline: widget=${JSON.stringify(
      enter.text
    )} mirror=${JSON.stringify(enterMirror.activeText)}`
  );

  await page.keyboard.press('Control+A');
  const selected = await waitForTextInput(
    page,
    (state) =>
      state.anchor === 0 && state.cursor === state.len && state.len > 0,
    'editable mirror Ctrl+A',
    null,
    config.emailId
  );
  const selectedMirror = await waitForEditableMirror(
    page,
    (state) =>
      state.activeY901Id === config.emailId &&
      state.selection.anchorOffset === 0 &&
      state.selection.focusOffset ===
        utf16OffsetFromUtf8Byte(selected.text, selected.len),
    'editable mirror select-all selection'
  );

  const replacement = '\u5168\u9009\u66ff\u6362';
  await page.keyboard.insertText(replacement);
  const replaced = await waitForTextInput(
    page,
    (state) => state.text === replacement,
    'editable mirror select-all replacement',
    null,
    config.emailId
  );
  const replacedMirror = await waitForEditableMirror(
    page,
    (state) =>
      state.activeY901Id === config.emailId &&
      state.activeText === replaced.text &&
      state.activeOwner !== '' &&
      state.owned.length === 1 &&
      state.contenteditable.length === 1,
    'editable mirror replacement sync'
  );

  const composition = await runDomComposition(page, {
    id: config.emailId,
    multiline: false,
    preedit: 'ni',
    commit: '\u4f60',
    label: 'editable composition',
  });

  await clickTreeInput(page, 'y901-canvas', tree, config.phoneId);
  const phone = await waitForTextInput(
    page,
    (state) => state.focused === true,
    'phone TextInput focus',
    null,
    config.phoneId
  );
  const phoneMirror = await waitForEditableMirror(
    page,
    (state) =>
      state.activeInsideContainer &&
      state.activeY901Id === config.phoneId &&
      state.activeRole === 'textbox' &&
      state.activeLabel === config.phoneLabel &&
      state.activeContenteditable === 'plaintext-only' &&
      state.owned.length === 1 &&
      state.owned[0].id === config.phoneId &&
      state.contenteditable.length === 1,
    'phone editable mirror focus'
  );
  assert(
    phoneMirror.activeText === phone.text &&
      phoneMirror.activeOwner === emailMirror.activeOwner,
    `phone mirror mismatch: ${JSON.stringify({
      mirror: phoneMirror.activeText,
      widget: phone.text,
      owner: phoneMirror.activeOwner,
      emailOwner: emailMirror.activeOwner,
    })}`
  );

  await clickTreeInput(page, 'y901-canvas', tree, config.sensitiveId);
  const sensitive = await waitForEditableMirror(
    page,
    (state) =>
      state.ime.exists &&
      state.ime.active === true &&
      state.ime.type === 'password' &&
      state.ime.ariaHidden !== 'true' &&
      state.ime.valueEmpty === true &&
      state.textarea.exists &&
      state.textarea.active === false &&
      state.textarea.ariaHidden === 'true' &&
      state.textarea.valueEmpty === true &&
      state.secretLeak.any === false &&
      state.owned.length === 0 &&
      state.contenteditable.length === 0,
    'sensitive password native fallback'
  );
  assert(
    sensitive.secretLeak?.any === false,
    `sensitive value leaked into the ARIA mirror: ${JSON.stringify(
      sensitive.secretLeak
    )}`
  );

  await clickTreeInput(page, 'y901-canvas', tree, config.phoneId);
  const phoneAgain = await waitForEditableMirror(
    page,
    (state) =>
      state.activeInsideContainer &&
      state.activeY901Id === config.phoneId &&
      state.activeContenteditable === 'plaintext-only' &&
      state.activeOwner === phoneMirror.activeOwner &&
      state.owned.length === 1 &&
      state.contenteditable.length === 1,
    'phone mirror after password fallback'
  );
  assert(
    phoneAgain.activeText === phone.text,
    `phone mirror after fallback changed: ${JSON.stringify(
      phoneAgain.activeText
    )} != ${JSON.stringify(phone.text)}`
  );

  const disposeInvoked = await page.evaluate(() => {
    if (typeof window.y901Dispose !== 'function') return false;
    window.y901Dispose();
    return true;
  });
  assert(disposeInvoked, 'editable mirror page did not expose y901Dispose');
  const disposed = await waitForEditableMirror(
    page,
    (state) =>
      !state.containerExists &&
      !state.ime.exists &&
      !state.textarea.exists &&
      state.owned.length === 0,
    'editable mirror dispose cleanup'
  );
  const canvasStayed = await page.evaluate(
    () => Boolean(document.getElementById('y901-canvas'))
  );
  assert(canvasStayed, 'dispose removed the canvas');

  const result = {
    canvas: render,
    email: {
      role: emailMirror.activeRole,
      label: emailMirror.activeLabel,
      owner: emailMirror.activeOwner,
      initial: emailInitial.text,
    },
    ascii: {
      text: ascii.text,
      mirrorText: asciiMirror.activeText,
      focusOffset: asciiMirror.selection.focusOffset,
    },
    backspace: {
      text: backspace.text,
      mirrorText: backspaceMirror.activeText,
      focusOffset: backspaceMirror.selection.focusOffset,
    },
    unicode: {
      text: unicode.text,
      mirrorText: unicodeMirror.activeText,
      enterText: enterMirror.activeText,
    },
    composition,
    selectAll: {
      anchor: selected.anchor,
      cursor: selected.cursor,
      mirrorAnchor: selectedMirror.selection.anchorOffset,
      mirrorFocus: selectedMirror.selection.focusOffset,
      text: replaced.text,
      mirrorText: replacedMirror.activeText,
    },
    phone: {
      text: phone.text,
      mirrorText: phoneMirror.activeText,
      owner: phoneMirror.activeOwner,
      afterFallback: phoneAgain.activeText,
    },
    sensitive: {
      activeId: sensitive.ime.id,
      type: sensitive.ime.type,
      proxyValueLength: sensitive.ime.valueLength,
      proxyValueEmpty: sensitive.ime.valueEmpty,
      textareaValueLength: sensitive.textarea.valueLength,
      textareaValueEmpty: sensitive.textarea.valueEmpty,
      textareaActive: sensitive.textarea.active,
      textareaAriaHidden: sensitive.textarea.ariaHidden,
      ownedNodes: sensitive.owned.length,
      contenteditableNodes: sensitive.contenteditable.length,
      secretLeak: sensitive.secretLeak,
    },
    disposal: {
      containerExists: disposed.containerExists,
      imeExists: disposed.ime.exists,
      textareaExists: disposed.textarea.exists,
      ownedNodes: disposed.owned.length,
      canvasStayed,
    },
  };
  await finishPage(checked, 'editable');
  return result;
}

async function runEditableTextArea(browser, name) {
  const checked = await newCheckedPage(browser, name);
  const { page } = checked;
  await openPage(
    checked,
    '/textarea-editable.html',
    'Y901 editable textarea ready',
    'Y901 editable textarea FAIL',
    'editable-textarea'
  );
  const render = await canvasStats(page, 'y901-canvas');
  const tree = await waitForTree(
    page,
    (next) => {
      const note = findNode(next, 'note-in');
      const after = findNode(next, 'after-in');
      return Boolean(
        note?.rect &&
          note.rect.w > 0 &&
          note.rect.h > 0 &&
          after?.rect &&
          after.rect.w > 0 &&
          after.rect.h > 0
      );
    },
    'editable textarea semantic tree'
  );

  await clickTreeInput(page, 'y901-canvas', tree, 'note-in');
  const initial = await waitForTextArea(
    page,
    (state) => state.focused === true,
    'editable textarea initial focus',
    'note-in'
  );
  assert(
    initial.text === '\u7b2c\u4e00\u884c\n\u7b2c\u4e8c\u884c',
    `editable textarea initial text mismatch: ${JSON.stringify(initial)}`
  );
  const initialMirror = await waitForEditableMirror(
    page,
    (state) =>
      state.activeInsideContainer &&
      state.activeY901Id === 'note-in' &&
      state.activeRole === 'textbox' &&
      state.activeLabel === '\u5907\u6ce8' &&
      state.activeContenteditable === 'plaintext-only' &&
      state.activeMultiline === 'true' &&
      /white-space:\s*pre-wrap/.test(state.activeStyle) &&
      state.activeTailSentinel === false &&
      state.activeOwner !== '' &&
      state.owned.length === 1 &&
      state.contenteditable.length === 1 &&
      state.ime.active === false &&
      state.ime.ariaHidden === 'true' &&
      state.textarea.active === false &&
      state.textarea.ariaHidden === 'true',
    'editable textarea mirror focus'
  );
  assert(
    initialMirror.activeText === initial.text,
    `editable textarea mirror mismatch: mirror=${JSON.stringify(
      initialMirror.activeText
    )} widget=${JSON.stringify(initial.text)}`
  );

  await page.keyboard.press('Control+End');
  const end = await waitForTextArea(
    page,
    (state) => state.cursor === state.len && state.len > 0,
    'editable textarea Ctrl+End',
    'note-in'
  );
  await waitForEditableMirror(
    page,
    (state) =>
      state.activeY901Id === 'note-in' &&
      state.selection.focusOffset ===
        utf16OffsetFromUtf8Byte(end.text, end.cursor),
    'editable textarea Ctrl+End selection sync'
  );

  await page.keyboard.insertText('\u200B');
  const zeroWidth = await waitForTextArea(
    page,
    (state) => state.text === `${end.text}\u200B`,
    'editable textarea legitimate U+200B',
    'note-in'
  );
  const zeroWidthMirror = await waitForEditableMirror(
    page,
    (state) =>
      state.activeY901Id === 'note-in' &&
      state.activeText === zeroWidth.text &&
      state.activeTailSentinel === false,
    'editable textarea legitimate U+200B mirror sync'
  );
  await page.keyboard.press('Backspace');
  const zeroWidthRemoved = await waitForTextArea(
    page,
    (state) => state.text === end.text,
    'editable textarea remove legitimate U+200B',
    'note-in'
  );
  await waitForEditableMirror(
    page,
    (state) =>
      state.activeY901Id === 'note-in' &&
      state.activeText === zeroWidthRemoved.text &&
      state.activeTailSentinel === false,
    'editable textarea remove legitimate U+200B mirror sync'
  );

  await page.keyboard.type('abc');
  const ascii = await waitForTextArea(
    page,
    (state) => state.text === `${zeroWidthRemoved.text}abc`,
    'editable textarea ASCII',
    'note-in'
  );
  const asciiMirror = await waitForEditableMirror(
    page,
    (state) =>
      state.activeY901Id === 'note-in' &&
      state.activeText === ascii.text &&
      state.selection.focusOffset ===
        utf16OffsetFromUtf8Byte(ascii.text, ascii.cursor),
    'editable textarea ASCII sync'
  );

  await page.keyboard.press('Backspace');
  const backspaceText = Array.from(ascii.text).slice(0, -1).join('');
  const backspace = await waitForTextArea(
    page,
    (state) => state.text === backspaceText,
    'editable textarea Backspace',
    'note-in'
  );
  await waitForEditableMirror(
    page,
    (state) =>
      state.activeY901Id === 'note-in' &&
      state.activeText === backspaceText,
    'editable textarea Backspace sync'
  );
  await page.keyboard.type('c');
  await waitForTextArea(
    page,
    (state) => state.text === ascii.text,
    'editable textarea retype after Backspace',
    'note-in'
  );

  await page.keyboard.press('Enter');
  const expectedEnter = `${ascii.text}\n`;
  const enter = await waitForTextArea(
    page,
    (state) => state.text === expectedEnter && state.cursor === state.len,
    'editable textarea Enter',
    'note-in'
  );
  const enterMirror = await waitForEditableMirror(
    page,
    (state) =>
      state.activeY901Id === 'note-in' &&
      state.activeText === enter.text &&
      state.activeTailSentinel === true &&
      state.selection.focusOffset ===
        utf16OffsetFromUtf8Byte(enter.text, enter.len),
    'editable textarea Enter sync'
  );
  await page.keyboard.type('z');
  const continued = await waitForTextArea(
    page,
    (state) => state.text === `${enter.text}z`,
    'editable textarea typing after Enter',
    'note-in'
  );
  const continuedMirror = await waitForEditableMirror(
    page,
    (state) =>
      state.activeY901Id === 'note-in' &&
      state.activeText === continued.text &&
      state.activeTailSentinel === false,
    'editable textarea typing after Enter sync'
  );

  await page.keyboard.press('Control+A');
  const selected = await waitForTextArea(
    page,
    (state) =>
      state.anchor === 0 && state.cursor === state.len && state.len > 0,
    'editable textarea Ctrl+A',
    'note-in'
  );
  await waitForEditableMirror(
    page,
    (state) =>
      state.activeY901Id === 'note-in' &&
      state.selection.anchorOffset === 0 &&
      state.selection.focusOffset ===
        utf16OffsetFromUtf8Byte(selected.text, selected.len),
    'editable textarea select-all sync'
  );
  const replacement = '\u66ff\u6362\n\u5b8c\u6210';
  await page.keyboard.insertText('\u66ff\u6362');
  await waitForTextArea(
    page,
    (state) => state.text === '\u66ff\u6362',
    'editable textarea replacement prefix',
    'note-in'
  );
  await page.keyboard.press('Enter');
  await waitForTextArea(
    page,
    (state) => state.text === '\u66ff\u6362\n',
    'editable textarea replacement newline',
    'note-in'
  );
  await page.keyboard.insertText('\u5b8c\u6210');
  const replaced = await waitForTextArea(
    page,
    (state) => state.text === replacement,
    'editable textarea full replacement',
    'note-in'
  );
  const replacedMirror = await waitForEditableMirror(
    page,
    (state) =>
      state.activeY901Id === 'note-in' &&
      state.activeText === replacement &&
      state.owned.length === 1 &&
      state.contenteditable.length === 1 &&
      state.activeTailSentinel === false,
    'editable textarea replacement sync'
  );

  await clickTreeInput(page, 'y901-canvas', tree, 'after-in');
  const after = await waitForTextInput(
    page,
    (state) => state.focused === true,
    'editable textarea single-line focus',
    null,
    'after-in'
  );
  const afterMirror = await waitForEditableMirror(
    page,
    (state) =>
      state.activeInsideContainer &&
      state.activeY901Id === 'after-in' &&
      state.activeContenteditable === 'plaintext-only' &&
      state.activeMultiline === 'false' &&
      state.activeStyle === '' &&
      state.owned.length === 1 &&
      state.owned[0].id === 'after-in' &&
      state.contenteditable.length === 1 &&
      state.contenteditable[0].id === 'after-in',
    'editable textarea switch to single-line mirror'
  );
  assert(
    afterMirror.activeText === after.text,
    `editable textarea single-line mirror mismatch: ${JSON.stringify({
      mirror: afterMirror.activeText,
      widget: after.text,
    })}`
  );
  const noteCleaned = await page.evaluate(() => {
    const node = Array.from(
      document.getElementById('y901-a11y')?.querySelectorAll('[data-y901-id]') ??
        []
    ).find(
      (candidate) => candidate.getAttribute('data-y901-id') === 'note-in'
    );
    return node
      ? {
          contenteditable: node.getAttribute('contenteditable'),
          owner: node.getAttribute('data-y901-editable-owner'),
          style: node.getAttribute('style'),
        }
      : null;
  });
  assert(
    noteCleaned &&
      noteCleaned.contenteditable === null &&
      noteCleaned.owner === null &&
      noteCleaned.style === null,
    `editable textarea note-in retained editable attrs: ${JSON.stringify(
      noteCleaned
    )}`
  );

  await page.keyboard.press('Enter');
  await sleep(250);
  const singleEnter = await readTextInput(page, null, 'after-in');
  const singleEnterMirror = await readEditableMirrorState(page);
  assert(
    singleEnter.text === after.text &&
      singleEnterMirror.activeText === after.text &&
      !/[\r\n\u2028\u2029]/.test(singleEnterMirror.activeText),
    `editable textarea single-line Enter accepted: ${JSON.stringify({
      widget: singleEnter.text,
      mirror: singleEnterMirror.activeText,
    })}`
  );

  await clickTreeInput(page, 'y901-canvas', tree, 'note-in');
  const restored = await waitForTextArea(
    page,
    (state) => state.focused === true && state.text === replacement,
    'editable textarea switch back',
    'note-in'
  );
  const restoredMirror = await waitForEditableMirror(
    page,
    (state) =>
      state.activeY901Id === 'note-in' &&
      state.activeContenteditable === 'plaintext-only' &&
      state.activeMultiline === 'true' &&
      /white-space:\s*pre-wrap/.test(state.activeStyle) &&
      state.activeText === replacement &&
      state.owned.length === 1 &&
      state.contenteditable.length === 1 &&
      state.activeTailSentinel === false,
    'editable textarea restore multiline mirror'
  );

  const composition = await runDomComposition(page, {
    id: 'note-in',
    multiline: true,
    preedit: 'ni',
    commit: '\u4f60',
    label: 'editable textarea composition',
  });

  const disposeInvoked = await page.evaluate(() => {
    if (typeof window.y901Dispose !== 'function') return false;
    window.y901Dispose();
    return true;
  });
  assert(
    disposeInvoked,
    'editable textarea page did not expose y901Dispose'
  );
  const disposed = await waitForEditableMirror(
    page,
    (state) =>
      !state.containerExists &&
      !state.ime.exists &&
      !state.textarea.exists &&
      state.owned.length === 0 &&
      state.contenteditable.length === 0,
    'editable textarea dispose cleanup'
  );
  const canvasStayed = await page.evaluate(
    () => Boolean(document.getElementById('y901-canvas'))
  );
  assert(canvasStayed, 'editable textarea dispose removed the canvas');

  const result = {
    canvas: render,
    initial: {
      text: initial.text,
      mirrorText: initialMirror.activeText,
      style: initialMirror.activeStyle,
      tailSentinel: initialMirror.activeTailSentinel,
    },
    zeroWidth: {
      text: zeroWidth.text,
      mirrorText: zeroWidthMirror.activeText,
      tailSentinel: zeroWidthMirror.activeTailSentinel,
      removedText: zeroWidthRemoved.text,
    },
    ascii: {
      text: ascii.text,
      mirrorText: asciiMirror.activeText,
      cursor: ascii.cursor,
      backspaceText: backspace.text,
    },
    enter: {
      text: enter.text,
      mirrorText: enterMirror.activeText,
      tailSentinel: enterMirror.activeTailSentinel,
      continuedText: continued.text,
      continuedMirrorText: continuedMirror.activeText,
    },
    composition,
    selectAll: {
      anchor: selected.anchor,
      cursor: selected.cursor,
      text: replaced.text,
      mirrorText: replacedMirror.activeText,
    },
    singleLine: {
      text: after.text,
      mirrorText: afterMirror.activeText,
      multiline: afterMirror.activeMultiline,
      style: afterMirror.activeStyle,
      noteCleaned,
      enterText: singleEnter.text,
      enterMirrorText: singleEnterMirror.activeText,
    },
    restore: {
      text: restored.text,
      mirrorText: restoredMirror.activeText,
      style: restoredMirror.activeStyle,
    },
    disposal: {
      containerExists: disposed.containerExists,
      imeExists: disposed.ime.exists,
      textareaExists: disposed.textarea.exists,
      ownedNodes: disposed.owned.length,
      contenteditableNodes: disposed.contenteditable.length,
      canvasStayed,
    },
  };
  await finishPage(checked, 'editable-textarea');
  return result;
}

async function runTextArea(browser, name) {
  const checked = await newCheckedPage(browser, name);
  const { page } = checked;
  await openPage(
    checked,
    '/textarea.html',
    'Y901 textarea ready',
    'Y901 textarea FAIL',
    'textarea'
  );
  const render = await canvasStats(page, 'y901-canvas');
  const tree = await waitForTree(
    page,
    (next) =>
      Boolean(findNode(next, 'note-in')) &&
      Boolean(findNode(next, 'after-in')),
    'textarea semantic tree'
  );
  const click = await clickTreeInput(page, 'y901-canvas', tree, 'note-in');

  const initialText = '\u7b2c\u4e00\u884c\n\u7b2c\u4e8c\u884c';
  const initial = await waitForTextArea(
    page,
    (state) =>
      state.focused === true &&
      state.text === initialText &&
      state.preedit === '',
    'textarea initial text and focus'
  );
  const initialProxy = await waitForImeProxyDom(
    page,
    (dom) =>
      dom.activeId === 'y901-ime-multiline' &&
      dom.textarea?.active === true &&
      dom.textarea.value === initial.text &&
      dom.textarea.ariaHidden !== 'true' &&
      dom.input?.ariaHidden === 'true' &&
      dom.textarea.selectionStart === initial.text.length &&
      dom.textarea.selectionEnd === initial.text.length,
    'textarea initial focus proxy'
  );

  await page.keyboard.insertText('\u5c3e');
  const appendedText = `${initial.text}\u5c3e`;
  const appended = await waitForTextArea(
    page,
    (state) =>
      state.focused === true &&
      state.text === appendedText &&
      state.preedit === '',
    'textarea append text'
  );
  const appendedProxy = await waitForImeProxyDom(
    page,
    (dom) =>
      dom.textarea?.active === true &&
      dom.textarea.value === appendedText &&
      dom.textarea.selectionStart === appendedText.length &&
      dom.textarea.selectionEnd === appendedText.length,
    'textarea append proxy sync'
  );

  await page.keyboard.press('Enter');
  const newlineText = `${appended.text}\n`;
  const newline = await waitForTextArea(
    page,
    (state) =>
      state.focused === true &&
      state.text === newlineText &&
      state.preedit === '',
    'textarea Enter newline'
  );
  const newlineProxy = await waitForImeProxyDom(
    page,
    (dom) =>
      dom.textarea?.active === true &&
      dom.textarea.value === newlineText &&
      dom.textarea.selectionStart === newlineText.length &&
      dom.textarea.selectionEnd === newlineText.length,
    'textarea newline proxy sync'
  );

  await page.keyboard.press('Control+A');
  const selectedProxy = await waitForImeProxyDom(
    page,
    (dom) =>
      dom.textarea?.active === true &&
      dom.textarea.value === newline.text &&
      dom.textarea.selectionStart === 0 &&
      dom.textarea.selectionEnd === newline.text.length,
    'textarea Ctrl+A selection'
  );

  const replacement = '\u66ff\u6362\n\u5b8c\u6210';
  await page.keyboard.insertText(replacement);
  const replaced = await waitForTextArea(
    page,
    (state) =>
      state.focused === true &&
      state.text === replacement &&
      state.preedit === '',
    'textarea select-all replacement'
  );
  const replacedProxy = await waitForImeProxyDom(
    page,
    (dom) =>
      dom.textarea?.active === true &&
      dom.textarea.value === replacement &&
      dom.textarea.selectionStart === replacement.length &&
      dom.textarea.selectionEnd === replacement.length,
    'textarea replacement proxy sync'
  );

  await clickTreeInput(page, 'y901-canvas', tree, 'after-in');
  const after = await waitForTextInput(
    page,
    (input) => input.focused === true && input.text === 'tail',
    'textarea switch to after-in',
    null,
    'after-in'
  );
  const afterProxy = await waitForImeProxyDom(
    page,
    (dom) =>
      dom.activeId === 'y901-ime' &&
      dom.input?.active === true &&
      dom.input.value === after.text &&
      dom.input.ariaHidden !== 'true' &&
      dom.textarea?.ariaHidden === 'true',
    'textarea switch to single-line proxy'
  );

  await clickTreeInput(page, 'y901-canvas', tree, 'note-in');
  const back = await waitForTextArea(
    page,
    (state) =>
      state.focused === true &&
      state.text === replacement &&
      state.preedit === '',
    'textarea switch back'
  );
  const backProxy = await waitForImeProxyDom(
    page,
    (dom) =>
      dom.activeId === 'y901-ime-multiline' &&
      dom.textarea?.active === true &&
      dom.textarea.value === back.text &&
      dom.textarea.ariaHidden !== 'true' &&
      dom.input?.ariaHidden === 'true',
    'textarea switch back to multiline proxy'
  );

  const result = {
    canvas: render,
    click,
    initialText: initial.text,
    initialActiveId: initialProxy.activeId,
    initialProxyValue: initialProxy.textarea.value,
    initialSelection: [
      initialProxy.textarea.selectionStart,
      initialProxy.textarea.selectionEnd,
    ],
    appendedText: appended.text,
    appendedProxyValue: appendedProxy.textarea.value,
    newlineText: newline.text,
    newlineProxyValue: newlineProxy.textarea.value,
    selectedRange: [
      selectedProxy.textarea.selectionStart,
      selectedProxy.textarea.selectionEnd,
    ],
    replacedText: replaced.text,
    replacedProxyValue: replacedProxy.textarea.value,
    afterText: after.text,
    afterActiveId: afterProxy.activeId,
    afterTextareaHidden: afterProxy.textarea.ariaHidden === 'true',
    backText: back.text,
    backActiveId: backProxy.activeId,
    backInputHidden: backProxy.input.ariaHidden === 'true',
  };
  await finishPage(checked, 'textarea');
  return result;
}

async function readFullscreen(page) {
  const raw = await page.evaluate(() =>
    typeof window.y901FullscreenProbe === 'function'
      ? window.y901FullscreenProbe()
      : null
  );
  return raw ? JSON.parse(raw) : null;
}

async function waitForFullscreen(page, predicate, label) {
  const deadline = Date.now() + 5000;
  let last = null;
  while (Date.now() < deadline) {
    last = await readFullscreen(page);
    if (last && predicate(last)) return last;
    await sleep(50);
  }
  throw new Error(`${label} timeout; status=${JSON.stringify(last)}`);
}

async function runFullscreen(browser, name) {
  const checked = await newCheckedPage(browser, name);
  const { page } = checked;
  await openPage(
    checked,
    '/fullscreen.html',
    'Y901 fullscreen',
    'FULLSCREEN FAIL',
    'fullscreen'
  );
  const initial = await waitForFullscreen(page, () => true, 'fullscreen probe');
  if (!initial.supported) {
    const result = {
      status: 'SKIP',
      supported: false,
      reason: 'document.fullscreenEnabled is false in this headless browser',
    };
    await finishPage(checked, 'fullscreen-unsupported');
    return result;
  }

  // page.evaluate itself refreshes transient activation in these headless
  // builds. Schedule the no-gesture call inside a page timer instead; once
  // activation expires, the backend sees the same state a real idle page does.
  const activation = await page.evaluate(() => {
    const state = navigator.userActivation;
    return {
      present: Boolean(state),
      active: state ? state.isActive === true : null,
    };
  });

  const noGesture = await page.evaluate(
    () =>
      new Promise((resolve) => {
        setTimeout(() => {
          const state = navigator.userActivation;
          let error = '';
          try {
            window.y901SetFullscreen(true);
          } catch (caught) {
            error = String(caught?.message ?? caught);
          }
          resolve({
            supported: document.fullscreenEnabled === true,
            activation: {
              present: Boolean(state),
              active: state ? state.isActive === true : null,
            },
            error,
            probe: JSON.parse(window.y901FullscreenProbe()),
          });
        }, 6500);
      })
  );
  assert(
    noGesture.supported,
    'document.fullscreenEnabled must stay true for the no-gesture check'
  );
  assert(
    noGesture.activation.present === true &&
      noGesture.activation.active === false,
    `fullscreen timer must run after activation expires: ${JSON.stringify(
      noGesture.activation
    )}`
  );
  assert(
    noGesture.error.includes('手势'),
    `fullscreen no-gesture call should be rejected: ${JSON.stringify(
      noGesture
    )}`
  );
  assert(
    noGesture.probe.supported === true &&
      noGesture.probe.active === false &&
      noGesture.probe.error === '',
    `fullscreen no-gesture state changed: ${JSON.stringify(noGesture.probe)}`
  );

  await page.click('#fs-enter');
  const entered = await waitForFullscreen(
    page,
    (status) => status.active || Boolean(status.error),
    'fullscreen enter'
  );
  assert(
    entered.active && !entered.error,
    `fullscreen enter failed: ${entered.error || 'not active'}`
  );

  const exit = await page.evaluate(() => {
    try {
      window.y901SetFullscreen(false);
      return { ok: true, error: '' };
    } catch (error) {
      return { ok: false, error: String(error?.message ?? error) };
    }
  });
  const exited = await waitForFullscreen(
    page,
    (status) => !status.active || Boolean(status.error),
    'fullscreen exit'
  );
  assert(
    !exited.active && !exited.error && !exit.error,
    `fullscreen exit failed: ${exited.error || exit.error || 'still active'}`
  );

  const result = {
    status: 'PASS',
    supported: true,
    idleCheck: 'PASS',
    noGesture,
    activation,
    entered: true,
    exited: true,
  };
  await finishPage(checked, 'fullscreen');
  return result;
}

async function readMultiText(page, instanceId, nodeId = 'user-in') {
  const raw = await page.evaluate(
    ({ runtimeId, id }) => window.y901Multi?.textInputProbeFor
      ? window.y901Multi.textInputProbeFor(runtimeId, id)
      : null,
    { runtimeId: instanceId, id: nodeId }
  );
  return raw ? JSON.parse(raw) : null;
}

async function waitForMultiText(page, instanceId, predicate, label) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  while (Date.now() < deadline) {
    last = await readMultiText(page, instanceId);
    if (last && predicate(last)) return last;
    await sleep(50);
  }
  throw new Error(`${label} timeout; input=${JSON.stringify(last)}`);
}

async function runMulti(browser, name) {
  const checked = await newCheckedPage(browser, name);
  const { page } = checked;
  await openPage(
    checked,
    '/multi.html',
    'Y901 multi ready',
    'Y901 multi FAIL',
    'multi'
  );
  const ready = await page.evaluate(() => window.y901Multi?.ready === true);
  assert(ready, 'multi page did not report ready');

  const leftTree = await waitForTree(
    page,
    (tree) => Boolean(findNode(tree, 'user-in')),
    'left semantic tree',
    'left'
  );
  const rightTree = await waitForTree(
    page,
    (tree) => Boolean(findNode(tree, 'user-in')),
    'right semantic tree',
    'right'
  );
  const initialLeft = await waitForMultiText(page, 'left', () => true, 'left initial');
  const initialRight = await waitForMultiText(page, 'right', () => true, 'right initial');
  assert(initialLeft.text === 'admin', `left initial should be admin, got ${initialLeft.text}`);
  assert(initialRight.text === 'admin', `right initial should be admin, got ${initialRight.text}`);

  const leftCanvas = await canvasStats(page, 'canvas-left');
  const rightCanvas = await canvasStats(page, 'canvas-right');

  await clickTreeInput(page, 'canvas-left', leftTree, 'user-in', 'left');
  assert(
    (await activeElementId(page)) === 'y901-ime-left',
    'left click must focus y901-ime-left'
  );
  await page.keyboard.type('Z');
  const leftTyped = await waitForMultiText(
    page,
    'left',
    (input) => input.text === `${initialLeft.text}Z`,
    'left type Z'
  );
  const rightAfterLeft = await readMultiText(page, 'right');
  assert(
    rightAfterLeft.text === initialRight.text,
    `left input leaked into right: ${rightAfterLeft.text}`
  );

  await clickTreeInput(page, 'canvas-right', rightTree, 'user-in', 'right');
  assert(
    (await activeElementId(page)) === 'y901-ime-right',
    'right click must focus y901-ime-right'
  );
  await page.keyboard.type('Y');
  const rightTyped = await waitForMultiText(
    page,
    'right',
    (input) => input.text === `${initialRight.text}Y`,
    'right type Y'
  );
  const leftAfterRight = await readMultiText(page, 'left');
  assert(
    leftAfterRight.text === leftTyped.text,
    `right input leaked into left: ${leftAfterRight.text}`
  );

  const leftSurface = await waitForFocusSurface(
    page,
    (surface) =>
      surface.containerExists &&
      surface.focusedIds.length === 1 &&
      surface.focusedIds[0] === 'y901-a11y-left-user-in',
    'left ARIA namespace/focus',
    'y901-a11y-left',
    'y901-ime-left'
  );
  const rightSurface = await waitForFocusSurface(
    page,
    (surface) =>
      surface.containerExists &&
      surface.focusedIds.length === 1 &&
      surface.focusedIds[0] === 'y901-a11y-right-user-in' &&
      surface.activeId === 'y901-ime-right',
    'right ARIA namespace/focus',
    'y901-a11y-right',
    'y901-ime-right'
  );

  const result = {
    leftCanvas,
    rightCanvas,
    leftInitial: initialLeft.text,
    rightInitial: initialRight.text,
    leftTyped: leftTyped.text,
    rightTyped: rightTyped.text,
    leftFocus: leftSurface.focusedIds[0],
    rightFocus: rightSurface.focusedIds[0],
  };
  await finishPage(checked, 'multi');
  return result;
}

async function runEditableMulti(browser, name) {
  const checked = await newCheckedPage(browser, name);
  const { page } = checked;
  await openPage(
    checked,
    '/multi-editable.html',
    'Y901 multi editable ready',
    'Y901 multi editable FAIL',
    'editable-multi'
  );
  const ready = await page.evaluate(() => window.y901Multi?.ready === true);
  assert(ready, 'multi editable page did not report ready');

  const leftTree = await waitForTree(
    page,
    (tree) => Boolean(findNode(tree, 'user-in')),
    'left editable semantic tree',
    'left'
  );
  const rightTree = await waitForTree(
    page,
    (tree) => Boolean(findNode(tree, 'user-in')),
    'right editable semantic tree',
    'right'
  );
  const initialLeft = await waitForMultiText(
    page,
    'left',
    () => true,
    'left editable initial'
  );
  const initialRight = await waitForMultiText(
    page,
    'right',
    () => true,
    'right editable initial'
  );
  const leftCanvas = await canvasStats(page, 'canvas-left');
  const rightCanvas = await canvasStats(page, 'canvas-right');

  await clickTreeInput(page, 'canvas-left', leftTree, 'user-in', 'left');
  const leftMirror = await waitForEditableMirror(
    page,
    (state) =>
      state.containerExists &&
      state.activeInsideContainer &&
      state.activeY901Id === 'user-in' &&
      state.activeContenteditable === 'plaintext-only' &&
      state.activeOwner.includes('left') &&
      state.owned.length === 1 &&
      state.contenteditable.length === 1 &&
      state.ime.active === false &&
      state.ime.ariaHidden === 'true' &&
      state.textarea.active === false &&
      state.textarea.ariaHidden === 'true',
    'left editable mirror focus',
    'y901-a11y-left',
    'y901-ime-left'
  );
  assert(
    leftMirror.activeText === initialLeft.text,
    `left mirror text mismatch: mirror=${JSON.stringify(
      leftMirror.activeText
    )} widget=${JSON.stringify(initialLeft.text)}`
  );
  const rightIdle = await waitForEditableMirror(
    page,
    (state) =>
      state.containerExists &&
      state.owned.length === 0 &&
      state.contenteditable.length === 0,
    'right idle while left is focused',
    'y901-a11y-right',
    'y901-ime-right'
  );

  await page.keyboard.type('L');
  const leftTyped = await waitForMultiText(
    page,
    'left',
    (state) => state.text === `${initialLeft.text}L`,
    'left editable ASCII input'
  );
  await waitForEditableMirror(
    page,
    (state) =>
      state.activeY901Id === 'user-in' &&
      state.activeText === leftTyped.text &&
      state.owned.length === 1 &&
      state.contenteditable.length === 1,
    'left editable text sync',
    'y901-a11y-left',
    'y901-ime-left'
  );
  const rightUntouched = await waitForMultiText(
    page,
    'right',
    (state) => state.text === initialRight.text,
    'right text isolated from left input'
  );

  await clickTreeInput(page, 'canvas-right', rightTree, 'user-in', 'right');
  const rightMirror = await waitForEditableMirror(
    page,
    (state) =>
      state.containerExists &&
      state.activeInsideContainer &&
      state.activeY901Id === 'user-in' &&
      state.activeContenteditable === 'plaintext-only' &&
      state.activeOwner.includes('right') &&
      state.owned.length === 1 &&
      state.contenteditable.length === 1,
    'right editable mirror focus',
    'y901-a11y-right',
    'y901-ime-right'
  );
  assert(
    rightMirror.activeText === initialRight.text,
    `right mirror text mismatch: mirror=${JSON.stringify(
      rightMirror.activeText
    )} widget=${JSON.stringify(initialRight.text)}`
  );
  assert(
    leftMirror.activeOwner !== rightMirror.activeOwner,
    `left/right editable owners must differ: ${leftMirror.activeOwner}`
  );
  const leftIdle = await waitForEditableMirror(
    page,
    (state) =>
      state.owned.length === 0 &&
      state.contenteditable.length === 0 &&
      state.activeInsideContainer === false,
    'left leaves editable surface when right is focused',
    'y901-a11y-left',
    'y901-ime-left'
  );

  await page.keyboard.type('R');
  const rightTyped = await waitForMultiText(
    page,
    'right',
    (state) => state.text === `${initialRight.text}R`,
    'right editable ASCII input'
  );
  await waitForEditableMirror(
    page,
    (state) =>
      state.activeY901Id === 'user-in' &&
      state.activeText === rightTyped.text &&
      state.owned.length === 1 &&
      state.contenteditable.length === 1,
    'right editable text sync',
    'y901-a11y-right',
    'y901-ime-right'
  );
  const leftStill = await waitForMultiText(
    page,
    'left',
    (state) => state.text === leftTyped.text,
    'left text isolated from right input'
  );

  const disposed = await page.evaluate(() =>
    window.y901Multi.disposeInstance('right')
  );
  assert(disposed?.ok, `dispose right failed: ${JSON.stringify(disposed)}`);
  const rightGone = await waitForEditableMirror(
    page,
    (state) =>
      !state.containerExists && !state.ime.exists && !state.textarea.exists,
    'right editable runtime dispose',
    'y901-a11y-right',
    'y901-ime-right'
  );

  // 换一个横向落点，避免 TextInput 的 400ms 双击检测把重新进入当成选词。
  await clickTreeInput(
    page,
    'canvas-left',
    leftTree,
    'user-in',
    'left',
    12
  );
  const leftAgain = await waitForEditableMirror(
    page,
    (state) =>
      state.activeInsideContainer &&
      state.activeY901Id === 'user-in' &&
      state.activeContenteditable === 'plaintext-only' &&
      state.owned.length === 1 &&
      state.contenteditable.length === 1,
    'left re-enters editable mirror after right dispose',
    'y901-a11y-left',
    'y901-ime-left'
  );
  assert(
    leftAgain.activeText === leftTyped.text,
    `left mirror changed after right dispose: ${JSON.stringify(
      leftAgain.activeText
    )} != ${JSON.stringify(leftTyped.text)}`
  );
  await page.keyboard.type('K');
  const leftFinal = await waitForMultiText(
    page,
    'left',
    (state) => state.text === `${leftTyped.text}K`,
    'left editable input after right dispose'
  );
  await waitForEditableMirror(
    page,
    (state) =>
      state.activeY901Id === 'user-in' &&
      state.activeText === leftFinal.text &&
      state.owned.length === 1 &&
      state.contenteditable.length === 1,
    'left editable sync after right dispose',
    'y901-a11y-left',
    'y901-ime-left'
  );

  const result = {
    leftCanvas,
    rightCanvas,
    initial: {
      left: initialLeft.text,
      right: initialRight.text,
    },
    left: {
      typed: leftTyped.text,
      mirror: leftMirror.activeText,
      owner: leftMirror.activeOwner,
      idleOwned: leftIdle.owned.length,
      idleContenteditable: leftIdle.contenteditable.length,
    },
    right: {
      typed: rightTyped.text,
      mirror: rightMirror.activeText,
      untouchedByLeft: rightUntouched.text,
      idleOwned: rightIdle.owned.length,
      idleContenteditable: rightIdle.contenteditable.length,
      disposed:
        !rightGone.containerExists && !rightGone.ime.exists,
    },
    owners: {
      left: leftMirror.activeOwner,
      right: rightMirror.activeOwner,
      distinct: leftMirror.activeOwner !== rightMirror.activeOwner,
    },
    isolation: {
      leftStill: leftStill.text,
      leftAgain: leftAgain.activeText,
      leftFinal: leftFinal.text,
    },
  };
  await finishPage(checked, 'editable-multi');
  return result;
}

async function runWebgl(browser, name) {
  const checked = await newCheckedPage(browser, name);
  const { page } = checked;
  await openPage(
    checked,
    '/webgl.html',
    'Y901 WEBGL READY',
    'Y901 WEBGL FAIL',
    'webgl'
  );
  const first = await waitForRendererProbe(
    page,
    (state) =>
      state.renderer !== 'webgl2' ||
      (state.webglSceneReady === true &&
        state.gpuFrames > 0 &&
        state.uploadedFrames > 0),
    'webgl scene first frame'
  );
  assert(first.uploadedFrames > 0, 'WebGL page did not upload a first frame');
  assert(!first.webglError, `WebGL initialization error: ${first.webglError}`);

  if (first.renderer !== 'webgl2') {
    const result = {
      status: 'SKIP',
      renderer: first.renderer,
      reason: 'WebGL2 unavailable in this headless browser',
    };
    await finishPage(checked, 'webgl-2d-fallback');
    return result;
  }

  await sleep(250);
  const ready = await readRendererProbe(page);
  if (
    ready.renderer !== 'webgl2' ||
    ready.webglSceneReady !== true ||
    ready.webglSceneError ||
    ready.webglSceneDisabled
  ) {
    throw new Error(
      `WebGL2 scene pipeline is not ready: renderer=${ready.renderer} ` +
        `ready=${ready.webglSceneReady} disabled=${ready.webglSceneDisabled} ` +
        `error=${ready.webglSceneError || ready.webglError || 'none'}`
    );
  }
  if (
    Number(ready.gpuInstances) <= 0 ||
    Number(ready.gpuDrawnInstances) <= 0 ||
    Number(ready.gpuBatches) <= 0
  ) {
    throw new Error(
      `WebGL2 scene submitted no instances: instances=${ready.gpuInstances} ` +
        `drawn=${ready.gpuDrawnInstances} batches=${ready.gpuBatches}`
    );
  }

  const idle = await waitForRendererProbe(
    page,
    (state) =>
      state.renderCalls > ready.renderCalls &&
      state.skippedFrames > ready.skippedFrames,
    'webgl idle skip frame'
  );
  if (
    idle.gpuFrames !== ready.gpuFrames ||
    idle.uploadedFrames !== ready.uploadedFrames
  ) {
    throw new Error(
      `idle frame submitted GPU work: gpuFrames=${idle.gpuFrames} ` +
        `(was ${ready.gpuFrames}) uploadedFrames=${idle.uploadedFrames} ` +
        `(was ${ready.uploadedFrames})`
    );
  }

  const before = await readRendererProbe(page);
  const lose = await page.evaluate(() =>
    window.y901WebglTest?.lose?.() ?? { ok: false, error: 'y901WebglTest missing' }
  );
  if (!lose.ok) {
    const result = {
      status: 'PASS',
      renderer: first.renderer,
      recovery: 'SKIP',
      reason: lose.error,
      gpuFrames: ready.gpuFrames,
      gpuInstances: ready.gpuInstances,
      gpuDrawnInstances: ready.gpuDrawnInstances,
      gpuBatches: ready.gpuBatches,
      gpuAtlasBytes: ready.gpuAtlasBytes,
      idleGpuDelta: idle.gpuFrames - ready.gpuFrames,
      idleUploadDelta: idle.uploadedFrames - ready.uploadedFrames,
    };
    await finishPage(checked, 'webgl-no-loss-extension');
    return result;
  }
  const lost = await page.waitForFunction(
    (start) => {
      const state = JSON.parse(window.y901RendererProbe());
      return (
        state.webglContextLost === true &&
        state.webglLostEvents > start.webglLostEvents
      );
    },
    before,
    { timeout: timeoutMs }
  ).then(() => page.evaluate(() => JSON.parse(window.y901RendererProbe())));

  const restore = await page.evaluate(() =>
    window.y901WebglTest?.restore?.() ?? { ok: false, error: 'y901WebglTest missing' }
  );
  assert(restore.ok, `WebGL restore request failed: ${restore.error}`);
  const recovered = await page.waitForFunction(
    (start) => {
      const state = JSON.parse(window.y901RendererProbe());
      return (
        state.webglContextLost === false &&
        state.webglRestoredEvents > start.webglRestoredEvents &&
        state.webglRebuilds > start.webglRebuilds &&
        state.uploadedFrames > start.uploadedFrames &&
        state.webglSceneReady === true &&
        state.lastUpload === 'full' &&
        !state.webglError
      );
    },
    before,
    { timeout: timeoutMs }
  ).then(() => page.evaluate(() => JSON.parse(window.y901RendererProbe())));

  const tree = await waitForTree(
    page,
    (next) => Boolean(findNode(next, 'user-in')),
    'webgl semantic tree'
  );
  const initialValue = String(findNode(tree, 'user-in').value ?? '');
  await clickTreeInput(page, 'y901-canvas', tree, 'user-in');
  await page.keyboard.type('Z');
  const typed = await waitForTextInput(
    page,
    (input) => input.text === `${initialValue}Z`,
    'webgl type Z'
  );
  const changed = await waitForRendererProbe(
    page,
    (state) =>
      state.gpuFrames > recovered.gpuFrames &&
      state.uploadedFrames > recovered.uploadedFrames &&
      state.gpuAtlasUploads > (before.gpuAtlasUploads ?? 0) &&
      state.webglSceneReady === true,
    'webgl input re-enters scene and re-uploads atlas'
  );
  if (
    changed.webglSceneDisabled ||
    Number(changed.gpuAtlasUploads) <= Number(before.gpuAtlasUploads ?? 0) ||
    Number(changed.gpuDrawnInstances) <= 0
  ) {
    throw new Error(
      `WebGL2 scene stats after input are incomplete: disabled=${changed.webglSceneDisabled} ` +
        `atlasUploads=${changed.gpuAtlasUploads}/${before.gpuAtlasUploads ?? 0} ` +
        `drawn=${changed.gpuDrawnInstances}`
    );
  }
  const pixels = await canvasPixelStats(page, 'y901-canvas');

  const result = {
    status: 'PASS',
    renderer: recovered.renderer,
    lost: lost.webglLostEvents > before.webglLostEvents,
    restored: recovered.webglRestoredEvents > before.webglRestoredEvents,
    rebuilds: recovered.webglRebuilds - before.webglRebuilds,
    recoveredUpload: recovered.lastUpload,
    recoveredGpuFrames: recovered.gpuFrames,
    gpuFrames: changed.gpuFrames,
    gpuInstances: changed.gpuInstances,
    gpuDrawnInstances: changed.gpuDrawnInstances,
    gpuBatches: changed.gpuBatches,
    gpuAtlasBytes: changed.gpuAtlasBytes,
    gpuAtlasUploads: changed.gpuAtlasUploads,
    gpuAtlasUploadsAfterLoss:
      Number(changed.gpuAtlasUploads) - Number(before.gpuAtlasUploads ?? 0),
    gpuAtlasBytesTotal: changed.gpuAtlasBytesTotal,
    idleGpuDelta: idle.gpuFrames - ready.gpuFrames,
    idleUploadDelta: idle.uploadedFrames - ready.uploadedFrames,
    initialValue,
    typedValue: typed.text,
    pixels,
  };
  const screenshot = await finishPage(checked, 'webgl-recovered');
  assert(
    screenshot.length > 4096,
    `WebGL screenshot is unexpectedly small (${screenshot.length} bytes)`
  );
  return result;
}

function collectStageSkips(stages) {
  const skips = [];
  const add = (stage, reason) => {
    if (reason) skips.push({ stage, reason });
  };
  if (stages.interaction?.clipboardOutbound === 'SKIP') {
    add(
      'interaction.clipboard-outbound',
      stages.interaction.clipboardOutboundReason
    );
  }
  if (stages.editable?.composition?.status === 'SKIP') {
    add('editable.composition', stages.editable.composition.reason);
  }
  if (stages.editableTextarea?.composition?.status === 'SKIP') {
    add(
      'editable-textarea.composition',
      stages.editableTextarea.composition.reason
    );
  }
  if (stages.fullscreen?.status === 'SKIP') {
    add('fullscreen', stages.fullscreen.reason);
  }
  if (stages.fullscreen?.idleCheck === 'SKIP') {
    add('fullscreen.no-gesture', stages.fullscreen.idleReason);
  }
  if (stages.webgl?.status === 'SKIP') {
    add('webgl', stages.webgl.reason);
  }
  if (stages.webgl?.recovery === 'SKIP') {
    add('webgl.context-recovery', stages.webgl.reason);
  }
  return skips;
}

async function runBrowser(playwright, name) {
  const started = Date.now();
  const result = {
    name,
    implementation: browserImplementation(name),
    launchMode: browserLaunchMode(name),
    channel: name === 'chromium' ? chromiumChannel : '',
    status: 'FAIL',
    version: '',
    stage: 'launch',
    stages: {},
    error: '',
  };
  let browser;
  try {
    assert(
      typeof playwright[name]?.launch === 'function',
      `Playwright does not expose browser '${name}'`
    );
    const launchOptions = { headless: true };
    if (name === 'chromium' && chromiumChannel) {
      assert(
        chromiumChannel === 'chrome',
        `unsupported Chromium channel '${chromiumChannel}'; expected chrome`
      );
      launchOptions.channel = chromiumChannel;
    }
    browser = await playwright[name].launch(launchOptions);
    result.version = browser.version();

    result.stage = 'interaction';
    result.stages.interaction = await runInteraction(browser, name);
    result.stage = 'a11y';
    result.stages.a11y = await runA11y(browser, name);
    if (editableMirrorStage) {
      result.stage = 'editable';
      result.stages.editable = await runEditableMirror(browser, name);
      result.stage = 'editable-textarea';
      result.stages.editableTextarea = await runEditableTextArea(
        browser,
        name
      );
    }
    result.stage = 'textarea';
    result.stages.textarea = await runTextArea(browser, name);
    result.stage = 'fullscreen';
    result.stages.fullscreen = await runFullscreen(browser, name);
    result.stage = 'multi';
    result.stages.multi = await runMulti(browser, name);
    if (editableMirrorStage) {
      result.stage = 'editable-multi';
      result.stages.editableMulti = await runEditableMulti(browser, name);
    }
    result.stage = 'webgl';
    result.stages.webgl = await runWebgl(browser, name);

    result.skips = collectStageSkips(result.stages);
    result.nonRelease = result.skips.length > 0;
    if (result.skips.length > 0 && !allowSkip) {
      result.status = 'INCOMPLETE';
      result.stage = 'skipped';
    } else {
      result.status = 'PASS';
    }
    result.stage = 'done';
  } catch (error) {
    result.error =
      error?.stack ?? error?.message ?? String(error);
  } finally {
    if (browser) await browser.close().catch(() => {});
  }
  result.elapsedMs = Date.now() - started;
  return result;
}

async function summarizeResult(result) {
  if (result.status === 'INCOMPLETE') {
    return (
      `INCOMPLETE implementation=${result.implementation} ` +
      `skips=${result.skips.map((item) => item.stage).join(',')}` +
      `${allowSkip ? ' (allow-skip)' : ' (non-release)'}`
    );
  }
  if (result.status !== 'PASS') {
    return (
      `FAIL implementation=${result.implementation} stage=${result.stage} ` +
      `error=${result.error.split('\n')[0]}`
    );
  }
  const interaction = result.stages.interaction;
  const a11y = result.stages.a11y;
  const textarea = result.stages.textarea;
  const fullscreen = result.stages.fullscreen;
  const multi = result.stages.multi;
  const editable = result.stages.editable;
  const editableTextarea = result.stages.editableTextarea;
  const editableMulti = result.stages.editableMulti;
  const webgl = result.stages.webgl;
  return (
    `PASS implementation=${result.implementation} version=${result.version} ` +
    `interaction=${interaction.typed}>${interaction.restored} ` +
    `unicode=${interaction.unicodeTyped} clipboard=${interaction.clipboardOutbound}/` +
    `${interaction.clipboardIn} tab=${a11y.initialFocus}>${a11y.passwordFocus}>` +
    `${a11y.portFocus}>${a11y.shiftTabFocus} passwordIme=${a11y.passwordImeType} ` +
    `ariaActivate=${a11y.activation.command}/${a11y.activation.delta} ` +
    `textarea=${textarea.initialText.length}->${textarea.replacedText.length} ` +
    `textareaSwitch=${textarea.afterActiveId}/${textarea.backActiveId} ` +
    `fullscreen=${fullscreen.status}` +
    `${fullscreen.status === 'PASS' ? '/enter+exit' : ''}` +
    `${fullscreen.idleCheck === 'SKIP' ? '(no-gesture:SKIP)' : ''} ` +
    `multi=${multi.leftTyped}/${multi.rightTyped} ` +
    (editable
      ? `editable=${editable.ascii.text.length}->` +
        `${editable.selectAll.text.length}/` +
        `${editable.sensitive.type} ` +
        (editableTextarea
          ? `editableTextarea=${editableTextarea.ascii.text.length}->` +
            `${editableTextarea.selectAll.text.length}/` +
            `${editableTextarea.singleLine.multiline}/` +
            `${editableTextarea.restore.text.length} `
          : '') +
        (editableMulti
          ? `editableMulti=${editableMulti.left.typed}/` +
            `${editableMulti.right.typed}/` +
            `owners:${editableMulti.owners.distinct} `
          : '')
      : '') +
    `webgl=${webgl.renderer}` +
    `${webgl.gpuFrames ? `/gpu:${webgl.gpuFrames}` : ''}` +
    `${webgl.recovery ? `/recovery:${webgl.recovery}` : ''}`
  );
}

const playwright = await loadPlaywright();
await mkdir(outputDir, { recursive: true });

const results = [];
for (const name of browsers) {
  const result = await runBrowser(playwright, name);
  results.push(result);
  console.log(`[web-cross-browser] ${name}: ${await summarizeResult(result)}`);
  if (result.status === 'PASS') {
    console.log(
      `[web-cross-browser] ${name}: canvas interaction=` +
        `${result.stages.interaction.canvas.width}x${result.stages.interaction.canvas.height} ` +
        `ariaNodes=${result.stages.a11y.ariaNodeCount} ` +
        `textarea=${result.stages.textarea.initialText.length}->` +
        `${result.stages.textarea.replacedText.length} ` +
        `textareaSwitch=${result.stages.textarea.afterActiveId}/` +
        `${result.stages.textarea.backActiveId} ` +
        `fullscreen=${result.stages.fullscreen.status}` +
        `${result.stages.fullscreen.idleCheck === 'SKIP' ? '(no-gesture:SKIP)' : ''} ` +
        (result.stages.editable
          ? `editable=${result.stages.editable.email.role}/` +
            `${result.stages.editable.ascii.text}/` +
            `${result.stages.editable.sensitive.type} ` +
            (result.stages.editableTextarea
              ? `editableTextarea=` +
                `${result.stages.editableTextarea.ascii.text.length}/` +
                `${result.stages.editableTextarea.enter.text.length}/` +
                `${result.stages.editableTextarea.restore.text.length} ` +
                `editableTextareaSingle=` +
                `${result.stages.editableTextarea.singleLine.multiline} ` +
                `editableTextareaDisposed=` +
                `${!result.stages.editableTextarea.disposal.containerExists} `
              : '') +
            (result.stages.editableMulti
              ? `editableMultiOwners=` +
                `${result.stages.editableMulti.owners.distinct} ` +
                `editableMultiDisposed=` +
                `${result.stages.editableMulti.right.disposed} `
              : '')
          : '') +
      `webglGpuFrames=${result.stages.webgl.gpuFrames ?? 0} ` +
      `webglInstances=${result.stages.webgl.gpuInstances ?? 0} ` +
      `webglBatches=${result.stages.webgl.gpuBatches ?? 0} ` +
        `webglLost=${result.stages.webgl.lost === true} ` +
        `webglRestored=${result.stages.webgl.restored === true} ` +
        `webglRebuilds=${result.stages.webgl.rebuilds ?? 0}`
    );
    if (result.stages.interaction.clipboardOutbound === 'SKIP') {
      console.log(
        `[web-cross-browser] ${name}: SKIP clipboard outbound - ` +
          result.stages.interaction.clipboardOutboundReason
      );
    }
  }
  for (const skip of result.skips ?? []) {
    console.log(
      `[web-cross-browser] ${name}: SKIP ${skip.stage} - ${skip.reason}`
    );
  }
}

const failed =
  results.length === 0 || results.some((item) => item.status === 'FAIL');
const incomplete = results.some((item) => item.status === 'INCOMPLETE');
const ok = !failed && !incomplete;
const bundle = bindBundle(bundleRoot, expectedBundleHash);
const bundleBound = bundle.bound;
const releasePass =
  ok &&
  results.every((item) => item.nonRelease !== true) &&
  bundleBound;
const summary = {
  tool: 'playwright',
  platform: process.platform,
  node: process.version,
  baseUrl,
  chromiumChannel,
  editableMirrorStage,
  allowSkip,
  bundle: {
    root: bundle.root,
    expectedHash: bundle.expectedHash,
    hash: bundle.actualHash,
    files: bundle.files,
    bound: bundleBound,
    error: bundle.error,
  },
  browsers: results,
  ok,
  releasePass,
};
await writeFile(
  join(outputDir, 'summary.json'),
  `${JSON.stringify(summary, null, 2)}\n`,
  'utf8'
);
console.log(`PLAYWRIGHT_RESULT=${JSON.stringify(summary)}`);
if (failed) process.exit(1);
if (incomplete && !allowSkip) process.exit(2);
