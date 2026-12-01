// 原始 CDP 探针：按**真实时间**运行页面并读取验收结果。
//
// 多种模式：
// - `title`（默认）：等 smoke 页面跑完 rAF / ResizeObserver，再读 `document.title`；
// - `interaction`：点击真实 canvas、发送键盘事件，再通过只读语义树探针断言焦点与文本。
// - `ime`：通过 CDP 输入法接口组字并提交，断言预编辑串与最终正文。
// - `focus`：在页面外部输入框与 Y901 之间切换焦点，验证事件隔离与恢复。
// - `keys`：验证长按自动重复与 keyup 穿过框架事件层。
// - `touch`：用 CDP touchStart / touchMove / touchEnd 验证触摸指针事件进入框架。
//   同一次验收还会发双指触摸，确认第二根手指不会产生第二套 MouseDown/Up。
// - `drop`：用 CDP 真实文件拖放验证浏览器 FileDrop 元数据。
// - `a11y`：读取 Chrome 无障碍树，验证隐藏 ARIA 镜像暴露角色、名字、值与
//   `aria-activedescendant`，并确认 IME 桥上的焦点代理同步名字/值摘要而不抢焦点。
// - `tab`：从真实点击后的 TextInput 出发，验证 Tab / Shift+Tab 在 Y901 控件间遍历，
//   且浏览器默认动作不会把焦点带离 IME 桥；同步检查 ARIA 镜像焦点与代理摘要。
// - `table`：Tab 到表格后用方向键 / Home / End 导航，验证活动单元格、焦点代理与
//   Chrome AXTree 的 `aria-activedescendant` 同步移动。
// - `collections`：在专用验收页验证 TreeView / ListView 的 Tab、方向键、
//   Home / End、可访问项名、焦点代理和 Chrome AXTree 活动后代同步。
// - `tabs`：在专用验收页验证 Tabs 的 Tab、左右键、Home / End、ARIA tablist、
//   活动页签、焦点代理和 Chrome AXTree 活动后代同步。
// - `composites`：在专用验收页验证 ComboBox 的 Enter 弹层、listbox / option、
//   键盘选择与 MenuBar 的 menubar / menu / menuitem、命令回写。
// - `fullscreen`：在 fullscreen.html 验证无手势调用被拒绝，真实按钮点击进入/
//   退出 Fullscreen API，并读取 document.fullscreenElement 与异步拒绝错误。
//
// 为什么不用 `--dump-dom`：Chrome 的 dump-dom + virtual-time-budget 不会推进
// requestAnimationFrame，也不会投递 ResizeObserver 回调（最小页面反证 rAF=0）。
// 只用 Node 22+ 自带的 fetch / WebSocket，不引 puppeteer / playwright / npm 包。
//
// 用法：
//   node scripts/web-cdp-probe.mjs <debug-port> [url-fragment] [timeout-ms] [mode]

import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const port = Number(process.argv[2]);
const urlFragment = process.argv[3] ?? 'smoke.html';
const timeoutMs = Number(process.argv[4] ?? '15000');
const mode = process.argv[5] ?? 'title';

if (!Number.isInteger(port) || port <= 0) {
  console.error('CDP_ERROR=invalid debug port');
  process.exit(2);
}
if (typeof WebSocket === 'undefined') {
  console.error('CDP_ERROR=Node 需要 >= 22（全局 WebSocket 不可用）');
  process.exit(2);
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const diagnostics = [];

async function findPageTarget() {
  const deadline = Date.now() + 10000;
  while (Date.now() < deadline) {
    try {
      const response = await fetch(`http://127.0.0.1:${port}/json/list`);
      if (response.ok) {
        const targets = await response.json();
        const page = targets.find(
          (target) => target.type === 'page' && target.url.includes(urlFragment)
        );
        if (page) return page;
      }
    } catch {
      // Chrome 可能还没监听端口，继续等。
    }
    await sleep(100);
  }
  throw new Error(`没有找到 URL 含 ${urlFragment} 的页面目标`);
}

function connect(webSocketDebuggerUrl) {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(webSocketDebuggerUrl);
    const pending = new Map();
    let nextId = 1;

    ws.addEventListener('message', (event) => {
      let message;
      try {
        message = JSON.parse(String(event.data));
      } catch {
        return;
      }
      if (message.method === 'Runtime.exceptionThrown') {
        const details = message.params?.exceptionDetails;
        diagnostics.push(
          `exception: ${
            details?.exception?.description ?? details?.text ?? 'unknown'
          }`
        );
      } else if (message.method === 'Runtime.consoleAPICalled') {
        const text = (message.params?.args ?? [])
          .map((arg) => arg.value ?? arg.description ?? '')
          .join(' ');
        diagnostics.push(`console.${message.params?.type ?? 'log'}: ${text}`);
      }
      if (!message.id || !pending.has(message.id)) return;
      const { resolve: done, reject: fail } = pending.get(message.id);
      pending.delete(message.id);
      if (message.error) fail(new Error(message.error.message));
      else done(message.result);
    });
    ws.addEventListener('error', () => reject(new Error('CDP WebSocket 连接失败')));
    ws.addEventListener('open', () => {
      const send = (method, params = {}) =>
        new Promise((done, fail) => {
          const id = nextId++;
          pending.set(id, { resolve: done, reject: fail });
          ws.send(JSON.stringify({ id, method, params }));
        });
      resolve({ ws, send });
    });
  });
}

async function evaluate(send, expression) {
  const result = await send('Runtime.evaluate', {
    expression,
    returnByValue: true,
    awaitPromise: true,
  });
  if (result.exceptionDetails) {
    const details = result.exceptionDetails;
    throw new Error(
      details.exception?.description ??
        details.exception?.value ??
        details.text ??
        'Runtime.evaluate 抛异常'
    );
  }
  return result.result?.value;
}

async function runTitleMode(send) {
  const expression = `(() => {
    const canvas = document.getElementById('y901-canvas');
    return {
      title: document.title,
      width: canvas ? canvas.width : 0,
      height: canvas ? canvas.height : 0,
      dpr: window.devicePixelRatio
    };
  })()`;

  let last = { title: '', width: 0, height: 0, dpr: 0 };
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    last = (await evaluate(send, expression)) ?? last;
    if (/^SMOKE (OK|LATE|FAIL)/.test(last.title)) {
      return last;
    }
    await sleep(100);
  }

  return { ...last, timedOut: true };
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

async function readTree(send) {
  const raw = await evaluate(
    send,
    `typeof window.y901TreeProbe === 'function' ? window.y901TreeProbe() : null`
  );
  return raw ? JSON.parse(raw) : null;
}

async function waitForTree(send, predicate, description) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      last = await readTree(send);
      if (last && predicate(last)) return last;
    } catch (error) {
      lastError = error?.message ?? String(error);
      // wasm 尚未初始化完成，继续等。
    }
    await sleep(50);
  }
  throw new Error(
    `${description} 超时；lastError=${lastError || 'none'}；` +
      `最后一次语义树=${JSON.stringify(last)}；` +
      `浏览器事件=${diagnostics.slice(-4).join(' | ') || 'none'}`
  );
}

async function readTextInput(send, id) {
  const raw = await evaluate(
    send,
    `typeof window.y901TextInputProbe === 'function' ? ` +
      `window.y901TextInputProbe(${JSON.stringify(id)}) : null`
  );
  return raw ? JSON.parse(raw) : null;
}

async function waitForTextInput(send, id, predicate, description) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      last = await readTextInput(send, id);
      if (last && predicate(last)) return last;
    } catch (error) {
      lastError = error?.message ?? String(error);
    }
    await sleep(50);
  }
  throw new Error(
    `${description} 超时；lastError=${lastError || 'none'}；` +
      `最后一次 TextInput=${JSON.stringify(last)}；` +
      `浏览器事件=${diagnostics.slice(-4).join(' | ') || 'none'}`
  );
}

async function readEventProbe(send) {
  const raw = await evaluate(
    send,
    `typeof window.y901EventProbe === 'function' ? window.y901EventProbe() : null`
  );
  return raw ? JSON.parse(raw) : null;
}

async function waitForEventProbe(send, predicate, description) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      last = await readEventProbe(send);
      if (last && predicate(last)) return last;
    } catch (error) {
      lastError = error?.message ?? String(error);
    }
    await sleep(50);
  }
  throw new Error(
    `${description} 超时；lastError=${lastError || 'none'}；` +
      `最后一次事件探针=${JSON.stringify(last)}；` +
      `浏览器事件=${diagnostics.slice(-4).join(' | ') || 'none'}`
  );
}

async function readRendererProbe(send) {
  const raw = await evaluate(
    send,
    `typeof window.y901RendererProbe === 'function' ? window.y901RendererProbe() : null`
  );
  return raw ? JSON.parse(raw) : null;
}

async function waitForRendererProbe(send, predicate, description) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      last = await readRendererProbe(send);
      if (last && predicate(last)) return last;
    } catch (error) {
      lastError = error?.message ?? String(error);
    }
    await sleep(50);
  }
  throw new Error(
    `${description} 超时；lastError=${lastError || 'none'}；` +
      `最后一次渲染器探针=${JSON.stringify(last)}；` +
      `浏览器事件=${diagnostics.slice(-4).join(' | ') || 'none'}`
  );
}

async function waitForTitle(send, prefix, description) {
  const deadline = Date.now() + timeoutMs;
  let last = '';
  while (Date.now() < deadline) {
    last = String(await evaluate(send, 'document.title'));
    if (last.startsWith(prefix)) return last;
    await sleep(50);
  }
  throw new Error(`${description} 超时；最后 title=${JSON.stringify(last)}`);
}

async function readClipboardProbe(send) {
  const value = await evaluate(
    send,
    `typeof window.y901ClipboardProbe === 'function' ? window.y901ClipboardProbe() : null`
  );
  return value ?? null;
}

async function waitForClipboard(send, predicate, description) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  while (Date.now() < deadline) {
    last = await readClipboardProbe(send);
    if (predicate(last)) return last;
    await sleep(50);
  }
  throw new Error(
    `${description} 超时；最后一次剪贴板探针=${JSON.stringify(last)}；` +
      `浏览器事件=${diagnostics.slice(-4).join(' | ') || 'none'}`
  );
}

async function readFullscreenProbe(send) {
  const raw = await evaluate(
    send,
    `typeof window.y901FullscreenProbe === 'function' ? window.y901FullscreenProbe() : null`
  );
  return raw ? JSON.parse(raw) : null;
}

async function waitForFullscreenProbe(send, predicate, description, timeout = null) {
  const deadline = Date.now() + (timeout ?? timeoutMs);
  let last = null;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      last = await readFullscreenProbe(send);
      if (last && predicate(last)) return last;
    } catch (error) {
      lastError = error?.message ?? String(error);
    }
    await sleep(50);
  }
  throw new Error(
    `${description} 超时；lastError=${lastError || 'none'}；` +
      `最后一次 Fullscreen 探针=${JSON.stringify(last)}`
  );
}

async function dispatchClick(send, x, y) {
  await send('Input.dispatchMouseEvent', {
    type: 'mouseMoved',
    x,
    y,
    button: 'none',
  });
  await send('Input.dispatchMouseEvent', {
    type: 'mousePressed',
    x,
    y,
    button: 'left',
    buttons: 1,
    clickCount: 1,
  });
  await send('Input.dispatchMouseEvent', {
    type: 'mouseReleased',
    x,
    y,
    button: 'left',
    buttons: 0,
    clickCount: 1,
  });
}

async function clickElement(send, id) {
  const point = await evaluate(
    send,
    `(() => {
      const element = document.getElementById(${JSON.stringify(id)});
      if (!element) return null;
      const rect = element.getBoundingClientRect();
      return {
        x: rect.left + rect.width / 2,
        y: rect.top + rect.height / 2,
        width: rect.width,
        height: rect.height
      };
    })()`
  );
  if (!point || point.width <= 0 || point.height <= 0) {
    throw new Error(`元素 ${id} 不存在或没有可点击尺寸`);
  }
  await dispatchClick(send, point.x, point.y);
}

async function dispatchRightClick(send, x, y) {
  await send('Input.dispatchMouseEvent', {
    type: 'mouseMoved',
    x,
    y,
    button: 'none',
  });
  await send('Input.dispatchMouseEvent', {
    type: 'mousePressed',
    x,
    y,
    button: 'right',
    buttons: 2,
    clickCount: 1,
  });
  await send('Input.dispatchMouseEvent', {
    type: 'mouseReleased',
    x,
    y,
    button: 'right',
    buttons: 0,
    clickCount: 1,
  });
}

async function dispatchKey(send, { key, code, virtualKeyCode, text }) {
  const common = {
    key,
    code,
    windowsVirtualKeyCode: virtualKeyCode,
    nativeVirtualKeyCode: virtualKeyCode,
  };
  await send('Input.dispatchKeyEvent', { type: 'rawKeyDown', ...common });
  if (text) {
    await send('Input.dispatchKeyEvent', {
      type: 'char',
      text,
      unmodifiedText: text,
      ...common,
    });
  }
  await send('Input.dispatchKeyEvent', { type: 'keyUp', ...common });
}

