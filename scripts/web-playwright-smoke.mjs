// Cross-browser acceptance for the Web backend.
//
// This runner intentionally tests browser-native input against the existing
// acceptance pages instead of inventing a synthetic-only harness:
//   interaction.html -> real pointer, text, Backspace, Unicode, Ctrl+C/V
//   a11y.html        -> Tab/Shift+Tab, ARIA mirror, IME focus proxy, password bridge
//   textarea.html    -> multiline IME proxy, append/newline, Ctrl+A replace,
//                       input/textarea focus switching
//   multi.html       -> two runtimes on one page with isolated focus/state
//   webgl.html       -> optional WebGL2 scene + idle skip + context loss/restore
//
// Playwright is an optional local test dependency; the normal Rust gate does
// not install it. The PowerShell wrapper resolves the module and browsers.
//
// Usage:
//   node scripts/web-playwright-smoke.mjs --base-url=http://127.0.0.1:9000 \
//     --browsers=firefox,webkit --output-dir=target/web-cross-browser

import { mkdir, writeFile } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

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
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

function assert(condition, message) {
  if (!condition) throw new Error(message);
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
    await page.screenshot({
      path: join(outputDir, `${name}-${screenshotSuffix}.png`),
      fullPage: false,
    });
    assert(
      errors.length === 0,
      `${name} emitted browser errors: ${errors.slice(0, 5).join(' | ')}`
    );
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
  const stats = await page.evaluate((id) => {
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

async function clickTreeInput(
  page,
  canvasId,
  tree,
  nodeId = 'user-in',
  instanceId = null
) {
  const node = findNode(tree, nodeId);
  assert(node?.rect, `${nodeId}: missing UI rect`);
  const box = await page.locator(`#${canvasId}`).boundingBox();
  assert(box, `#${canvasId}: missing layout box`);
  const dpr = await page.evaluate(() => window.devicePixelRatio || 1);
  const x = box.x + (node.rect.x + node.rect.w - 4) / dpr;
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
        ime: imeNode
          ? {
              type: imeNode.type ?? '',
              label: imeNode.getAttribute('aria-label') ?? '',
              description: imeNode.getAttribute('aria-description') ?? '',
              role: imeNode.getAttribute('role') ?? '',
            }
          : null,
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

  const marker = 'EXTERNAL-901';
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
      surface.ime.description.includes('\u654f\u611f\u5185\u5bb9\u5df2\u9690\u85cf'),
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
      surface.ime?.type === 'password',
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

  // Playwright's page.evaluate carries transient user activation in these
  // headless builds, so it cannot reproduce the no-gesture rejection covered
  // by the Chrome/CDP smoke. Do not turn that environment difference into a
  // false framework failure; record it as an explicit SKIP on the sub-check.
  const activation = await page.evaluate(() => {
    const state = navigator.userActivation;
    return {
      present: Boolean(state),
      active: state ? state.isActive === true : null,
    };
  });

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
    idleCheck: 'SKIP',
    idleReason:
      'Playwright page.evaluate carries transient user activation; no-gesture rejection is covered by Chrome/CDP',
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
  };
  await finishPage(checked, 'webgl-recovered');
  return result;
}

async function runBrowser(playwright, name) {
  const started = Date.now();
  const result = {
    name,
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
    browser = await playwright[name].launch({ headless: true });
    result.version = browser.version();

    result.stage = 'interaction';
    result.stages.interaction = await runInteraction(browser, name);
    result.stage = 'a11y';
    result.stages.a11y = await runA11y(browser, name);
    result.stage = 'textarea';
    result.stages.textarea = await runTextArea(browser, name);
    result.stage = 'fullscreen';
    result.stages.fullscreen = await runFullscreen(browser, name);
    result.stage = 'multi';
    result.stages.multi = await runMulti(browser, name);
    result.stage = 'webgl';
    result.stages.webgl = await runWebgl(browser, name);

    result.status = 'PASS';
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
  if (result.status !== 'PASS') {
    return `FAIL stage=${result.stage} error=${result.error.split('\n')[0]}`;
  }
  const interaction = result.stages.interaction;
  const a11y = result.stages.a11y;
  const textarea = result.stages.textarea;
  const fullscreen = result.stages.fullscreen;
  const multi = result.stages.multi;
  const webgl = result.stages.webgl;
  return (
    `PASS version=${result.version} interaction=${interaction.typed}>${interaction.restored} ` +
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
}

const ok = results.length > 0 && results.every((item) => item.status === 'PASS');
const summary = {
  tool: 'playwright',
  platform: process.platform,
  node: process.version,
  baseUrl,
  browsers: results,
  ok,
};
await writeFile(
  join(outputDir, 'summary.json'),
  `${JSON.stringify(summary, null, 2)}\n`,
  'utf8'
);
console.log(`PLAYWRIGHT_RESULT=${JSON.stringify(summary)}`);
if (!ok) process.exit(1);