async function dispatchModifierKey(send, key, code, virtualKeyCode, modifiers) {
  // CDP 的 modifiers 位掩码：Alt=1 / Ctrl=2 / Meta=4 / Shift=8。
  // 这里不传 text：Cmd/Ctrl+C/V 要的是浏览器默认的 copy/paste，而不是字符输入。
  const common = {
    key,
    code,
    modifiers,
    windowsVirtualKeyCode: virtualKeyCode,
    nativeVirtualKeyCode: virtualKeyCode,
  };
  await send('Input.dispatchKeyEvent', { type: 'rawKeyDown', ...common });
  await send('Input.dispatchKeyEvent', { type: 'keyUp', ...common });
}

async function dispatchCtrlKey(send, key, code, virtualKeyCode) {
  await dispatchModifierKey(send, key, code, virtualKeyCode, 2);
}

async function dispatchMetaKey(send, key, code, virtualKeyCode) {
  await dispatchModifierKey(send, key, code, virtualKeyCode, 4);
}

async function dispatchTab(send, shift = false) {
  const common = {
    key: 'Tab',
    code: 'Tab',
    windowsVirtualKeyCode: 9,
    nativeVirtualKeyCode: 9,
    modifiers: shift ? 8 : 0,
  };
  await send('Input.dispatchKeyEvent', { type: 'rawKeyDown', ...common });
  await send('Input.dispatchKeyEvent', { type: 'keyUp', ...common });
}

async function readExternalInput(send) {
  return evaluate(
    send,
    `(() => {
      const el = document.getElementById('external-in');
      return el ? {
        value: el.value,
        focused: document.activeElement === el,
        rect: (() => {
          const r = el.getBoundingClientRect();
          return { left: r.left, top: r.top, width: r.width, height: r.height };
        })()
      } : null;
    })()`
  );
}

async function waitForExternalInput(send, predicate, description) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  while (Date.now() < deadline) {
    last = await readExternalInput(send);
    if (last && predicate(last)) return last;
    await sleep(50);
  }
  throw new Error(
    `${description} 超时；最后一次外部输入框=${JSON.stringify(last)}；` +
      `浏览器事件=${diagnostics.slice(-4).join(' | ') || 'none'}`
  );
}

async function focusNode(send, id) {
  const ready = await waitForTree(
    send,
    (tree) => {
      const input = findNode(tree, id);
      return input && input.rect && input.rect.w > 0 && input.rect.h > 0;
    },
    `等待 ${id} 完成布局`
  );
  const input = findNode(ready, id);
  const canvas = await evaluate(
    send,
    `(() => {
      const r = document.getElementById('y901-canvas').getBoundingClientRect();
      return { left: r.left, top: r.top, dpr: window.devicePixelRatio };
    })()`
  );
  // UI 矩形是设备像素；CDP 鼠标坐标是 CSS 像素。
  const x = canvas.left + (input.rect.x + input.rect.w - 4) / canvas.dpr;
  const y = canvas.top + (input.rect.y + input.rect.h / 2) / canvas.dpr;

  await dispatchClick(send, x, y);
  const focusedTree = await waitForTree(
    send,
    (tree) => findNode(tree, id)?.focused === true,
    `点击后等待 ${id} 获得焦点`
  );
  return {
    input,
    focusedTree,
    click: { x, y },
  };
}

async function focusTextInput(send, id) {
  return focusNode(send, id);
}

async function runInteractionMode(send) {
  const { input, focusedTree, click } = await focusTextInput(send, 'user-in');
  const initialValue = String(input.value ?? '');

  await dispatchKey(send, {
    key: 'Z',
    code: 'KeyZ',
    virtualKeyCode: 90,
    text: 'Z',
  });
  const typedTree = await waitForTree(
    send,
    (tree) => String(findNode(tree, 'user-in')?.value ?? '') !== initialValue,
    '等待键盘输入进入 TextInput'
  );
  const typedValue = String(findNode(typedTree, 'user-in').value ?? '');

  await dispatchKey(send, {
    key: 'Backspace',
    code: 'Backspace',
    virtualKeyCode: 8,
  });
  const restoredTree = await waitForTree(
    send,
    (tree) => String(findNode(tree, 'user-in')?.value ?? '') === initialValue,
    '等待 Backspace 删除字符'
  );

  // ---- 真实 Ctrl+C / Ctrl+V 回环 ----
  // 先让 Y901 自己复制全部文本；再用真实 Ctrl+V 粘到页面外部输入框，
  // 证明浏览器默认 copy/paste 确实接到了系统剪贴板（而不是只改 Rust 缓存）。
  await dispatchCtrlKey(send, 'a', 'KeyA', 65);
  await dispatchCtrlKey(send, 'c', 'KeyC', 67);
  const copied = await waitForClipboard(
    send,
    (value) => value === initialValue,
    '等待 Ctrl+C 把 TextInput 选区写入剪贴板缓存'
  );

  const externalBefore = await readExternalInput(send);
  await dispatchClick(
    send,
    externalBefore.rect.left + externalBefore.rect.width / 2,
    externalBefore.rect.top + externalBefore.rect.height / 2
  );
  await waitForExternalInput(
    send,
    (state) => state.focused === true,
    '等待外部输入框获得焦点以验证 Ctrl+V'
  );
  await dispatchCtrlKey(send, 'a', 'KeyA', 65);
  await dispatchCtrlKey(send, 'v', 'KeyV', 86);
  const externalPasted = await waitForExternalInput(
    send,
    (state) => state.value === initialValue,
    '等待 Y901 复制的内容经真实 Ctrl+V 进入外部输入框'
  );

  // 反向：外部输入框复制一个唯一标记，再回到 Y901 粘贴。
  const marker = 'EXTERNAL-901';
  await evaluate(
    send,
    `(() => {
      const el = document.getElementById('external-in');
      el.value = ${JSON.stringify(marker)};
      el.focus();
      el.select();
      return { value: el.value, focused: document.activeElement === el };
    })()`
  );
  await dispatchCtrlKey(send, 'c', 'KeyC', 67);
  await sleep(80);

  await focusTextInput(send, 'user-in');
  await dispatchCtrlKey(send, 'a', 'KeyA', 65);
  await dispatchCtrlKey(send, 'v', 'KeyV', 86);
  const pastedTree = await waitForTree(
    send,
    (tree) => String(findNode(tree, 'user-in')?.value ?? '') === marker,
    '等待外部输入框复制的内容经真实 Ctrl+V 进入 Y901'
  );

  // ---- Meta/Cmd 快捷键：CDP modifiers=4 必须和 Ctrl 走同一条命令路径 ----
  const metaSentinel = 'META-SENTINEL-901';
  await focusTextInput(send, 'user-in');
  await evaluate(
    send,
    `(() => {
      const data = new DataTransfer();
      data.setData('text/plain', ${JSON.stringify(metaSentinel)});
      window.dispatchEvent(new ClipboardEvent('paste', {
        clipboardData: data,
        bubbles: true
      }));
      return true;
    })()`
  );
  await waitForClipboard(
    send,
    (value) => value === metaSentinel,
    '等待合成 paste 先把哨兵文本写入 Y901 剪贴板缓存'
  );
  await dispatchMetaKey(send, 'a', 'KeyA', 65);
  await dispatchMetaKey(send, 'c', 'KeyC', 67);
  const metaCopied = await waitForClipboard(
    send,
    (value) => value === marker,
    '等待 Cmd+A / Cmd+C 走 Y901 剪贴板路径'
  );

  // ---- Space 激活按钮：keydown 必须穿过框架，不能只由 input 插入空格 ----
  const saveFocus = await focusNode(send, 'save');
  const beforeSpace = await readEventProbe(send);
  await dispatchKey(send, {
    key: ' ',
    code: 'Space',
    virtualKeyCode: 32,
  });
  const afterSpace = await waitForEventProbe(
    send,
    (probe) =>
      probe.commandCount > (beforeSpace?.commandCount ?? 0) &&
      probe.lastCommand === 'save',
    '等待 Space 激活保存按钮'
  );

  return {
    id: 'user-in',
    rect: input.rect,
    focused: findNode(focusedTree, 'user-in').focused,
    initialValue,
    typedValue,
    restoredValue: String(findNode(restoredTree, 'user-in').value ?? ''),
    clipboardOut: copied,
    externalPasted: externalPasted.value,
    clipboardIn: String(findNode(pastedTree, 'user-in').value ?? ''),
    metaClipboard: metaCopied,
    spaceCommandCount: afterSpace.commandCount,
    spaceLastCommand: afterSpace.lastCommand,
    spaceButton: saveFocus.focusedTree ? 'save' : '',
    click,
  };
}

async function runWebglMode(send) {
  // 1) 必须真正跑完首帧。`uploadedFrames` 由 Present 在上传并绘制后加一，
  //    因此 >0 同时证明软后端产出了像素、上屏路径执行过。
  const first = await waitForRendererProbe(
    send,
    (state) => state.uploadedFrames > 0,
    '等待 WebGL 页面首帧上屏'
  );
  // 页面在真字体换装完成后再改标题；等它稳定，避免把字体触发的那一帧
  // 误判成"无变化帧"。
  await waitForTitle(send, 'Y901 WEBGL READY', '等待字体换装完成');
  await sleep(250);

  // 2) 没有脏区的帧必须 `Skip`。
  //    浏览器只在"有事件 / 有动画"时排下一帧，静止时不会空转，所以不能干等；
  //    这里发一个不会改变像素的鼠标移动来驱动恰一帧，再断言：
  //    `presentCalls` 增加、`uploadedFrames` 不变、`lastPlan == skip`。
  const beforeIdle = await readRendererProbe(send);
  await send('Input.dispatchMouseEvent', {
    type: 'mouseMoved',
    x: 1,
    y: 1,
    button: 'none',
  });
  const idle = await waitForRendererProbe(
    send,
    (state) => state.presentCalls > beforeIdle.presentCalls,
    '等待一次无变化的帧'
  );
  if (
    idle.lastPlan !== 'skip' ||
    idle.uploadedFrames !== beforeIdle.uploadedFrames
  ) {
    throw new Error(
      `无变化帧应零上传，但 lastPlan=${idle.lastPlan} ` +
        `uploadedFrames=${idle.uploadedFrames}（此前 ${beforeIdle.uploadedFrames}）`
    );
  }

  // 3) 真实输入必须只触发脏窗口上传，而不是整帧 `putImageData` / `texImage2D`。
  const { input } = await focusTextInput(send, 'user-in');
  const initialValue = String(input.value ?? '');
  const beforeUploads = (await readRendererProbe(send)).uploadedFrames;

  await dispatchKey(send, {
    key: 'Z',
    code: 'KeyZ',
    virtualKeyCode: 90,
    text: 'Z',
  });
  const typedTree = await waitForTree(
    send,
    (tree) => String(findNode(tree, 'user-in')?.value ?? '') !== initialValue,
    '等待 WebGL 页面键盘输入进入 TextInput'
  );
  const typedValue = String(findNode(typedTree, 'user-in').value ?? '');
  const changed = await waitForRendererProbe(
    send,
    (state) => state.uploadedFrames > beforeUploads,
    '等待输入后的脏窗口上传'
  );

  return {
    renderer: changed.renderer,
    webglFeature: changed.webglFeature,
    webglError: changed.webglError ?? '',
    canvasWidth: changed.canvasWidth,
    canvasHeight: changed.canvasHeight,
    dpr: changed.dpr,
    firstPlan: first.lastPlan,
    firstUpload: first.lastUpload,
    idlePlan: idle.lastPlan,
    idleUploads: idle.uploadedFrames,
    initialValue,
    typedValue,
    lastUpload: changed.lastUpload,
    uploadedFrames: changed.uploadedFrames,
  };
}

async function runAltGrMode(send) {
  const { input } = await focusTextInput(send, 'user-in');
  const initial = String(input.value ?? '');
  const before = await readEventProbe(send);
  const altGraphReported = await evaluate(
    send,
    `(() => {
      const event = new KeyboardEvent('keydown', {
        key: '@',
        code: 'KeyQ',
        ctrlKey: true,
        altKey: true,
        modifierAltGraph: true,
        bubbles: true,
        cancelable: true
      });
      const reported = event.getModifierState('AltGraph');
      window.dispatchEvent(event);
      const el = document.getElementById('y901-ime');
      el.value = '@';
      el.dispatchEvent(new Event('input', { bubbles: true, cancelable: true }));
      return reported;
    })()`
  );
  await waitForTree(
    send,
    (tree) => String(findNode(tree, 'user-in')?.value ?? '') !== initial,
    '等待 AltGr 字符进入 TextInput'
  );
  // 给下一帧留时间：旧实现会在这里再补一个 KeyDown 字符。
  await sleep(150);
  const tree = await readTree(send);
  const after = await readEventProbe(send);
  return {
    initial,
    value: String(findNode(tree, 'user-in')?.value ?? ''),
    altGraphReported: Boolean(altGraphReported),
    keyDownDelta: after.keyDown - (before?.keyDown ?? 0),
  };
}

async function runImeMode(send) {
  const { input, focusedTree, click } = await focusTextInput(send, 'user-in');
  const initial = await waitForTextInput(
    send,
    'user-in',
    (state) => state.focused === true && state.text === String(input.value ?? ''),
    '等待 TextInput 探针就绪'
  );

  await send('Input.imeSetComposition', {
    text: 'ni',
    selectionStart: 2,
    selectionEnd: 2,
    replacementStart: 0,
    replacementEnd: 0,
  });
  const composing = await waitForTextInput(
    send,
    'user-in',
    (state) => state.text === initial.text && state.preedit === 'ni',
    '等待 IME 预编辑串进入 TextInput'
  );

  await send('Input.insertText', { text: '你' });
  const committed = await waitForTextInput(
    send,
    'user-in',
    (state) => state.text === `${initial.text}你` && state.preedit === '',
    '等待 IME 提交文本并清空预编辑串'
  );

  // compositionend 后浏览器可能补发同值 input；下一次真实按键必须清掉去重标记，
  // 否则用户第二次输入同一个字会被永久吞掉。
  await dispatchKey(send, {
    key: 'n',
    code: 'KeyN',
    virtualKeyCode: 78,
  });
  await send('Input.insertText', { text: '你' });
  const repeated = await waitForTextInput(
    send,
    'user-in',
    (state) => state.text === `${initial.text}你你`,
    '等待提交后的下一次相同输入正常进入控件'
  );

  return {
    id: 'user-in',
    rect: input.rect,
    focused: findNode(focusedTree, 'user-in').focused,
    initialText: initial.text,
    composingText: composing.text,
    preedit: composing.preedit,
    committedText: committed.text,
    clearedPreedit: committed.preedit,
    repeatedCommittedText: repeated.text,
    click,
  };
}

async function runFocusMode(send) {
  const ready = await waitForTree(
    send,
    (tree) => {
      const input = findNode(tree, 'user-in');
      return input && input.rect && input.rect.w > 0 && input.rect.h > 0;
    },
    '等待 user-in 完成布局'
  );
  const y901Initial = String(findNode(ready, 'user-in').value ?? '');
  const externalInitial = await waitForExternalInput(
    send,
    () => true,
    '读取外部输入框'
  );
  await dispatchClick(
    send,
    externalInitial.rect.left + externalInitial.rect.width / 2,
    externalInitial.rect.top + externalInitial.rect.height / 2
  );
  await waitForExternalInput(
    send,
    (state) => state.focused === true,
    '点击后等待外部输入框获得焦点'
  );

  await dispatchKey(send, {
    key: 'X',
    code: 'KeyX',
    virtualKeyCode: 88,
    text: 'X',
  });
  const externalTyped = await waitForExternalInput(
    send,
    (state) => state.value === `${externalInitial.value}X`,
    '等待字符进入外部输入框'
  );

  // 给 Y901 的 rAF 至少一帧时间；若事件隔离失效，这里会看到值被改掉。
  await sleep(100);
  const duringTree = await readTree(send);
  const y901WhileExternal = String(findNode(duringTree, 'user-in')?.value ?? '');

  // 模拟切走标签页再回来：外部 input 仍有焦点时，window focus 处理器不能抢回去。
  const activeAfterBlurCycle = await evaluate(
    send,
    `(() => {
      window.dispatchEvent(new Event('blur'));
      window.dispatchEvent(new Event('focus'));
      return document.activeElement?.id || '';
    })()`
  );
  await sleep(100);
  const externalAfterBlurCycle = await readExternalInput(send);

  const { click } = await focusTextInput(send, 'user-in');
  await dispatchKey(send, {
    key: 'Y',
    code: 'KeyY',
    virtualKeyCode: 89,
    text: 'Y',
  });
  const resumedTree = await waitForTree(
    send,
    (tree) => String(findNode(tree, 'user-in')?.value ?? '') === `${y901Initial}Y`,
    '等待重新点击后字符进入 Y901 TextInput'
  );

  return {
    id: 'user-in',
    externalInitial: externalInitial.value,
    externalTyped: externalTyped.value,
    y901Initial,
    y901WhileExternal,
    y901Resumed: String(findNode(resumedTree, 'user-in').value ?? ''),
    activeAfterBlurCycle,
    externalFocusedAfterBlurCycle: Boolean(externalAfterBlurCycle?.focused),
    y901Click: click,
  };
}

async function runTouchMode(send) {
  const ready = await waitForTree(
    send,
    (tree) => {
      const input = findNode(tree, 'user-in');
      return input && input.rect && input.rect.w > 0 && input.rect.h > 0;
    },
    '等待 user-in 完成布局'
  );
  const input = findNode(ready, 'user-in');
  const canvas = await evaluate(
    send,
    `(() => {
      const r = document.getElementById('y901-canvas').getBoundingClientRect();
      return {
        left: r.left,
        top: r.top,
        width: r.width,
        dpr: window.devicePixelRatio
      };
    })()`
  );
  const startX = canvas.left + (input.rect.x + input.rect.w / 2) / canvas.dpr;
  const startY = canvas.top + (input.rect.y + input.rect.h / 2) / canvas.dpr;
  const endX = Math.min(canvas.left + canvas.width - 4, startX + 24);
  const endY = startY + 4;

  await send('Emulation.setTouchEmulationEnabled', {
    enabled: true,
    maxTouchPoints: 2,
  });
  await send('Input.dispatchTouchEvent', {
    type: 'touchStart',
    touchPoints: [{ x: startX, y: startY, id: 1 }],
  });
  await sleep(50);
  await send('Input.dispatchTouchEvent', {
    type: 'touchMove',
    touchPoints: [{ x: endX, y: endY, id: 1 }],
  });
  await sleep(50);
  await send('Input.dispatchTouchEvent', {
    type: 'touchEnd',
    touchPoints: [],
  });

  const focusedTree = await waitForTree(
    send,
    (tree) => findNode(tree, 'user-in')?.focused === true,
    '触摸后等待 user-in 获得焦点'
  );
  const probe = await waitForEventProbe(
    send,
    (p) => p.mouseDown >= 1 && p.mouseMove >= 1 && p.mouseUp >= 1,
    '等待触摸转成 MouseDown / MouseMove / MouseUp'
  );

  // pointercancel：触摸被系统手势打断时，框架必须补发 MouseUp 收尾。
  const beforeCancel = await readEventProbe(send);
  await send('Input.dispatchTouchEvent', {
    type: 'touchStart',
    touchPoints: [{ x: startX, y: startY, id: 3 }],
  });
  await sleep(50);
  await send('Input.dispatchTouchEvent', {
    type: 'touchCancel',
    touchPoints: [],
  });
  await waitForEventProbe(
    send,
    (p) =>
      p.mouseDown >= beforeCancel.mouseDown + 1 &&
      p.mouseUp >= beforeCancel.mouseUp + 1,
    '等待 pointercancel 补发 MouseUp'
  );
  await sleep(100);
  const afterCancel = await readEventProbe(send);

  // 取消后再来一次正常触摸：不能残留 ignored pointer / 按下原点。
  const beforeResume = afterCancel;
  await send('Input.dispatchTouchEvent', {
    type: 'touchStart',
    touchPoints: [{ x: startX, y: startY, id: 4 }],
  });
  await sleep(30);
  await send('Input.dispatchTouchEvent', {
    type: 'touchMove',
    touchPoints: [{ x: endX, y: endY, id: 4 }],
  });
  await sleep(30);
  await send('Input.dispatchTouchEvent', {
    type: 'touchEnd',
    touchPoints: [],
  });
  await waitForEventProbe(
    send,
    (p) =>
      p.mouseDown >= beforeResume.mouseDown + 1 &&
      p.mouseUp >= beforeResume.mouseUp + 1,
    '等待取消后的下一次触摸完整产生按下与抬起'
  );
  await sleep(100);
  const afterResume = await readEventProbe(send);

  // 双指同时按下：框架只应接受第一根主指针。第二根手指不得再发一套
  // MouseDown/MouseUp，否则两指触摸会把单指拖拽状态冲掉。
  const beforeMulti = await readEventProbe(send);
  await send('Input.dispatchTouchEvent', {
    type: 'touchStart',
    touchPoints: [
      { x: startX, y: startY, id: 1 },
      { x: startX + 72, y: startY + 36, id: 2 },
    ],
  });
  await sleep(60);
  await send('Input.dispatchTouchEvent', {
    type: 'touchMove',
    touchPoints: [
      { x: endX, y: endY, id: 1 },
      { x: endX + 72, y: endY + 36, id: 2 },
    ],
  });
  await sleep(60);
  await send('Input.dispatchTouchEvent', {
    type: 'touchEnd',
    touchPoints: [],
  });
  // 先等主指针事件到齐，再留一个短静默窗口；随后按**精确增量**检查，
  // 不能只用 >=，否则“第二根手指多发一套事件”的回归会被漏掉。
  await waitForEventProbe(
    send,
    (p) =>
      p.mouseDown >= beforeMulti.mouseDown + 1 &&
      p.mouseUp >= beforeMulti.mouseUp + 1,
    '等待双指触摸产生主指针事件'
  );
  await sleep(100);
  const afterMulti = await readEventProbe(send);
  const textRaw = await evaluate(
    send,
    `typeof window.y901TextInputProbe === 'function' ? window.y901TextInputProbe('user-in') : null`
  );
  const text = textRaw ? JSON.parse(textRaw) : null;
  return {
    focus: focusedTree ? 'user-in' : '',
    textFocused: Boolean(text?.focused),
    mouseDown: probe.mouseDown,
    mouseMove: probe.mouseMove,
    mouseUp: probe.mouseUp,
    cancelDown: afterCancel.mouseDown - beforeCancel.mouseDown,
    cancelMove: afterCancel.mouseMove - beforeCancel.mouseMove,
    cancelUp: afterCancel.mouseUp - beforeCancel.mouseUp,
    resumeDown: afterResume.mouseDown - beforeResume.mouseDown,
    resumeMove: afterResume.mouseMove - beforeResume.mouseMove,
    resumeUp: afterResume.mouseUp - beforeResume.mouseUp,
    multiDown: afterMulti.mouseDown - beforeMulti.mouseDown,
    multiMove: afterMulti.mouseMove - beforeMulti.mouseMove,
    multiUp: afterMulti.mouseUp - beforeMulti.mouseUp,
    start: { x: startX, y: startY },
    end: { x: endX, y: endY },
  };
}

async function runWheelMode(send) {
  const tree = await waitForTree(
    send,
    (value) => Boolean(findNode(value, 'user-in')),
    '等待演示页完成布局以验证滚轮'
  );
  if (!findNode(tree, 'user-in')) throw new Error('缺少 user-in');

  const dispatched = await evaluate(
    send,
    `(() => {
      const canvas = document.getElementById('y901-canvas');
      canvas.focus();
      const rect = canvas.getBoundingClientRect();
      const event = new WheelEvent('wheel', {
        deltaY: -1,
        deltaMode: 2,
        clientX: rect.left + 100,
        clientY: rect.top + 100,
        bubbles: true,
        cancelable: true
      });
      const accepted = canvas.dispatchEvent(event);
      return {
        defaultPrevented: event.defaultPrevented,
        dispatchAccepted: accepted,
        canvasWidth: canvas.width,
        canvasHeight: canvas.height,
        dpr: window.devicePixelRatio
      };
    })()`
  );
  const probe = await waitForEventProbe(
    send,
    (value) => value.wheel >= 1,
    '等待页模式滚轮进入 Host'
  );
  return {
    wheel: probe.wheel,
    delta: probe.wheelDelta,
    focused: String(probe.focus ?? '') === 'user-in',
    ...dispatched,
  };
}

async function runKeysMode(send) {
  const { click } = await focusTextInput(send, 'user-in');
  const common = {
    key: 'ArrowDown',
    code: 'ArrowDown',
    windowsVirtualKeyCode: 40,
    nativeVirtualKeyCode: 40,
  };
  await send('Input.dispatchKeyEvent', {
    type: 'rawKeyDown',
    autoRepeat: false,
    ...common,
  });
  await send('Input.dispatchKeyEvent', {
    type: 'rawKeyDown',
    autoRepeat: true,
    ...common,
  });
  await send('Input.dispatchKeyEvent', { type: 'keyUp', ...common });

  const probe = await waitForEventProbe(
    send,
    (p) => p.keyDown >= 1 && p.keyRepeat >= 1 && p.keyUp >= 1,
    '等待 keydown / keyRepeat / keyUp 都进入 Host'
  );
  return {
    click,
    keyDown: probe.keyDown,
    keyRepeat: probe.keyRepeat,
    keyUp: probe.keyUp,
    lastKey: probe.lastKey,
  };
}

async function runDropMode(send) {
  const ready = await waitForTree(
    send,
    (tree) => {
      const status = findNode(tree, 'status');
      return status && status.rect && status.rect.w > 0 && status.rect.h > 0;
    },
    '等待演示页完成布局'
  );
  const initialStatus = String(findNode(ready, 'status').value ?? '');
  const canvas = await evaluate(
    send,
    `(() => {
      const r = document.getElementById('y901-canvas').getBoundingClientRect();
      return {
        left: r.left,
        top: r.top,
        width: r.width,
        height: r.height,
        dpr: window.devicePixelRatio
      };
    })()`
  );
  const x = canvas.left + canvas.width * 0.5;
  const y = canvas.top + canvas.height * 0.5;

  const dir = await mkdtemp(join(tmpdir(), 'y901-drop-'));
  const specs = [
    ['alpha.txt', 'alpha\n'],
    ['beta.csv', 'a,b\n1,2\n'],
    ['gamma.bin', '0123456789abcdef'],
  ];
  const files = specs.map(([name]) => join(dir, name));
  try {
    await Promise.all(specs.map(([name, body]) => writeFile(join(dir, name), body)));
    const data = {
      items: [{ mimeType: 'text/plain', data: 'drop' }],
      files,
      dragOperationsMask: 1,
    };
    await send('Input.dispatchDragEvent', { type: 'dragEnter', x, y, data });
    await send('Input.dispatchDragEvent', { type: 'dragOver', x, y, data });
    await send('Input.dispatchDragEvent', { type: 'drop', x, y, data });

    const probe = await waitForEventProbe(
      send,
      (p) => p.dropCount >= 1 && (p.files?.length ?? 0) === specs.length,
      '等待浏览器文件拖放进入 Host'
    );
    const tree = await waitForTree(
      send,
      (t) => String(findNode(t, 'status')?.value ?? '') !== initialStatus,
      '等待状态行显示拖入文件'
    );
    return {
      initialStatus,
      status: String(findNode(tree, 'status').value ?? ''),
      dropCount: probe.dropCount,
      files: probe.files,
    };
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
}

async function readA11ySurface(send) {
  const dom = await evaluate(
    send,
    `(() => {
      const container = document.getElementById('y901-a11y');
      if (!container) return null;
      const nodes = Array.from(container.querySelectorAll('[data-y901-id]'));
      const htmlIds = nodes.map((node) => node.id).filter(Boolean);
      const activeDescendants = nodes
        .filter((node) => node.hasAttribute('aria-activedescendant'))
        .map((node) => {
          const target = node.getAttribute('aria-activedescendant') || '';
          const targetNode = target ? document.getElementById(target) : null;
          return {
            source: node.getAttribute('data-y901-id') || '',
            target,
            valid: Boolean(targetNode && container.contains(targetNode)),
          };
        });
      const byId = (id) => {
        const el = nodes.find((node) => node.getAttribute('data-y901-id') === id);
        if (!el) return null;
        const role = el.getAttribute('role') || '';
        const value =
          role === 'textbox'
            ? el.textContent || ''
            : el.getAttribute('aria-valuetext') ||
              el.getAttribute('data-y901-value') ||
              '';
        return {
          role,
          label: el.getAttribute('aria-label') || '',
          value,
          expanded: el.getAttribute('aria-expanded') || '',
          focused: el.getAttribute('data-y901-focused') === 'true',
          sensitive: el.getAttribute('data-y901-sensitive') === 'true',
        };
      };
      const activeDescendantFor = (id) => {
        const el = nodes.find((node) => node.getAttribute('data-y901-id') === id);
        const targetId = el?.getAttribute('aria-activedescendant') || '';
        const target = targetId ? document.getElementById(targetId) : null;
        return {
          targetId,
          valid: Boolean(target && container.contains(target)),
          role: target?.getAttribute('role') || '',
          label: target?.getAttribute('aria-label') || target?.textContent || '',
        };
      };
      const focusedIds = nodes
        .filter((node) => node.getAttribute('data-y901-focused') === 'true')
        .map((node) => node.getAttribute('data-y901-id') || '')
        .filter(Boolean);
      const details = nodes.map((node) => {
        const role = node.getAttribute('role') || '';
        return {
          id: node.getAttribute('data-y901-id') || '',
          domId: node.id || '',
          role,
          label: node.getAttribute('aria-label') || '',
          description: node.getAttribute('aria-description') || '',
          value:
            role === 'textbox'
              ? node.textContent || ''
              : node.getAttribute('aria-valuetext') ||
                node.getAttribute('data-y901-value') ||
                '',
          expanded: node.getAttribute('aria-expanded') || '',
          selected: node.getAttribute('aria-selected') || '',
          modal: node.getAttribute('aria-modal') || '',
          activeDescendant: node.getAttribute('aria-activedescendant') || '',
          focused: node.getAttribute('data-y901-focused') === 'true',
          sensitive: node.getAttribute('data-y901-sensitive') === 'true',
        };
      });
      const roleCount = (role) =>
        nodes.filter((node) => node.getAttribute('role') === role).length;
      const menuPopupElement = nodes.find(
        (node) => node.getAttribute('role') === 'menu'
      );
      const menuPopupId =
        menuPopupElement?.getAttribute('data-y901-id') || '';
      // 验收页同时放入单行 TextInput 与多行 TextArea 的已知明文。
      // 这里检查整个隐藏 DOM 的文本与常用可访问属性，确保映射层没有把任一处原文透传出去。
      const probeSecrets = ['hunter2', 'multiline-secret-42', 'second-line-9'];
      const leakedText = probeSecrets.some((secret) =>
        String(container.textContent || '').includes(secret)
      );
      const leakedAttributes = nodes.some((node) =>
        ['aria-label', 'aria-description', 'aria-valuetext', 'aria-valuenow'].some(
          (name) =>
            probeSecrets.some((secret) =>
              String(node.getAttribute(name) || '').includes(secret)
            )
        )
      );
      return {
        role: container.getAttribute('role') || '',
        style: container.getAttribute('style') || '',
        count: nodes.length,
        htmlIdCount: htmlIds.length,
        uniqueHtmlIdCount: new Set(htmlIds).size,
        activeDescendantCount: activeDescendants.length,
        activeDescendantValid: activeDescendants.every((entry) => entry.valid),
        activeDescendants: activeDescendants.slice(0, 5),
        focusedIds,
        focusedCount: focusedIds.length,
        details,
        roles: {
          dialog: roleCount('dialog'),
          button: roleCount('button'),
          menu: roleCount('menu'),
          menuitem: roleCount('menuitem'),
        },
        activeId: document.activeElement?.id || '',
        documentHasFocus: document.hasFocus(),
        visibilityState: document.visibilityState,
        ime: (() => {
          const el = document.getElementById('y901-ime');
          if (!el) return null;
          return {
            type: el.type || '',
            role: el.getAttribute('role') || '',
            label: el.getAttribute('aria-label') || '',
            description: el.getAttribute('aria-description') || '',
            roleDescription: el.getAttribute('aria-roledescription') || '',
            activeDescendant: el.getAttribute('aria-activedescendant') || '',
            proxyId: el.getAttribute('data-y901-focus-proxy') || '',
            value: el.value || '',
          };
        })(),
        user: byId('user-in'),
        password: byId('pass-in'),
        secretNote: byId('secret-note'),
        save: byId('save'),
        history: byId('history'),
        historyActive: activeDescendantFor('history'),
        files: byId('files'),
        filesActive: activeDescendantFor('files'),
        tasks: byId('tasks'),
        tasksActive: activeDescendantFor('tasks'),
        views: byId('views'),
        viewsActive: activeDescendantFor('views'),
        priority: byId('priority'),
        priorityList: byId('priority-list'),
        priorityListActive: activeDescendantFor('priority-list'),
        priorityStatus: byId('priority-status'),
        menuBar: byId('app-menu'),
        menuBarActive: activeDescendantFor('app-menu'),
        menuPopup: menuPopupId ? byId(menuPopupId) : null,
        menuPopupActive: menuPopupId
          ? activeDescendantFor(menuPopupId)
          : { targetId: '', valid: false, role: '', label: '' },
        menuStatus: byId('menu-status'),
        treeItemCount: roleCount('treeitem'),
        listItemCount: roleCount('listitem'),
        tabCount: roleCount('tab'),
        listboxCount: roleCount('listbox'),
        optionCount: roleCount('option'),
        menuCount: roleCount('menu'),
        menubarCount: roleCount('menubar'),
        menuitemCount: roleCount('menuitem'),
        status: byId('status'),
        secretLeakCount: Number(leakedText) + Number(leakedAttributes),
      };
    })()`
  );

  await send('Accessibility.enable');
  const ax = await send('Accessibility.getFullAXTree');
  const rawAxNodes = ax.nodes ?? [];
  const nodes = rawAxNodes.map((node) => {
    const props = new Map(
      (node.properties ?? []).map((entry) => [entry.name, entry.value?.value])
    );
    return {
      nodeId: node.nodeId ?? '',
      backendDOMNodeId: node.backendDOMNodeId ?? 0,
      role: node.role?.value ?? '',
      name: node.name?.value ?? '',
      value: node.value?.value ?? '',
      description: node.description?.value ?? '',
      focused: props.get('focused') === true,
      disabled: props.get('disabled') === true,
      properties: Object.fromEntries(
        (node.properties ?? []).map((entry) => [
          entry.name,
          entry.value?.value ?? null,
        ])
      ),
    };
  });
  const activeDescendantOf = (rawNode) => {
    const activeDescRaw =
      (rawNode?.properties ?? []).find((entry) => entry.name === 'activedescendant') ??
      null;
    return activeDescRaw
      ? {
          property: activeDescRaw.name,
          type: activeDescRaw.value?.type ?? '',
          relatedNodes: (activeDescRaw.value?.relatedNodes ?? []).map((related) => {
            const target = rawAxNodes.find(
              (node) => node.backendDOMNodeId === related.backendDOMNodeId
            );
            return {
              backendDOMNodeId: related.backendDOMNodeId ?? 0,
              idref: related.idref ?? '',
              role: target?.role?.value ?? '',
              name: target?.name?.value ?? '',
            };
          }),
        }
      : null;
  };
  const axActiveDescendantEntries = rawAxNodes
    .map((node) => ({
      role: node.role?.value ?? '',
      name: node.name?.value ?? '',
      activeDescendant: activeDescendantOf(node),
    }))
    .filter((entry) => entry.activeDescendant);
  const tableRaw = rawAxNodes.find((node) => node.role?.value === 'table') ?? null;
  const filesRaw =
    rawAxNodes.find(
      (node) => node.role?.value === 'tree' && node.name?.value === '项目文件'
    ) ?? null;
  const tasksRaw =
    rawAxNodes.find(
      (node) => node.role?.value === 'list' && node.name?.value === '最近任务'
    ) ?? null;
  const viewsRaw =
    rawAxNodes.find(
      (node) =>
        node.name?.value === '工作区视图' &&
        (node.properties ?? []).some(
          (entry) => entry.name === 'activedescendant'
        )
    ) ?? null;
  const priorityRaw =
    rawAxNodes.find(
      (node) => node.role?.value === 'combobox' && node.name?.value === '优先级'
    ) ?? null;
  const priorityListRaw =
    rawAxNodes.find(
      (node) => node.role?.value === 'listbox' && node.name?.value === '优先级'
    ) ?? null;
  const menuBarRaw =
    rawAxNodes.find(
      (node) => node.role?.value === 'menubar' && node.name?.value === '应用菜单'
    ) ?? null;
  const menuPopupRaw =
    rawAxNodes.find(
      (node) =>
        node.role?.value === 'menu' &&
        ['文件', '编辑', '视图'].includes(node.name?.value)
    ) ?? null;
  return {
    dom,
    ax: nodes,
    axActiveDescendant: activeDescendantOf(tableRaw),
    axFilesActiveDescendant: activeDescendantOf(filesRaw),
    axTasksActiveDescendant: activeDescendantOf(tasksRaw),
    axViewsActiveDescendant: activeDescendantOf(viewsRaw),
    axPriorityActiveDescendant: activeDescendantOf(priorityListRaw),
    axMenuBarActiveDescendant: activeDescendantOf(menuBarRaw),
    axMenuActiveDescendant: activeDescendantOf(menuPopupRaw),
    axActiveDescendantEntries,
  };
}

async function waitForA11ySurface(send, predicate, description) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      last = await readA11ySurface(send);
      if (last?.dom && predicate(last)) return last;
    } catch (error) {
      lastError = error?.message ?? String(error);
    }
    await sleep(100);
  }
  throw new Error(
    `${description} 超时；lastError=${lastError || 'none'}；` +
      `最后一次无障碍表面=${JSON.stringify(last)}；` +
      `浏览器事件=${diagnostics.slice(-4).join(' | ') || 'none'}`
  );
}

async function runA11yMode(send) {
  const ready = await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.count > 0 &&
      surface.dom.user &&
      surface.dom.password &&
      surface.dom.secretNote,
    '等待隐藏 ARIA 镜像发布'
  );
  const initialUserValue = String(ready.dom.user.value ?? '');

  const { input } = await focusTextInput(send, 'user-in');
  const focused = await waitForA11ySurface(
    send,
    (surface) => surface.dom.user?.focused === true,
    '等待 ARIA 镜像标记 TextInput 焦点'
  );

  await dispatchKey(send, {
    key: 'Z',
    code: 'KeyZ',
    virtualKeyCode: 90,
    text: 'Z',
  });
  const typed = await waitForA11ySurface(
    send,
    (surface) => String(surface.dom.user?.value ?? '') === `${initialUserValue}Z`,
    '等待 ARIA 镜像更新 TextInput 值'
  );

  await focusTextInput(send, 'pass-in');
  const passwordFocused = await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.password?.focused === true &&
      String(surface.dom.ime?.description ?? '').includes('敏感内容已隐藏'),
    '等待敏感密码框的焦点代理'
  );

  await send('Input.imeSetComposition', {
    text: 'ni',
    selectionStart: 2,
    selectionEnd: 2,
    replacementStart: 0,
    replacementEnd: 0,
  });
  const passwordComposing = await waitForA11ySurface(
    send,
    (surface) => surface.dom.ime?.type === 'password',
    '等待密码框把 IME 桥切换为 type=password'
  );
  const passwordCompositionFocused = passwordComposing.ax
    .filter((node) => node.focused)
    .map((node) => ({
      role: node.role,
      name: node.name,
      value: node.value,
      description: node.description,
      properties: node.properties,
    }));
  await send('Input.imeSetComposition', {
    text: '',
    selectionStart: 0,
    selectionEnd: 0,
    replacementStart: 0,
    replacementEnd: 0,
  });

  await focusTextInput(send, 'save');
  const saveFocused = await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.save?.focused === true &&
      String(surface.dom.ime?.label ?? '') === '保存' &&
      String(surface.dom.ime?.description ?? '').includes('按钮'),
    '等待保存按钮的焦点代理'
  );

  const findAx = (surface, role, name) =>
    surface.ax.find((node) => node.role === role && node.name === name) ?? null;
  const application = ready.ax.find(
    (node) => node.role === 'application' && node.name === 'Y901 application'
  );
  const textboxes = typed.ax.filter(
    (node) => node.role === 'textbox' && node.name === '用户名'
  );
  const userAx =
    textboxes.find((node) => !node.focused && node.value === `${initialUserValue}Z`) ??
    textboxes.find((node) => !node.focused) ??
    null;
  const focusAx =
    textboxes.find((node) => node.focused) ??
    typed.ax.find((node) => node.focused && node.role === 'textbox') ??
    null;
  const saveAx = findAx(ready, 'button', '保存');
  const passwordAxMirror =
    passwordFocused.ax.find(
      (node) =>
        node.role === 'textbox' &&
        node.name === '密码' &&
        node.focused === false
    ) ?? null;
  const passwordAxFocus =
    passwordFocused.ax.find(
      (node) => node.role === 'textbox' && node.focused === true
    ) ?? null;
  const secretNoteAx =
    ready.ax.find(
      (node) =>
        node.role === 'textbox' &&
        node.name === '敏感备注' &&
        node.focused === false
    ) ?? null;
  const saveAxFocus =
    saveFocused.ax.find(
      (node) => node.role === 'textbox' && node.focused === true
    ) ?? null;

  return {
    dom: {
      role: ready.dom.role,
      count: ready.dom.count,
      htmlIdCount: ready.dom.htmlIdCount,
      uniqueHtmlIdCount: ready.dom.uniqueHtmlIdCount,
      activeDescendantCount: ready.dom.activeDescendantCount,
      activeDescendantValid: ready.dom.activeDescendantValid,
      activeDescendants: ready.dom.activeDescendants,
      activeId: typed.dom.activeId,
      userRole: ready.dom.user.role,
      userLabel: ready.dom.user.label,
      userValue: initialUserValue,
      focused: focused.dom.user.focused,
      typedValue: typed.dom.user.value,
      saveRole: ready.dom.save?.role ?? '',
      saveLabel: ready.dom.save?.label ?? '',
      imeLabel: typed.dom.ime?.label ?? '',
      imeDescription: typed.dom.ime?.description ?? '',
      imeRole: typed.dom.ime?.role ?? '',
      imeRoleDescription: typed.dom.ime?.roleDescription ?? '',
      imeActiveDescendant: typed.dom.ime?.activeDescendant ?? '',
      imeValue: typed.dom.ime?.value ?? '',
      visuallyHidden:
        ready.dom.style.includes('clip:rect') &&
        !ready.dom.style.includes('display:none') &&
        !ready.dom.style.includes('visibility:hidden'),
      activeDescendant: ready.axActiveDescendant,
      saveFocus: {
        focused: saveFocused.dom.save?.focused ?? false,
        imeLabel: saveFocused.dom.ime?.label ?? '',
        imeDescription: saveFocused.dom.ime?.description ?? '',
        imeValue: saveFocused.dom.ime?.value ?? '',
        axName: saveAxFocus?.name ?? '',
        axValue: saveAxFocus?.value ?? '',
        axDescription: saveAxFocus?.description ?? '',
      },
      password: {
        role: ready.dom.password.role,
        label: ready.dom.password.label,
        sensitive: ready.dom.password.sensitive,
        value: passwordFocused.dom.password?.value ?? '',
        focused: passwordFocused.dom.password?.focused ?? false,
        secretLeakCount: passwordFocused.dom.secretLeakCount,
        imeLabel: passwordFocused.dom.ime?.label ?? '',
        imeDescription: passwordFocused.dom.ime?.description ?? '',
        imeValue: passwordFocused.dom.ime?.value ?? '',
        imeType: passwordComposing.dom.ime?.type ?? '',
        compositionFocused: passwordCompositionFocused,
      },
      secretNote: {
        role: ready.dom.secretNote.role,
        label: ready.dom.secretNote.label,
        sensitive: ready.dom.secretNote.sensitive,
        value: ready.dom.secretNote.value,
        secretLeakCount: ready.dom.secretLeakCount,
      },
    },
    ax: {
      application: Boolean(application),
      textbox: Boolean(userAx),
      textboxValue: userAx?.value ?? '',
      textboxCount: textboxes.length,
      button: Boolean(saveAx),
      mirrorFocused: userAx?.focused ?? false,
      nodeCount: typed.ax.length,
      focusRole: focusAx?.role ?? '',
      focusName: focusAx?.name ?? '',
      focusValue: focusAx?.value ?? '',
      focusDescription: focusAx?.description ?? '',
      passwordMirrorValue: passwordAxMirror?.value ?? '',
      passwordFocusName: passwordAxFocus?.name ?? '',
      passwordFocusValue: passwordAxFocus?.value ?? '',
      passwordFocusDescription: passwordAxFocus?.description ?? '',
      secretNoteValue: secretNoteAx?.value ?? '',
      focusRoleDescription: focusAx?.properties?.roledescription ?? '',
      focused: typed.ax
        .filter((node) => node.focused)
        .map((node) => ({
          role: node.role,
          name: node.name,
          value: node.value,
          description: node.description,
          properties: node.properties,
        })),
    },
    inputRect: input.rect,
  };
}

async function runTabMode(send) {
  await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.count > 0 &&
      surface.dom.user &&
      surface.dom.password &&
      surface.dom.secretNote,
    '等待隐藏 ARIA 镜像发布'
  );

  const { click } = await focusTextInput(send, 'user-in');
  const initial = await waitForA11ySurface(
    send,
    (surface) => surface.dom.user?.focused === true,
    '等待 Tab 遍历起点 user-in 获得镜像焦点'
  );
  await evaluate(
    send,
    `(() => {
      window.__y901TabDiagnostics = [];
      const record = (phase) => (event) => {
        window.__y901TabDiagnostics.push({
          phase,
          type: event.type,
          key: event.key,
          code: event.code,
          shift: event.shiftKey,
          repeat: event.repeat,
          composing: event.isComposing,
          defaultPrevented: event.defaultPrevented,
          activeId: document.activeElement?.id || '',
          hasFocus: document.hasFocus(),
        });
      };
      window.__y901TabCapture = record('capture');
      window.__y901TabBubble = record('bubble');
      window.addEventListener('keydown', window.__y901TabCapture, true);
      window.addEventListener('keydown', window.__y901TabBubble, false);
      window.addEventListener('keyup', window.__y901TabBubble, false);
    })()`
  );

  async function readTabDiagnostics() {
    const events = await evaluate(
      send,
      `Array.isArray(window.__y901TabDiagnostics) ? window.__y901TabDiagnostics.slice() : []`
    );
    return {
      events,
      eventProbe: await readEventProbe(send).catch(() => null),
      activeId: await evaluate(
        send,
        `document.activeElement?.id || ''`
      ),
      hasFocus: await evaluate(send, `document.hasFocus()`),
    };
  }

  async function pressAndWait(shift, id, label, descriptionNeedle = '') {
    await dispatchTab(send, shift);
    let surface;
    try {
      surface = await waitForA11ySurface(
        send,
        (state) =>
          state.dom.focusedCount === 1 &&
          state.dom.focusedIds[0] === id &&
          String(state.dom.ime?.label ?? '') === label &&
          String(state.dom.ime?.description ?? '').includes(descriptionNeedle),
        `等待 ${shift ? 'Shift+Tab' : 'Tab'} 把焦点移到 ${id}`
      );
    } catch (error) {
      const diagnostics = await readTabDiagnostics();
      throw new Error(
        `${error.message}；Tab 诊断=${JSON.stringify(diagnostics)}`
      );
    }
    const axFocus =
      surface.ax.find(
        (node) => node.focused === true && node.role !== 'RootWebArea'
      ) ?? null;
    return {
      id,
      shift,
      activeId: surface.dom.activeId,
      focusedIds: surface.dom.focusedIds,
      imeLabel: surface.dom.ime?.label ?? '',
      imeDescription: surface.dom.ime?.description ?? '',
      imeValue: surface.dom.ime?.value ?? '',
      secretLeakCount: surface.dom.secretLeakCount,
      axFocus: axFocus
        ? {
            role: axFocus.role,
            name: axFocus.name,
            value: axFocus.value,
            description: axFocus.description,
          }
        : null,
    };
  }

  const password = await pressAndWait(
    false,
    'pass-in',
    '密码',
    '敏感内容已隐藏'
  );
  const port = await pressAndWait(false, 'port-in', '端口', '8080');
  const secret = await pressAndWait(
    false,
    'secret-note',
    '敏感备注',
    '敏感内容已隐藏'
  );
  const backToPort = await pressAndWait(true, 'port-in', '端口', '8080');

  return {
    click,
    initialFocus: initial.dom.focusedIds,
    initialActiveId: initial.dom.activeId,
    steps: [password, port, secret, backToPort],
  };
}

async function runTableMode(send) {
  await waitForA11ySurface(
    send,
    (surface) => surface.dom.history && surface.dom.historyActive,
    '等待表格进入隐藏 ARIA 镜像'
  );

  await focusTextInput(send, 'user-in');
  await waitForA11ySurface(
    send,
    (surface) => surface.dom.user?.focused === true,
    '等待表格键盘导航起点 user-in 获得焦点'
  );

  const expectedTabPath = [
    'pass-in',
    'port-in',
    'secret-note',
    'cancel',
    'save',
    'history',
  ];
  const tabPath = [];
  let current = 'user-in';
  for (let i = 0; i < expectedTabPath.length + 2 && current !== 'history'; i++) {
    const before = current;
    await dispatchTab(send, false);
    const next = await waitForA11ySurface(
      send,
      (surface) =>
        surface.dom.focusedCount === 1 &&
        surface.dom.focusedIds[0] !== before,
      `等待 Tab 从 ${before} 向前移动`
    );
    if (next.dom.activeId !== 'y901-ime') {
      throw new Error(
        `Tab 到 ${next.dom.focusedIds[0]} 时浏览器焦点离开了 IME 桥：` +
          `active=${next.dom.activeId}`
      );
    }
    current = next.dom.focusedIds[0];
    tabPath.push(current);
  }
  if ((tabPath.join(',')) !== expectedTabPath.join(',')) {
    throw new Error(
      `表格前焦点顺序不对：期望 ${expectedTabPath.join(',')}，实际 ${tabPath.join(',')}`
    );
  }

  async function waitForCell(targetId, cellLabel, description) {
    return waitForA11ySurface(
      send,
      (surface) =>
        surface.dom.history?.focused === true &&
        surface.dom.historyActive?.targetId === targetId &&
        surface.dom.historyActive?.valid === true &&
        surface.dom.historyActive?.label === cellLabel &&
        surface.dom.focusedCount === 1 &&
        surface.dom.focusedIds[0] === 'history' &&
        String(surface.dom.ime?.label ?? '') === '连接历史' &&
        String(surface.dom.ime?.description ?? '').includes(
          `当前单元格：${cellLabel}`
        ) &&
        surface.axActiveDescendant?.relatedNodes?.[0]?.idref === targetId,
      description
    );
  }

  async function snapshot(surface, key = '') {
    const tree = await readTree(send);
    const axFocus =
      surface.ax.find(
        (node) => node.focused === true && node.role !== 'RootWebArea'
      ) ?? null;
    return {
      key,
      activeId: surface.dom.activeId,
      focusedIds: surface.dom.focusedIds,
      targetId: surface.dom.historyActive.targetId,
      cellLabel: surface.dom.historyActive.label,
      role: surface.dom.historyActive.role,
      imeLabel: surface.dom.ime?.label ?? '',
      imeDescription: surface.dom.ime?.description ?? '',
      proxyId: surface.dom.ime?.proxyId ?? '',
      historyValue: String(findNode(tree, 'history')?.value ?? ''),
      axTargetId:
        surface.axActiveDescendant?.relatedNodes?.[0]?.idref ?? '',
      axTargetRole:
        surface.axActiveDescendant?.relatedNodes?.[0]?.role ?? '',
      axFocus: axFocus
        ? {
            role: axFocus.role,
            name: axFocus.name,
            value: axFocus.value,
            description: axFocus.description,
          }
        : null,
    };
  }

  const initial = await waitForCell(
    'y901-a11y-history_u23_r0c0',
    '2026-11-14 10:32',
    '等待表格初始活动单元格 r0c0'
  );
  const steps = [await snapshot(initial, 'initial')];

  async function pressAndWait(
    key,
    code,
    virtualKeyCode,
    targetId,
    cellLabel,
    description
  ) {
    await dispatchKey(send, { key, code, virtualKeyCode });
    const surface = await waitForCell(targetId, cellLabel, description);
    steps.push(await snapshot(surface, key));
  }

  await pressAndWait(
    'ArrowRight',
    'ArrowRight',
    39,
    'y901-a11y-history_u23_r0c1',
    '成功',
    '等待 ArrowRight 把活动单元格移到第 2 列'
  );
  await pressAndWait(
    'ArrowDown',
    'ArrowDown',
    40,
    'y901-a11y-history_u23_r1c1',
    '失败',
    '等待 ArrowDown 把活动行移到第 2 行'
  );
  await pressAndWait(
    'Home',
    'Home',
    36,
    'y901-a11y-history_u23_r0c1',
    '成功',
    '等待 Home 回到第一行'
  );
  await pressAndWait(
    'End',
    'End',
    35,
    'y901-a11y-history_u23_r2c1',
    '成功',
    '等待 End 移到最后一行的第 2 列'
  );

  return {
    tabPath,
    steps,
  };
}

async function runCollectionsMode(send) {
  await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.files &&
      surface.dom.tasks &&
      surface.dom.ime &&
      surface.dom.treeItemCount === 4 &&
      surface.dom.listItemCount === 4,
    '等待 TreeView / ListView 进入隐藏 ARIA 镜像'
  );

  const canvas = await evaluate(
    send,
    `(() => {
      const r = document.getElementById('y901-canvas').getBoundingClientRect();
      return { left: r.left, top: r.top, dpr: window.devicePixelRatio };
    })()`
  );
  await dispatchClick(
    send,
    canvas.left + 4 / canvas.dpr,
    canvas.top + 4 / canvas.dpr
  );
  await evaluate(send, `document.getElementById('y901-ime')?.focus()`);

  async function snapshot(surface, key, area) {
    const tree = await readTree(send);
    const active = area === 'files' ? surface.dom.filesActive : surface.dom.tasksActive;
    const axActive =
      area === 'files'
        ? surface.axFilesActiveDescendant
        : surface.axTasksActiveDescendant;
    const axFocus =
      surface.ax.find(
        (node) => node.focused === true && node.role !== 'RootWebArea'
      ) ?? null;
    return {
      area,
      key,
      activeId: surface.dom.activeId,
      focusedIds: surface.dom.focusedIds,
      targetId: active.targetId,
      label: active.label,
      role: active.role,
      proxyId: surface.dom.ime?.proxyId ?? '',
      imeLabel: surface.dom.ime?.label ?? '',
      imeDescription: surface.dom.ime?.description ?? '',
      value: String(findNode(tree, area)?.value ?? ''),
      treeItemCount: surface.dom.treeItemCount,
      listItemCount: surface.dom.listItemCount,
      axTargetId: axActive?.relatedNodes?.[0]?.idref ?? '',
      axTargetRole: axActive?.relatedNodes?.[0]?.role ?? '',
      axTargetName: axActive?.relatedNodes?.[0]?.name ?? '',
      axFocus: axFocus
        ? {
            role: axFocus.role,
            name: axFocus.name,
            value: axFocus.value,
            description: axFocus.description,
          }
        : null,
    };
  }

  const transitions = [];

  await dispatchTab(send, false);
  const treeFocused = await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.activeId === 'y901-ime' &&
      surface.dom.focusedCount === 1 &&
      surface.dom.focusedIds[0] === 'files' &&
      surface.dom.files?.label === '项目文件' &&
      surface.dom.filesActive?.targetId === '' &&
      String(surface.dom.ime?.label ?? '') === '项目文件' &&
      String(surface.dom.ime?.description ?? '').includes('树'),
    '等待 Tab 把焦点移到 TreeView'
  );
  transitions.push('Tab -> files');
  const treeSteps = [await snapshot(treeFocused, 'Tab', 'files')];

  async function pressTree(
    key,
    code,
    virtualKeyCode,
    targetId,
    label,
    description,
    itemCount = 4
  ) {
    await dispatchKey(send, { key, code, virtualKeyCode });
    const surface = await waitForA11ySurface(
      send,
      (state) =>
        state.dom.activeId === 'y901-ime' &&
        state.dom.focusedCount === 1 &&
        state.dom.focusedIds[0] === 'files' &&
        state.dom.filesActive?.targetId === targetId &&
        state.dom.filesActive?.valid === true &&
        state.dom.filesActive?.label === label &&
        state.dom.filesActive?.role === 'treeitem' &&
        state.dom.treeItemCount === itemCount &&
        String(state.dom.ime?.label ?? '') === '项目文件' &&
        String(state.dom.ime?.description ?? '').includes(
          `当前树节点：${label}`
        ) &&
        state.axFilesActiveDescendant?.relatedNodes?.[0]?.idref === targetId,
      description
    );
    treeSteps.push(await snapshot(surface, key, 'files'));
  }

  await pressTree(
    'ArrowDown',
    'ArrowDown',
    40,
    'y901-a11y-files_u23_i0',
    'src',
    '等待 ArrowDown 选中第一个树节点'
  );
  await pressTree(
    'ArrowDown',
    'ArrowDown',
    40,
    'y901-a11y-files_u23_i1',
    'main.rs',
    '等待 ArrowDown 进入第一个子节点'
  );
  await pressTree(
    'ArrowUp',
    'ArrowUp',
    38,
    'y901-a11y-files_u23_i0',
    'src',
    '等待 ArrowUp 回到父节点'
  );
  await pressTree(
    'ArrowRight',
    'ArrowRight',
    39,
    'y901-a11y-files_u23_i1',
    'main.rs',
    '等待 ArrowRight 进入展开节点的首个子项'
  );
  await pressTree(
    'ArrowLeft',
    'ArrowLeft',
    37,
    'y901-a11y-files_u23_i0',
    'src',
    '等待 ArrowLeft 从子项回到父节点'
  );
  await pressTree(
    'ArrowLeft',
    'ArrowLeft',
    37,
    'y901-a11y-files_u23_i0',
    'src',
    '等待 ArrowLeft 折叠父节点并只导出 2 个可见树项',
    2
  );
  await pressTree(
    'End',
    'End',
    35,
    'y901-a11y-files_u23_i1',
    'README.md',
    '等待 End 选中折叠后最后一个可见树项',
    2
  );
  await pressTree(
    'Home',
    'Home',
    36,
    'y901-a11y-files_u23_i0',
    'src',
    '等待 Home 回到第一个可见树项',
    2
  );

  await dispatchTab(send, false);
  const listFocused = await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.activeId === 'y901-ime' &&
      surface.dom.focusedCount === 1 &&
      surface.dom.focusedIds[0] === 'tasks' &&
      surface.dom.tasks?.label === '最近任务' &&
      surface.dom.tasksActive?.targetId === '' &&
      String(surface.dom.ime?.label ?? '') === '最近任务' &&
      String(surface.dom.ime?.description ?? '').includes('列表'),
    '等待 Tab 把焦点从 TreeView 移到 ListView'
  );
  transitions.push('Tab -> tasks');
  const listSteps = [await snapshot(listFocused, 'Tab', 'tasks')];

  async function pressList(
    key,
    code,
    virtualKeyCode,
    targetId,
    label,
    description
  ) {
    await dispatchKey(send, { key, code, virtualKeyCode });
    const surface = await waitForA11ySurface(
      send,
      (state) =>
        state.dom.activeId === 'y901-ime' &&
        state.dom.focusedCount === 1 &&
        state.dom.focusedIds[0] === 'tasks' &&
        state.dom.tasksActive?.targetId === targetId &&
        state.dom.tasksActive?.valid === true &&
        state.dom.tasksActive?.label === label &&
        state.dom.tasksActive?.role === 'listitem' &&
        String(state.dom.ime?.label ?? '') === '最近任务' &&
        String(state.dom.ime?.description ?? '').includes(
          `当前列表项：${label}`
        ) &&
        state.axTasksActiveDescendant?.relatedNodes?.[0]?.idref === targetId,
      description
    );
    listSteps.push(await snapshot(surface, key, 'tasks'));
  }

  await pressList(
    'ArrowDown',
    'ArrowDown',
    40,
    'y901-a11y-tasks_u23_item0',
    '构建成功',
    '等待 ArrowDown 选中列表第 1 项'
  );
  await pressList(
    'ArrowDown',
    'ArrowDown',
    40,
    'y901-a11y-tasks_u23_item1',
    '运行测试',
    '等待 ArrowDown 移到列表第 2 项'
  );
  await pressList(
    'End',
    'End',
    35,
    'y901-a11y-tasks_u23_item3',
    '清理缓存',
    '等待 End 移到列表最后一项'
  );
  await pressList(
    'Home',
    'Home',
    36,
    'y901-a11y-tasks_u23_item0',
    '构建成功',
    '等待 Home 回到列表第一项'
  );

  return {
    transitions,
    treeSteps,
    listSteps,
  };
}

async function runTabsMode(send) {
  await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.views &&
      surface.dom.ime &&
      surface.dom.tabCount === 3 &&
      surface.dom.viewsActive?.targetId === 'y901-a11y-views_u23_tab0' &&
      surface.dom.viewsActive?.role === 'tab',
    '等待 Tabs 进入隐藏 ARIA 镜像'
  );

  const canvas = await evaluate(
    send,
    `(() => {
      const r = document.getElementById('y901-canvas').getBoundingClientRect();
      return { left: r.left, top: r.top, dpr: window.devicePixelRatio };
    })()`
  );
  await dispatchClick(
    send,
    canvas.left + 4 / canvas.dpr,
    canvas.top + 4 / canvas.dpr
  );
  await evaluate(send, `document.getElementById('y901-ime')?.focus()`);

  async function snapshot(surface, key) {
    const axFocus =
      surface.ax.find(
        (node) => node.focused === true && node.role !== 'RootWebArea'
      ) ?? null;
    return {
      key,
      activeId: surface.dom.activeId,
      focusedIds: surface.dom.focusedIds,
      targetId: surface.dom.viewsActive?.targetId ?? '',
      label: surface.dom.viewsActive?.label ?? '',
      role: surface.dom.viewsActive?.role ?? '',
      tabCount: surface.dom.tabCount,
      proxyId: surface.dom.ime?.proxyId ?? '',
      imeLabel: surface.dom.ime?.label ?? '',
      imeDescription: surface.dom.ime?.description ?? '',
      axTargetId: surface.axViewsActiveDescendant?.relatedNodes?.[0]?.idref ?? '',
      axTargetRole:
        surface.axViewsActiveDescendant?.relatedNodes?.[0]?.role ?? '',
      axFocus: axFocus
        ? {
            role: axFocus.role,
            name: axFocus.name,
            value: axFocus.value,
            description: axFocus.description,
          }
        : null,
    };
  }

  await dispatchTab(send, false);
  const initial = await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.activeId === 'y901-ime' &&
      surface.dom.focusedCount === 1 &&
      surface.dom.focusedIds[0] === 'views' &&
      surface.dom.views?.label === '工作区视图' &&
      surface.dom.viewsActive?.targetId === 'y901-a11y-views_u23_tab0' &&
      surface.dom.viewsActive?.role === 'tab' &&
      surface.dom.viewsActive?.label === '概览' &&
      String(surface.dom.ime?.label ?? '') === '工作区视图' &&
      String(surface.dom.ime?.description ?? '').includes(
        '标签栏；当前标签页：概览'
      ) &&
      surface.axViewsActiveDescendant?.relatedNodes?.[0]?.idref ===
        'y901-a11y-views_u23_tab0',
    '等待 Tab 把焦点移到 Tabs'
  );
  const steps = [await snapshot(initial, 'Tab')];

  async function pressTabs(
    key,
    code,
    virtualKeyCode,
    targetId,
    label,
    description
  ) {
    await dispatchKey(send, { key, code, virtualKeyCode });
    const surface = await waitForA11ySurface(
      send,
      (state) =>
        state.dom.activeId === 'y901-ime' &&
        state.dom.focusedCount === 1 &&
        state.dom.focusedIds[0] === 'views' &&
        state.dom.viewsActive?.targetId === targetId &&
        state.dom.viewsActive?.valid === true &&
        state.dom.viewsActive?.label === label &&
        state.dom.viewsActive?.role === 'tab' &&
        String(state.dom.ime?.label ?? '') === '工作区视图' &&
        String(state.dom.ime?.description ?? '').includes(
          `当前标签页：${label}`
        ) &&
        state.axViewsActiveDescendant?.relatedNodes?.[0]?.idref === targetId,
      description
    );
    steps.push(await snapshot(surface, key));
  }

  await pressTabs(
    'ArrowRight',
    'ArrowRight',
    39,
    'y901-a11y-views_u23_tab1',
    '活动',
    '等待 ArrowRight 选中第二个标签'
  );
  await pressTabs(
    'ArrowRight',
    'ArrowRight',
    39,
    'y901-a11y-views_u23_tab2',
    '设置',
    '等待 ArrowRight 选中第三个标签'
  );
  await pressTabs(
    'End',
    'End',
    35,
    'y901-a11y-views_u23_tab2',
    '设置',
    '等待 End 停在最后一个标签'
  );
  await pressTabs(
    'Home',
    'Home',
    36,
    'y901-a11y-views_u23_tab0',
    '概览',
    '等待 Home 回到第一个标签'
  );
  await pressTabs(
    'ArrowLeft',
    'ArrowLeft',
    37,
    'y901-a11y-views_u23_tab2',
    '设置',
    '等待 ArrowLeft 从第一个标签回绕到最后一个'
  );
  await pressTabs(
    'ArrowRight',
    'ArrowRight',
    39,
    'y901-a11y-views_u23_tab0',
    '概览',
    '等待 ArrowRight 从最后一个标签回绕到第一个'
  );

  return { steps };
}

async function runCompositesMode(send) {
  await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.priority?.role === 'combobox' &&
      surface.dom.menuBar?.role === 'menubar' &&
      surface.dom.listboxCount === 0 &&
      surface.dom.menuCount === 0,
    '等待 ComboBox / MenuBar 进入隐藏 ARIA 镜像'
  );

  const canvas = await evaluate(
    send,
    `(() => {
      const r = document.getElementById('y901-canvas').getBoundingClientRect();
      return { left: r.left, top: r.top, dpr: window.devicePixelRatio };
    })()`
  );
  await dispatchClick(
    send,
    canvas.left + 4 / canvas.dpr,
    canvas.top + 4 / canvas.dpr
  );
  await evaluate(send, `document.getElementById('y901-ime')?.focus()`);

  function snapshot(surface, key) {
    const axFocus =
      surface.ax.find(
        (node) => node.focused === true && node.role !== 'RootWebArea'
      ) ?? null;
    return {
      key,
      activeId: surface.dom.activeId,
      focusedIds: surface.dom.focusedIds,
      priorityRole: surface.dom.priority?.role ?? '',
      priorityLabel: surface.dom.priority?.label ?? '',
      priorityValue: surface.dom.priority?.value ?? '',
      priorityExpanded: surface.dom.priority?.expanded ?? '',
      priorityStatus: surface.dom.priorityStatus?.label ?? '',
      listRole: surface.dom.priorityList?.role ?? '',
      listLabel: surface.dom.priorityList?.label ?? '',
      listTargetId: surface.dom.priorityListActive?.targetId ?? '',
      listTargetLabel: surface.dom.priorityListActive?.label ?? '',
      listTargetRole: surface.dom.priorityListActive?.role ?? '',
      menuBarRole: surface.dom.menuBar?.role ?? '',
      menuBarLabel: surface.dom.menuBar?.label ?? '',
      menuBarTargetId: surface.dom.menuBarActive?.targetId ?? '',
      menuBarTargetLabel: surface.dom.menuBarActive?.label ?? '',
      menuBarTargetRole: surface.dom.menuBarActive?.role ?? '',
      menuPopupRole: surface.dom.menuPopup?.role ?? '',
      menuPopupLabel: surface.dom.menuPopup?.label ?? '',
      menuTargetId: surface.dom.menuPopupActive?.targetId ?? '',
      menuTargetLabel: surface.dom.menuPopupActive?.label ?? '',
      menuTargetRole: surface.dom.menuPopupActive?.role ?? '',
      menuStatus: surface.dom.menuStatus?.label ?? '',
      listboxCount: surface.dom.listboxCount,
      optionCount: surface.dom.optionCount,
      menuCount: surface.dom.menuCount,
      menuitemCount: surface.dom.menuitemCount,
      proxyId: surface.dom.ime?.proxyId ?? '',
      imeLabel: surface.dom.ime?.label ?? '',
      imeDescription: surface.dom.ime?.description ?? '',
      axPriorityTarget:
        surface.axPriorityActiveDescendant?.relatedNodes?.[0]?.idref ?? '',
      axMenuBarTarget:
        surface.axMenuBarActiveDescendant?.relatedNodes?.[0]?.idref ?? '',
      axMenuTarget:
        surface.axMenuActiveDescendant?.relatedNodes?.[0]?.idref ?? '',
      axFocus: axFocus
        ? {
            role: axFocus.role,
            name: axFocus.name,
            value: axFocus.value,
            description: axFocus.description,
          }
        : null,
    };
  }

  const steps = [];

  await dispatchTab(send, false);
  let surface = await waitForA11ySurface(
    send,
    (state) =>
      state.dom.activeId === 'y901-ime' &&
      state.dom.focusedCount === 1 &&
      state.dom.focusedIds[0] === 'priority' &&
      state.dom.priority?.role === 'combobox' &&
      state.dom.priority?.label === '优先级' &&
      state.dom.priority?.expanded === 'false' &&
      String(state.dom.ime?.label ?? '') === '优先级' &&
      String(state.dom.ime?.description ?? '').includes('当前值：请选择'),
    '等待 Tab 聚焦 ComboBox'
  );
  steps.push(snapshot(surface, 'Tab -> combo'));

  await dispatchKey(send, {
    key: 'Enter',
    code: 'Enter',
    virtualKeyCode: 13,
  });
  surface = await waitForA11ySurface(
    send,
    (state) =>
      state.dom.activeId === 'y901-ime' &&
      state.dom.focusedCount === 1 &&
      state.dom.focusedIds[0] === 'priority-list' &&
      state.dom.priority?.expanded === 'true' &&
      state.dom.priorityList?.role === 'listbox' &&
      state.dom.priorityList?.label === '优先级' &&
      state.dom.priorityListActive?.targetId ===
        'y901-a11y-priority-list_u23_opt0' &&
      state.dom.priorityListActive?.role === 'option' &&
      state.dom.priorityListActive?.label === '低' &&
      state.dom.optionCount === 3 &&
      String(state.dom.ime?.description ?? '').includes('当前选项：低') &&
      state.axPriorityActiveDescendant?.relatedNodes?.[0]?.idref ===
        'y901-a11y-priority-list_u23_opt0',
    '等待 Enter 打开 listbox 并聚焦'
  );
  steps.push(snapshot(surface, 'Enter -> combo list'));

  async function pressList(key, code, virtualKeyCode, index, label) {
    await dispatchKey(send, { key, code, virtualKeyCode });
    const state = await waitForA11ySurface(
      send,
      (next) =>
        next.dom.focusedCount === 1 &&
        next.dom.focusedIds[0] === 'priority-list' &&
        next.dom.priorityListActive?.targetId ===
          `y901-a11y-priority-list_u23_opt${index}` &&
        next.dom.priorityListActive?.role === 'option' &&
        next.dom.priorityListActive?.label === label &&
        String(next.dom.ime?.description ?? '').includes(
          `当前选项：${label}`
        ) &&
        next.axPriorityActiveDescendant?.relatedNodes?.[0]?.idref ===
          `y901-a11y-priority-list_u23_opt${index}`,
      `等待弹层高亮移动到 ${label}`
    );
    steps.push(snapshot(state, `${key} -> ${label}`));
  }

  await pressList('ArrowDown', 'ArrowDown', 40, 1, '中');
  await pressList('ArrowDown', 'ArrowDown', 40, 2, '高');

  await dispatchKey(send, {
    key: 'Enter',
    code: 'Enter',
    virtualKeyCode: 13,
  });
  surface = await waitForA11ySurface(
    send,
    (state) =>
      state.dom.listboxCount === 0 &&
      state.dom.focusedCount === 1 &&
      state.dom.focusedIds[0] === 'priority' &&
      state.dom.priority?.expanded === 'false' &&
      state.dom.priority?.value === '高' &&
      state.dom.priorityStatus?.label === '优先级：高' &&
      String(state.dom.ime?.description ?? '').includes('当前值：高'),
    '等待 Enter 提交 ComboBox 选中项'
  );
  steps.push(snapshot(surface, 'Enter -> 高'));

  await dispatchTab(send, false);
  surface = await waitForA11ySurface(
    send,
    (state) =>
      state.dom.focusedCount === 1 &&
      state.dom.focusedIds[0] === 'app-menu' &&
      state.dom.menuBar?.role === 'menubar' &&
      state.dom.menuBar?.label === '应用菜单' &&
      state.dom.menuBarActive?.targetId === 'y901-a11y-app-menu_u23_item0' &&
      state.dom.menuBarActive?.role === 'menuitem' &&
      state.dom.menuBarActive?.label === '文件' &&
      String(state.dom.ime?.description ?? '').includes('当前菜单项：文件') &&
      state.axMenuBarActiveDescendant?.relatedNodes?.[0]?.idref ===
        'y901-a11y-app-menu_u23_item0',
    '等待 Tab 聚焦 MenuBar'
  );
  steps.push(snapshot(surface, 'Tab -> menubar'));

  await dispatchKey(send, {
    key: 'ArrowRight',
    code: 'ArrowRight',
    virtualKeyCode: 39,
  });
  surface = await waitForA11ySurface(
    send,
    (state) =>
      state.dom.focusedIds[0] === 'app-menu' &&
      state.dom.menuBarActive?.targetId === 'y901-a11y-app-menu_u23_item1' &&
      state.dom.menuBarActive?.label === '编辑' &&
      state.dom.menuBarActive?.role === 'menuitem' &&
      String(state.dom.ime?.description ?? '').includes('当前菜单项：编辑') &&
      state.axMenuBarActiveDescendant?.relatedNodes?.[0]?.idref ===
        'y901-a11y-app-menu_u23_item1',
    '等待 ArrowRight 切到“编辑”菜单'
  );
  steps.push(snapshot(surface, 'ArrowRight -> 编辑'));

  await dispatchKey(send, {
    key: 'Enter',
    code: 'Enter',
    virtualKeyCode: 13,
  });
  surface = await waitForA11ySurface(
    send,
    (state) =>
      state.dom.focusedCount === 1 &&
      state.dom.focusedIds[0] === 'app-menu.menu1' &&
      state.dom.menuPopup?.role === 'menu' &&
      state.dom.menuPopup?.label === '编辑' &&
      state.dom.menuPopupActive?.targetId ===
        'y901-a11y-app-menu_u2e_menu1_u23_item0' &&
      state.dom.menuPopupActive?.role === 'menuitem' &&
      state.dom.menuPopupActive?.label === '撤销' &&
      String(state.dom.ime?.label ?? '') === '编辑' &&
      String(state.dom.ime?.description ?? '').includes('当前菜单项：撤销') &&
      state.axMenuActiveDescendant?.relatedNodes?.[0]?.idref ===
        'y901-a11y-app-menu_u2e_menu1_u23_item0',
    '等待 Enter 打开菜单并聚焦'
  );
  steps.push(snapshot(surface, 'Enter -> menu'));

  await dispatchKey(send, {
    key: 'ArrowDown',
    code: 'ArrowDown',
    virtualKeyCode: 40,
  });
  surface = await waitForA11ySurface(
    send,
    (state) =>
      state.dom.focusedIds[0] === 'app-menu.menu1' &&
      state.dom.menuPopupActive?.targetId ===
        'y901-a11y-app-menu_u2e_menu1_u23_item1' &&
      state.dom.menuPopupActive?.label === '重做' &&
      String(state.dom.ime?.description ?? '').includes('当前菜单项：重做') &&
      state.axMenuActiveDescendant?.relatedNodes?.[0]?.idref ===
        'y901-a11y-app-menu_u2e_menu1_u23_item1',
    '等待菜单高亮移动到“重做”'
  );
  steps.push(snapshot(surface, 'ArrowDown -> 重做'));

  await dispatchKey(send, {
    key: 'Enter',
    code: 'Enter',
    virtualKeyCode: 13,
  });
  surface = await waitForA11ySurface(
    send,
    (state) =>
      state.dom.menuCount === 0 &&
      state.dom.focusedCount === 1 &&
      state.dom.focusedIds[0] === 'app-menu' &&
      state.dom.menuBarActive?.targetId === 'y901-a11y-app-menu_u23_item1' &&
      state.dom.menuBarActive?.label === '编辑' &&
      state.dom.menuStatus?.label === '菜单：编辑 / 重做' &&
      state.dom.priority?.value === '高' &&
      String(state.dom.ime?.description ?? '').includes('当前菜单项：编辑'),
    '等待 Enter 提交菜单项并关闭浮层'
  );
  steps.push(snapshot(surface, 'Enter -> 重做'));

  return { steps };
}

async function runOverlaysMode(send) {
  await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.details.some(
        (node) => node.id === 'open-dialog' && node.role === 'button'
      ) &&
      surface.dom.roles.dialog === 0 &&
      surface.dom.roles.menu === 1,
    '等待浮层验收页进入隐藏 ARIA 镜像'
  );

  const readyTree = await waitForTree(
    send,
    (tree) => {
      const target = findNode(tree, 'ctx-target');
      const trigger = findNode(tree, 'open-dialog');
      return (
        target &&
        target.rect &&
        target.rect.w > 0 &&
        target.rect.h > 0 &&
        trigger &&
        trigger.rect &&
        trigger.rect.w > 0
      );
    },
    '等待右键区域和对话框触发器完成布局'
  );
  const targetRect = findNode(readyTree, 'ctx-target').rect;
  const triggerRect = findNode(readyTree, 'open-dialog').rect;
  const canvas = await evaluate(
    send,
    `(() => {
      const r = document.getElementById('y901-canvas').getBoundingClientRect();
      return { left: r.left, top: r.top, dpr: window.devicePixelRatio };
    })()`
  );
  const contextPoint = {
    x: canvas.left + (targetRect.x + targetRect.w / 2) / canvas.dpr,
    y: canvas.top + (targetRect.y + targetRect.h / 2) / canvas.dpr,
  };
  const dialogPoint = {
    x: canvas.left + (triggerRect.x + triggerRect.w / 2) / canvas.dpr,
    y: canvas.top + (triggerRect.y + triggerRect.h / 2) / canvas.dpr,
  };

  function overlayDetails(surface) {
    const details = surface.dom.details ?? [];
    const dialog = details.find(
      (node) => node.id === 'confirm-dialog' && node.role === 'dialog'
    );
    const dialogTarget = dialog
      ? details.find((node) => node.domId === dialog.activeDescendant)
      : null;
    const menu = details.find(
      (node) =>
        node.role === 'menu' &&
        node.label === '编辑操作' &&
        Boolean(node.activeDescendant)
    );
    const menuTarget = menu
      ? details.find((node) => node.domId === menu.activeDescendant)
      : null;
    const status = details.find((node) => node.id === 'overlay-status');
    const axDialog =
      surface.ax.find(
        (node) => node.role === 'dialog' && node.name === '确认操作'
      ) ?? null;
    const axDialogActive =
      surface.axActiveDescendantEntries?.find(
        (entry) => entry.role === 'dialog' && entry.name === '确认操作'
      ) ?? null;
    const axMenuActive =
      surface.axActiveDescendantEntries?.find(
        (entry) => entry.role === 'menu' && entry.name === '编辑操作'
      ) ?? null;
    return {
      dialog,
      dialogTarget,
      menu,
      menuTarget,
      status,
      axDialog,
      axDialogActive,
      axMenuActive,
    };
  }

  function snapshot(surface, key) {
    const view = overlayDetails(surface);
    return {
      key,
      activeId: surface.dom.activeId,
      focusedIds: surface.dom.focusedIds,
      menuRole: view.menu?.role ?? '',
      menuLabel: view.menu?.label ?? '',
      menuTargetId: view.menuTarget?.domId ?? '',
      menuTargetRole: view.menuTarget?.role ?? '',
      menuTargetLabel: view.menuTarget?.label ?? '',
      menuCount: surface.dom.details.filter((node) => node.role === 'menu')
        .length,
      menuitemCount: surface.dom.details.filter(
        (node) => node.role === 'menuitem'
      ).length,
      axMenuTargetRole:
        view.axMenuActive?.activeDescendant?.relatedNodes?.[0]?.role ?? '',
      axMenuTargetName:
        view.axMenuActive?.activeDescendant?.relatedNodes?.[0]?.name ?? '',
      dialogRole: view.dialog?.role ?? '',
      dialogLabel: view.dialog?.label ?? '',
      dialogModal: view.dialog?.modal ?? '',
      dialogTargetId: view.dialogTarget?.domId ?? '',
      dialogTargetRole: view.dialogTarget?.role ?? '',
      dialogTargetLabel: view.dialogTarget?.label ?? '',
      dialogCount: surface.dom.roles.dialog,
      buttonCount: surface.dom.details.filter((node) => node.role === 'button')
        .length,
      status: view.status?.label ?? '',
      imeLabel: surface.dom.ime?.label ?? '',
      imeDescription: surface.dom.ime?.description ?? '',
      axFocusRole:
        surface.ax.find(
          (node) => node.focused === true && node.role !== 'RootWebArea'
        )?.role ?? '',
      axDialogModal: Boolean(view.axDialog?.properties?.modal),
      axDialogTargetRole:
        view.axDialogActive?.activeDescendant?.relatedNodes?.[0]?.role ?? '',
      axDialogTargetName:
        view.axDialogActive?.activeDescendant?.relatedNodes?.[0]?.name ?? '',
    };
  }

  const steps = [];

  await dispatchRightClick(send, contextPoint.x, contextPoint.y);
  let surface = await waitForA11ySurface(
    send,
    (state) => {
      const view = overlayDetails(state);
      return (
        view.menu?.role === 'menu' &&
        view.menuTarget?.role === 'menuitem' &&
        view.menuTarget?.label === '复制' &&
        state.dom.focusedIds.length === 1 &&
        state.dom.focusedIds[0] === view.menu?.id &&
        String(state.dom.ime?.description ?? '').includes('当前菜单项：复制') &&
        view.axMenuActive?.activeDescendant?.relatedNodes?.[0]?.role ===
          'menuitem' &&
        view.axMenuActive?.activeDescendant?.relatedNodes?.[0]?.name === '复制'
      );
    },
    '等待右键打开菜单并聚焦第一项'
  );
  steps.push(snapshot(surface, 'RightClick -> menu'));

  await dispatchKey(send, {
    key: 'ArrowDown',
    code: 'ArrowDown',
    virtualKeyCode: 40,
  });
  surface = await waitForA11ySurface(
    send,
    (state) => {
      const view = overlayDetails(state);
      return (
        view.menuTarget?.role === 'menuitem' &&
        view.menuTarget?.label === '粘贴' &&
        String(state.dom.ime?.description ?? '').includes('当前菜单项：粘贴') &&
        view.axMenuActive?.activeDescendant?.relatedNodes?.[0]?.name === '粘贴'
      );
    },
    '等待右键菜单高亮移动到“粘贴”'
  );
  steps.push(snapshot(surface, 'ArrowDown -> 粘贴'));

  await dispatchKey(send, {
    key: 'Enter',
    code: 'Enter',
    virtualKeyCode: 13,
  });
  surface = await waitForA11ySurface(
    send,
    (state) => {
      const view = overlayDetails(state);
      return (
        !view.menu &&
        view.status?.label === '右键：粘贴' &&
        state.dom.focusedIds.length === 0 &&
        state.dom.roles.dialog === 0
      );
    },
    '等待右键菜单提交并清空焦点'
  );
  steps.push(snapshot(surface, 'Enter -> 粘贴'));

  await dispatchRightClick(send, contextPoint.x, contextPoint.y);
  surface = await waitForA11ySurface(
    send,
    (state) => {
      const view = overlayDetails(state);
      return (
        view.menuTarget?.label === '复制' &&
        state.dom.focusedIds[0] === view.menu?.id
      );
    },
    '等待再次右键打开菜单'
  );
  steps.push(snapshot(surface, 'RightClick -> reopen'));

  await dispatchKey(send, {
    key: 'Escape',
    code: 'Escape',
    virtualKeyCode: 27,
  });
  surface = await waitForA11ySurface(
    send,
    (state) => {
      const view = overlayDetails(state);
      return (
        !view.menu &&
        view.status?.label === '右键：粘贴' &&
        state.dom.focusedIds.length === 0
      );
    },
    '等待 Escape 关闭右键菜单且不产生选择'
  );
  steps.push(snapshot(surface, 'Escape -> menu closed'));

  await dispatchClick(send, dialogPoint.x, dialogPoint.y);
  surface = await waitForA11ySurface(
    send,
    (state) => {
      const view = overlayDetails(state);
      return (
        view.dialog?.role === 'dialog' &&
        view.dialog?.label === '确认操作' &&
        view.dialog?.modal === 'true' &&
        state.dom.focusedIds.length === 1 &&
        state.dom.focusedIds[0] === 'confirm-dialog' &&
        view.dialogTarget?.role === 'button' &&
        view.dialogTarget?.label === '确定' &&
        state.dom.roles.button >= 3 &&
        String(state.dom.ime?.description ?? '').includes(
          '对话框；当前按钮：确定'
        ) &&
        Boolean(view.axDialog?.properties?.modal) &&
        view.axDialogActive?.activeDescendant?.relatedNodes?.[0]?.name === '确定'
      );
    },
    '等待模态对话框打开、聚焦并暴露当前按钮'
  );
  steps.push(snapshot(surface, 'Click -> dialog'));

  await dispatchKey(send, {
    key: 'ArrowLeft',
    code: 'ArrowLeft',
    virtualKeyCode: 37,
  });
  surface = await waitForA11ySurface(
    send,
    (state) => {
      const view = overlayDetails(state);
      return (
        view.dialogTarget?.role === 'button' &&
        view.dialogTarget?.label === '取消' &&
        String(state.dom.ime?.description ?? '').includes(
          '对话框；当前按钮：取消'
        ) &&
        view.axDialogActive?.activeDescendant?.relatedNodes?.[0]?.name === '取消'
      );
    },
    '等待方向键切换到“取消”'
  );
  steps.push(snapshot(surface, 'ArrowLeft -> 取消'));

  await dispatchTab(send, false);
  await sleep(100);
  surface = await waitForA11ySurface(
    send,
    (state) =>
      state.dom.roles.dialog === 1 &&
      state.dom.focusedIds.length === 1 &&
      state.dom.focusedIds[0] === 'confirm-dialog',
    '等待 Tab 后焦点仍被限制在对话框中'
  );
  steps.push(snapshot(surface, 'Tab -> still dialog'));

  await dispatchClick(send, canvas.left + 2, canvas.top + 2);
  await sleep(100);
  surface = await waitForA11ySurface(
    send,
    (state) =>
      state.dom.roles.dialog === 1 &&
      state.dom.focusedIds.length === 1 &&
      state.dom.focusedIds[0] === 'confirm-dialog' &&
      state.dom.activeId === 'y901-ime',
    '等待模态框吞掉外部点击且保持打开'
  );
  steps.push(snapshot(surface, 'Outside -> still dialog'));

  await dispatchKey(send, {
    key: 'Escape',
    code: 'Escape',
    virtualKeyCode: 27,
  });
  surface = await waitForA11ySurface(
    send,
    (state) =>
      state.dom.roles.dialog === 0 &&
      state.dom.focusedIds.length === 1 &&
      state.dom.focusedIds[0] === 'open-dialog' &&
      overlayDetails(state).status?.label === '状态：等待操作',
    '等待 Escape 关闭对话框并恢复背景焦点'
  );
  steps.push(snapshot(surface, 'Escape -> dialog closed'));

  await dispatchClick(send, dialogPoint.x, dialogPoint.y);
  surface = await waitForA11ySurface(
    send,
    (state) =>
      overlayDetails(state).dialog?.role === 'dialog' &&
      state.dom.focusedIds[0] === 'confirm-dialog',
    '等待再次打开对话框'
  );
  steps.push(snapshot(surface, 'Click -> dialog again'));

  await dispatchKey(send, {
    key: 'Enter',
    code: 'Enter',
    virtualKeyCode: 13,
  });
  surface = await waitForA11ySurface(
    send,
    (state) =>
      state.dom.roles.dialog === 0 &&
      state.dom.focusedIds.length === 1 &&
      state.dom.focusedIds[0] === 'open-dialog' &&
      overlayDetails(state).status?.label === '对话框：确定',
    '等待 Enter 提交默认按钮并恢复背景焦点'
  );
  steps.push(snapshot(surface, 'Enter -> 确定'));

  return { steps };
}

async function runFullscreenMode(send) {
  const initial = await waitForFullscreenProbe(
    send,
    () => true,
    '等待 Fullscreen 探针就绪'
  );
  if (!initial.supported) {
    return {
      supported: false,
      idleError: '',
      entered: false,
      exited: false,
      enterError: '',
      exitError: '',
    };
  }

  // Runtime.evaluate 没有 userGesture，必须被框架/浏览器以明确错误拒绝；
  // 旧版空实现会在这里返回 Ok，页面却没有任何全屏变化。
  const idle = await evaluate(
    send,
    `(() => {
      try {
        window.y901SetFullscreen(true);
        return { ok: true, error: '' };
      } catch (error) {
        return { ok: false, error: String(error) };
      }
    })()`
  );

  // 按钮 click 是真实的用户手势，requestFullscreen 只允许从这里发起。
  await clickElement(send, 'fs-enter');
  const afterEnter = await waitForFullscreenProbe(
    send,
    (status) => status.active || status.error,
    '等待 Fullscreen 进入结果',
    5000
  );

  let afterExit = afterEnter;
  if (afterEnter.active) {
    const exit = await evaluate(
      send,
      `(() => {
        try {
          window.y901SetFullscreen(false);
          return { ok: true, error: '' };
        } catch (error) {
          return { ok: false, error: String(error) };
        }
      })()`
    );
    afterExit = await waitForFullscreenProbe(
      send,
      (status) => !status.active || Boolean(status.error),
      '等待 Fullscreen 退出结果',
      5000
    );
    if (exit && !exit.ok) {
      afterExit = { ...afterExit, error: exit.error };
    }
  }

  return {
    supported: initial.supported,
    idleError: idle?.error ?? '',
    entered: Boolean(afterEnter.active),
    exited: Boolean(afterEnter.active) && !Boolean(afterExit.active),
    enterError: afterEnter.error ?? '',
    exitError: afterExit.error ?? '',
  };
}

async function main() {
  const target = await findPageTarget();
  const { ws, send } = await connect(target.webSocketDebuggerUrl);
  await send('Runtime.enable');

  let result;
  if (mode === 'title') result = await runTitleMode(send);
  else if (mode === 'interaction') result = await runInteractionMode(send);
  else if (mode === 'webgl') result = await runWebglMode(send);
  else if (mode === 'altgr') result = await runAltGrMode(send);
  else if (mode === 'ime') result = await runImeMode(send);
  else if (mode === 'focus') result = await runFocusMode(send);
  else if (mode === 'keys') result = await runKeysMode(send);
  else if (mode === 'touch') result = await runTouchMode(send);
  else if (mode === 'wheel') result = await runWheelMode(send);
  else if (mode === 'drop') result = await runDropMode(send);
  else if (mode === 'a11y') result = await runA11yMode(send);
  else if (mode === 'tab') result = await runTabMode(send);
  else if (mode === 'table') result = await runTableMode(send);
  else if (mode === 'collections') result = await runCollectionsMode(send);
  else if (mode === 'tabs') result = await runTabsMode(send);
  else if (mode === 'composites') result = await runCompositesMode(send);
  else if (mode === 'overlays') result = await runOverlaysMode(send);
  else if (mode === 'fullscreen') result = await runFullscreenMode(send);
  else throw new Error(`未知模式：${mode}`);

  console.log(`CDP_RESULT=${JSON.stringify(result)}`);
  ws.close();
}

main().catch((error) => {
  console.error(`CDP_ERROR=${error.message}`);
  process.exit(1);
});
