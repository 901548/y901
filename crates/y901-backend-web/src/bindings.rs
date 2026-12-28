//! 手写的 DOM 绑定（**不用 `web-sys`**，见 `docs/WASM.md` 决策 D6）。
//!
//! 这里只声明我们真正用到的外部符号。`#[wasm_bindgen]` 会在
//! 编译时生成 JS 桥接，名字对不上会在运行时静默失败——
//! 因此 S1 会配一条"绑定 golden test"断言 JS 侧名字（见 `docs/WASM.md` §5）。

use wasm_bindgen::prelude::*;

/// `window` 对象。
#[wasm_bindgen]
extern "C" {
    /// `window` 对象（全局单例，见 `GLOBAL_WINDOW`）。
    #[wasm_bindgen(js_name = "window")]
    pub type Window;

    /// `requestAnimationFrame(cb)`。
    ///
    /// **返回句柄必须保存**：想取消已排队的帧就靠它（`cancelAnimationFrame`）。
    /// 否则 runtime 销毁后，那个回调仍会被调用一次，
    /// 而它持有的 `Closure` 已被 drop → 抛 `closure invoked after dropped`。
    #[wasm_bindgen(method, js_name = "requestAnimationFrame")]
    pub fn request_animation_frame(this: &Window, cb: &Closure<dyn FnMut(f64)>) -> i32;

    /// `cancelAnimationFrame(handle)`。
    #[wasm_bindgen(method, js_name = "cancelAnimationFrame")]
    pub fn cancel_animation_frame(this: &Window, handle: i32);

    /// 全局 `window` 对象。
    ///
    /// **必须是全局对象而非函数**：`window` 是对象，`js_name = "window"` 写在 `fn` 上会生成
    /// `window()` 调用，浏览器报 `TypeError: window is not a function`。
    /// 用 `thread_local_v2`（wasm-bindgen 0.2.129 的推荐写法，`static` 已废弃）。
    #[wasm_bindgen(thread_local_v2, js_name = "window")]
    static GLOBAL_WINDOW: Window;

    /// `window.document`。
    #[wasm_bindgen(method, getter)]
    pub fn document(this: &Window) -> Option<Document>;

    /// `window.devicePixelRatio`：**物理像素 / CSS 像素**。
    ///
    /// 为什么必须有它：canvas 的 CSS 尺寸（`clientWidth`）是**逻辑像素**，
    /// 而 `canvas.width` 是**设备像素**。两者不成 `devicePixelRatio` 的关系时，
    /// HiDPI 屏上整块画面会被浏览器拉伸 —— 文字发虚、1px 分隔线糊成 2px。
    ///
    /// 取值可能不是有限数（无头浏览器、页面缩放到极限时见过 `0` / `NaN`），
    /// 使用方必须经 [`crate::present::physical_size`] 过滤，不要直接乘。
    #[wasm_bindgen(method, getter, js_name = "devicePixelRatio")]
    pub fn device_pixel_ratio(this: &Window) -> f64;

    /// `window.matchMedia(query)`：查询 CSS 媒体特性（主题、对比度等）。
    #[wasm_bindgen(method, js_name = "matchMedia")]
    pub fn match_media(this: &Window, query: &str) -> Option<MediaQueryList>;
}

/// `MediaQueryList`：媒体查询结果。
#[wasm_bindgen]
extern "C" {
    /// `MediaQueryList`。
    #[wasm_bindgen(js_name = "MediaQueryList")]
    pub type MediaQueryList;

    /// `MediaQueryList.matches`：当前查询是否匹配。
    #[wasm_bindgen(method, getter)]
    pub fn matches(this: &MediaQueryList) -> bool;
}

/// `HtmlCanvasElement`。
#[wasm_bindgen]
extern "C" {
    /// `HtmlCanvasElement`：实际绘图的画布。
    #[wasm_bindgen(js_name = "HtmlCanvasElement")]
    pub type HtmlCanvasElement;

    /// `canvas.width`（设备像素）。
    #[wasm_bindgen(method, getter)]
    pub fn width(this: &HtmlCanvasElement) -> u32;
    /// 设置 `canvas.width`（设备像素）。
    #[wasm_bindgen(method, setter)]
    pub fn set_width(this: &HtmlCanvasElement, v: u32);
    /// `canvas.height`（设备像素）。
    #[wasm_bindgen(method, getter)]
    pub fn height(this: &HtmlCanvasElement) -> u32;
    /// 设置 `canvas.height`（设备像素）。
    #[wasm_bindgen(method, setter)]
    pub fn set_height(this: &HtmlCanvasElement, v: u32);

    /// `getContext("2d")`。
    ///
    /// **`kind` 必须传**：`getContext` 在 JS 侧要 1 个参数，漏了就报
    /// `TypeError: 1 argument required, but only 0 present`。
    #[wasm_bindgen(method, js_name = "getContext")]
    pub fn get_context(this: &HtmlCanvasElement, kind: &str) -> Option<CanvasRenderingContext2d>;

    /// `canvas.clientWidth`（CSS 像素）。
    #[wasm_bindgen(method, getter, js_name = "clientWidth")]
    pub fn client_width(this: &HtmlCanvasElement) -> u32;

    /// `canvas.clientHeight`（CSS 像素）。
    #[wasm_bindgen(method, getter, js_name = "clientHeight")]
    pub fn client_height(this: &HtmlCanvasElement) -> u32;

    /// 设置 `tabindex`。
    ///
    /// **收键盘事件的前提**：`<canvas>` 默认不可聚焦，不设 `tabindex` 就永远收不到
    /// `keydown`。这是 S2 里最容易漏的一条（见 `docs/WASM.md` S2 笔记）。
    #[wasm_bindgen(method, js_name = "setAttribute")]
    pub fn set_attribute(this: &HtmlCanvasElement, name: &str, value: &str);

    /// `canvas.getAttribute(name)`——调试用：看内联 `style` 到底被写成了什么。
    #[wasm_bindgen(method, js_name = "getAttribute")]
    pub fn get_attribute(this: &HtmlCanvasElement, name: &str) -> Option<String>;

    /// `canvas.style`（`CSSStyleDeclaration`）。
    ///
    /// **为何用它而不是 `setAttribute("style", ...)`**：后者会**整条替换**内联
    /// 样式，把页面 CSS 里的 `width/height` 一并抹掉（这正是上一轮 resize
    /// 失效的原因）；`setProperty` 只改单个属性。
    #[wasm_bindgen(method, getter, structural, js_name = "style")]
    pub fn style(this: &HtmlCanvasElement) -> CssStyleDeclaration;

    /// `canvas.setPointerCapture(pointerId)`。
    ///
    /// **为什么必须有它**：DOM 的 `pointerup` 只发给"松手处下面的元素"，拖拽一旦拖出
    /// 画布就再也收不到抬起事件 —— 控件会永久停在 `dragging = true`（滑块/分隔条/
    /// 文本选区全中招，表现为鼠标一动就继续拖）。这与 Win32 侧 `SetCapture` 的坑
    /// **完全同源**（见 `crates/y901-backend-win32/src/window.rs` 的 `WM_*BUTTONUP` 分支，
    /// 审计项 #29）。浏览器端的对应机制就是它。
    ///
    /// 用 `catch`：指针已失效（触摸被系统手势取消、元素被移除）时 JS 会抛
    /// `NotFoundError`，不 catch 会变成 wasm panic，把整个画布带崩。
    #[wasm_bindgen(method, catch, js_name = "setPointerCapture")]
    pub fn set_pointer_capture(this: &HtmlCanvasElement, pointer_id: i32) -> Result<(), JsValue>;

    /// `canvas.releasePointerCapture(pointerId)`。
    ///
    /// 抬起/取消时成对释放：不释放的话画布会一直持有该指针，
    /// 下一次在页面别处按下可能仍被路由到画布。
    #[wasm_bindgen(method, catch, js_name = "releasePointerCapture")]
    pub fn release_pointer_capture(
        this: &HtmlCanvasElement,
        pointer_id: i32,
    ) -> Result<(), JsValue>;

    /// `canvas.ownerDocument`：取 canvas 所属文档。
    #[wasm_bindgen(method, getter, js_name = "ownerDocument")]
    pub fn owner_document(this: &HtmlCanvasElement) -> Document;

    /// `canvas.getBoundingClientRect()`：画布在**视口**中的 CSS 像素矩形。
    ///
    /// 隐藏 IME 代理使用 `position: fixed`，其 `left/top` 也是视口坐标；
    /// 只把 caret 的 canvas 内设备像素除以 dpr 还不够，必须再加画布自身的
    /// 视口偏移，否则画布不在页面左上角时候选窗仍会锚错位置。
    #[wasm_bindgen(method, js_name = "getBoundingClientRect")]
    pub fn bounding_client_rect(this: &HtmlCanvasElement) -> DomRect;

    /// `canvas.requestFullscreen()`：请求把 canvas 放进全屏。
    ///
    /// 浏览器要求调用发生在用户手势（click/keydown 等）的有效期内；
    /// 调用方必须先检查 `navigator.userActivation.isActive`。
    #[wasm_bindgen(method, catch, js_name = "requestFullscreen")]
    pub fn request_fullscreen(this: &HtmlCanvasElement) -> Result<Promise, JsValue>;
}

/// `DOMRect`（`getBoundingClientRect()` 的返回值）。
#[wasm_bindgen]
extern "C" {
    /// 元素在视口中的 CSS 像素矩形。
    #[wasm_bindgen(js_name = "DOMRect")]
    pub type DomRect;

    /// `rect.left`（视口 CSS 像素）。
    #[wasm_bindgen(method, getter)]
    pub fn left(this: &DomRect) -> f64;

    /// `rect.top`（视口 CSS 像素）。
    #[wasm_bindgen(method, getter)]
    pub fn top(this: &DomRect) -> f64;
}

/// `ResizeObserver`——监听**元素自身**的 CSS 尺寸变化。
///
/// 为什么不能只监听 `window.resize`：画布常放在侧栏/分栏/折叠面板里，
/// 容器布局一变，canvas 的 `clientWidth/clientHeight` 就变了，但 window 尺寸
/// 完全没变，不会触发 `resize`。不补这一层时，Rust 仍按旧尺寸布局和分配像素，
/// 浏览器却把旧位图拉伸到新 CSS 尺寸 —— 表现为文字发虚、命中坐标错位。
#[wasm_bindgen]
extern "C" {
    /// `ResizeObserver`。
    #[wasm_bindgen(js_name = "ResizeObserver")]
    pub type ResizeObserver;

    /// `new ResizeObserver(callback)`。
    ///
    /// 用 `catch`：极旧浏览器没有该全局构造器时会抛异常。这里把"不支持"
    /// 降级为 `Err`，调用方仍可退回 `window.resize`，而不是让应用起不来。
    #[wasm_bindgen(constructor, catch)]
    pub fn new(callback: &Closure<dyn FnMut(JsValue)>) -> Result<ResizeObserver, JsValue>;

    /// `observer.observe(target)`。
    #[wasm_bindgen(method, js_name = "observe")]
    pub fn observe(this: &ResizeObserver, target: &Element);

    /// `observer.disconnect()`：runtime 销毁时停止回调，避免闭包被调用到已释放状态。
    #[wasm_bindgen(method, js_name = "disconnect")]
    pub fn disconnect(this: &ResizeObserver);
}

/// 元素的内联样式表。
#[wasm_bindgen]
extern "C" {
    /// 元素的内联样式表（`canvas.style`）。
    #[wasm_bindgen(js_name = "CSSStyleDeclaration")]
    pub type CssStyleDeclaration;

    /// `style.setProperty(name, value)`。
    #[wasm_bindgen(method, js_name = "setProperty")]
    pub fn set_property(this: &CssStyleDeclaration, name: &str, value: &str);

    /// `style.setProperty(name, value, priority)`。
    ///
    /// `priority = "important"` 用来盖过页面 CSS 里可能存在的
    /// 全局 `canvas { cursor: ... }` 防守规则。
    #[wasm_bindgen(method, js_name = "setProperty")]
    pub fn set_property_with_priority(
        this: &CssStyleDeclaration,
        name: &str,
        value: &str,
        priority: &str,
    );

    /// `style.getPropertyValue(name)`。
    #[wasm_bindgen(method, js_name = "getPropertyValue")]
    pub fn get_property_value(this: &CssStyleDeclaration, name: &str) -> String;

    /// `style.getPropertyPriority(name)`。
    #[wasm_bindgen(method, js_name = "getPropertyPriority")]
    pub fn get_property_priority(this: &CssStyleDeclaration, name: &str) -> String;

    /// `canvas.focus()`：点击后把键盘焦点抢到 canvas 上。
    #[wasm_bindgen(method)]
    pub fn focus(this: &HtmlCanvasElement);
}

/// 2D 绘图上下文。
#[wasm_bindgen]
extern "C" {
    /// 2D 绘图上下文。
    #[wasm_bindgen(js_name = "CanvasRenderingContext2D")]
    pub type CanvasRenderingContext2d;

    /// 整幅上屏（见 `docs/WASM.md` §3.2）。
    #[wasm_bindgen(method, js_name = "putImageData")]
    pub fn put_image_data(this: &CanvasRenderingContext2d, data: &ImageData, dx: f64, dy: f64);

    /// `putImageData(imageData, 0, 0, dirtyX, dirtyY, dirtyW, dirtyH)`——**只把一块**交上去。
    ///
    /// 为什么必须用它：分块上屏时，`ImageData` 是**持久的前缓冲**（保存着 canvas
    /// 当前显示的整帧内容），每帧只把变了的窗口写进去；如果不给 `dirty*` 参数，
    /// `putImageData` 会把整张 `ImageData` 重新贴一遍 —— 分块就白做了。
    ///
    /// 注意：前四个参数是 `(img, dx, dy, ...)`，这里 `dx/dy` 恒为 0（前缓冲与
    /// canvas 像素一一对应），窗口位置由 `dirtyX/dirtyY` 表达。
    #[wasm_bindgen(method, js_name = "putImageData")]
    pub fn put_image_data_region(
        this: &CanvasRenderingContext2d,
        data: &ImageData,
        dx: f64,
        dy: f64,
        dirty_x: u32,
        dirty_y: u32,
        dirty_w: u32,
        dirty_h: u32,
    );

    /// `createImageData(w, h)`：建一张空图像（可直接写入像素）。
    #[wasm_bindgen(method, js_name = "createImageData")]
    pub fn create_image_data(this: &CanvasRenderingContext2d, w: u32, h: u32) -> ImageData;
}

/// `ImageData`。
#[wasm_bindgen]
extern "C" {
    /// `ImageData`：整幅上屏用的像素缓冲。
    #[wasm_bindgen(js_name = "ImageData")]
    pub type ImageData;

    /// `new ImageData(new Uint8ClampedArray(w*h*4), w, h)`。
    #[wasm_bindgen(constructor)]
    pub fn new(pixels: &JsValue, width: u32, height: u32) -> ImageData;

    /// 图像的像素数组（`Uint8ClampedArray`）。
    #[wasm_bindgen(method, getter)]
    pub fn data(this: &ImageData) -> Uint8ClampedArray;
}

/// 键盘事件。
#[wasm_bindgen]
extern "C" {
    /// 键盘事件。
    #[wasm_bindgen(js_name = "KeyboardEvent")]
    pub type KeyboardEvent;

    /// `KeyboardEvent.code`：物理键位，与键盘布局无关。
    #[wasm_bindgen(method, getter)]
    pub fn code(this: &KeyboardEvent) -> String;
    /// `KeyboardEvent.key`：字符值，受键盘布局影响。
    #[wasm_bindgen(method, getter)]
    pub fn key(this: &KeyboardEvent) -> String;

    /// `KeyboardEvent.ctrlKey`。
    #[wasm_bindgen(method, getter, js_name = "ctrlKey")]
    pub fn ctrl_key(this: &KeyboardEvent) -> bool;
    /// `KeyboardEvent.shiftKey`。
    #[wasm_bindgen(method, getter, js_name = "shiftKey")]
    pub fn shift_key(this: &KeyboardEvent) -> bool;
    /// `KeyboardEvent.altKey`。
    #[wasm_bindgen(method, getter, js_name = "altKey")]
    pub fn alt_key(this: &KeyboardEvent) -> bool;
    /// `KeyboardEvent.metaKey`（⌘ / Win）。只取不用：框架的 `Modifiers` 没有 meta 位。
    #[wasm_bindgen(method, getter, js_name = "metaKey")]
    pub fn meta_key(this: &KeyboardEvent) -> bool;

    /// `KeyboardEvent.getModifierState("AltGraph")`。
    ///
    /// **为什么不能只看 ctrl/alt 布尔**：德语等布局的 AltGr 同时报
    /// `ctrlKey=true, altKey=true`，但它产生的是可打印字符（`@` / `€`），
    /// 不是 Ctrl 快捷键。必须用这一位把它和真正的 Ctrl+Alt 区分开。
    #[wasm_bindgen(method, js_name = "getModifierState")]
    pub fn get_modifier_state(this: &KeyboardEvent, key: &str) -> bool;

    /// `KeyboardEvent.isComposing`：输入法正在组字。
    ///
    /// 组字期间的 `keydown` **不能**当普通按键处理，否则拼音字母会被当成
    /// "要输入的字符"插进输入框。
    #[wasm_bindgen(method, getter, js_name = "isComposing")]
    pub fn is_composing(this: &KeyboardEvent) -> bool;

    /// `KeyboardEvent.repeat`：这是长按产生的自动重复，而不是第一次按下。
    #[wasm_bindgen(method, getter, js_name = "repeat")]
    pub fn repeat(this: &KeyboardEvent) -> bool;

    /// `KeyboardEvent.keyCode`（已废弃但仍普遍可用）。
    ///
    /// 用途：输入法组字相关的按键事件常报 `229`，这是识别
    /// "这个 keydown 不是真实字符输入"的又一道保险。
    #[wasm_bindgen(method, getter, js_name = "keyCode")]
    pub fn key_code(this: &KeyboardEvent) -> u32;
}

/// 鼠标事件。
#[wasm_bindgen]
extern "C" {
    /// 鼠标事件。
    #[wasm_bindgen(js_name = "MouseEvent")]
    pub type MouseEvent;

    /// `MouseEvent.clientX`（视口坐标）。
    #[wasm_bindgen(method, getter, js_name = "clientX")]
    pub fn client_x(this: &MouseEvent) -> f64;
    /// `MouseEvent.clientY`（视口坐标）。
    #[wasm_bindgen(method, getter, js_name = "clientY")]
    pub fn client_y(this: &MouseEvent) -> f64;
    /// `MouseEvent.button`：0 左键 / 1 中键 / 2 右键。
    #[wasm_bindgen(method, getter)]
    pub fn button(this: &MouseEvent) -> i16;

    /// `MouseEvent.offsetX`——**相对于事件目标（canvas）的坐标**。
    ///
    /// 为何用 `offset*` 而不用 `client*` 减 `getBoundingClientRect()`：
    /// canvas 没有 CSS 缩放（布局尺寸 = 属性尺寸），`offset*` 已经是
    /// canvas 内部的落点，**不受页面滚动与顶部偏移影响**，也少一次 DOM 调用。
    #[wasm_bindgen(method, getter, js_name = "offsetX")]
    pub fn offset_x(this: &MouseEvent) -> f64;
    /// `MouseEvent.offsetY`。
    #[wasm_bindgen(method, getter, js_name = "offsetY")]
    pub fn offset_y(this: &MouseEvent) -> f64;

    /// `MouseEvent.ctrlKey`。
    #[wasm_bindgen(method, getter, js_name = "ctrlKey")]
    pub fn ctrl_key(this: &MouseEvent) -> bool;
    /// `MouseEvent.shiftKey`。
    #[wasm_bindgen(method, getter, js_name = "shiftKey")]
    pub fn shift_key(this: &MouseEvent) -> bool;
    /// `MouseEvent.altKey`。
    #[wasm_bindgen(method, getter, js_name = "altKey")]
    pub fn alt_key(this: &MouseEvent) -> bool;
    /// `MouseEvent.metaKey`。
    #[wasm_bindgen(method, getter, js_name = "metaKey")]
    pub fn meta_key(this: &MouseEvent) -> bool;
}

/// 指针事件。
///
/// **`PointerEvent` 继承 `MouseEvent`**：坐标（`offsetX/offsetY`）与按键（`button`）
/// 直接从同一个 JS 对象取——`unchecked_ref` 成 `MouseEvent` 是**按结构取属性**，
/// 不需要在 JS 侧做 `instanceof` 转换。
#[wasm_bindgen]
extern "C" {
    /// 指针事件（`pointerdown` / `pointermove` / `pointerup` / `pointercancel`）。
    #[wasm_bindgen(js_name = "PointerEvent")]
    pub type PointerEvent;

    /// `PointerEvent.pointerId`：同一根手指/同一支笔在同一次按下到抬起之间保持不变。
    ///
    /// `setPointerCapture` / `releasePointerCapture` 要用它配对。
    #[wasm_bindgen(method, getter, js_name = "pointerId")]
    pub fn pointer_id(this: &PointerEvent) -> i32;

    /// `PointerEvent.pointerType`：`"mouse"` / `"touch"` / `"pen"`。
    #[wasm_bindgen(method, getter, js_name = "pointerType")]
    pub fn pointer_type(this: &PointerEvent) -> String;
}

/// 滚轮事件。
#[wasm_bindgen]
extern "C" {
    /// 滚轮事件。
    #[wasm_bindgen(js_name = "WheelEvent")]
    pub type WheelEvent;

    /// `WheelEvent.deltaY`（正 = 向下滚）。
    #[wasm_bindgen(method, getter, js_name = "deltaY")]
    pub fn delta_y(this: &WheelEvent) -> f64;
    /// `WheelEvent.deltaMode`：0 = 像素、1 = 行、2 = 页。
    ///
    /// **必须有它**：Firefox 的滚轮默认是**行模式**（`deltaY = ±3`、`deltaMode = 1`），
    /// 直接当像素用会让滚动慢约 40 倍（一格 3px，而 win32 一格是 120）。
    #[wasm_bindgen(method, getter, js_name = "deltaMode")]
    pub fn delta_mode(this: &WheelEvent) -> u32;
}

/// 事件监听。S2 接线用。
#[wasm_bindgen]
extern "C" {
    /// `EventTarget`：`addEventListener` 的宿主（canvas / window）。
    #[wasm_bindgen(js_name = "EventTarget")]
    pub type EventTarget;

    /// `addEventListener(type, listener)`——不带 options 的简写形式。
    #[wasm_bindgen(method, js_name = "addEventListener")]
    pub fn add_event_listener(this: &EventTarget, kind: &str, cb: &Closure<dyn FnMut(JsValue)>);

    /// `addEventListener(type, listener, options)`。
    ///
    /// 为何需要它：部分事件（尤其 `wheel`）在某些目标上默认**被动**，
    /// 被动监听器里调 `preventDefault()` 无效且控制台报警。
    /// 传 `{ passive: false }` 才能真正阻止页面滚动。
    #[wasm_bindgen(method, js_name = "addEventListener")]
    pub fn add_event_listener_with_options(
        this: &EventTarget,
        kind: &str,
        cb: &Closure<dyn FnMut(JsValue)>,
        options: &JsValue,
    );

    /// `removeEventListener(type, listener)`。
    ///
    /// ARIA 镜像容器在 runtime 销毁时必须显式摘掉委托 click 监听器：
    /// 只移除 DOM 节点并不会立即让 JS 侧释放回调闭包，旧闭包会继续持有动作队列。
    #[wasm_bindgen(method, js_name = "removeEventListener")]
    pub fn remove_event_listener(this: &EventTarget, kind: &str, cb: &Closure<dyn FnMut(JsValue)>);
}

/// DOM 事件基类（用来调 `preventDefault`）。
#[wasm_bindgen]
extern "C" {
    /// DOM 事件基类（用来调 `preventDefault`）。
    #[wasm_bindgen(js_name = "Event")]
    pub type Event;

    /// 阻止浏览器默认行为（页面滚动、Tab 跳焦等）。
    /// **`event.isComposing`**（`InputEvent` / `KeyboardEvent` 都有）。
    ///
    /// 用途：统一监听时判断「这次事件是不是输入法组字产生的」。
    /// **相信事件而不是我们自己的标志**：旧实现用 `Cell<bool>` 记录组字态，
    /// 但浏览器并不保证一定发 `compositionend`，标志一卡死就会把所有按键永久吞掉（"删不掉"）。
    #[wasm_bindgen(method, getter, structural, js_name = "isComposing")]
    pub fn is_composing(this: &Event) -> bool;

    /// `event.preventDefault()`。
    #[wasm_bindgen(method, js_name = "preventDefault")]
    pub fn prevent_default(this: &Event);

    /// `event.target`：委托 click 从真实命中的子节点向上找最近的 Y901 镜像节点。
    ///
    /// 返回 `JsValue` 而不是 `Element`：DOM 事件的 target 类型更宽，
    /// 调用方必须先用 `JsCast::dyn_ref` 确认它确实是元素，不能盲目当元素用。
    #[wasm_bindgen(method, getter, structural, js_name = "target")]
    pub fn target(this: &Event) -> JsValue;
}

/// `Uint8ClampedArray`——`ImageData` 的像素入参。
///
/// **手写而不用 `js_sys`**：`js-sys` 在离线环境解析不到，而我们只需要"建一个长度 + 整块写入"两个操作（见 `docs/WASM.md` D6）。
#[wasm_bindgen]
extern "C" {
    /// `Uint8ClampedArray`：`ImageData` 的像素入参。
    #[wasm_bindgen(js_name = "Uint8ClampedArray")]
    pub type Uint8ClampedArray;

    /// `new Uint8ClampedArray(length)`。
    #[wasm_bindgen(constructor)]
    pub fn new(length: u32) -> Uint8ClampedArray;

    /// `array.set(src, offset)`：整块写入像素。
    #[wasm_bindgen(method, js_name = "set")]
    pub fn set_from(this: &Uint8ClampedArray, src: &[u8], offset: u32);

}
/// `Document`——用来按 id 取 canvas（页面约定见 `docs/WASM.md` §3.2）。
#[wasm_bindgen]
extern "C" {
    /// `Document`：按 id 取 canvas、建元素。
    #[wasm_bindgen(js_name = "Document")]
    pub type Document;

    /// `document.fullscreenEnabled`：当前文档是否允许使用 Fullscreen API。
    ///
    /// 该值在 iframe / 权限策略下可能为 `false`；此时 `requestFullscreen`
    /// 必然失败，调用方应在发起请求前给出明确错误。
    #[wasm_bindgen(method, getter, js_name = "fullscreenEnabled")]
    pub fn fullscreen_enabled(this: &Document) -> bool;

    /// `document.fullscreenElement`：当前进入全屏的元素（没有则为 `null`/`undefined`）。
    #[wasm_bindgen(method, getter, js_name = "fullscreenElement")]
    pub fn fullscreen_element(this: &Document) -> Option<Element>;

    /// `document.getElementById(id)`。
    #[wasm_bindgen(method, js_name = "getElementById")]
    pub fn get_element_by_id(this: &Document, id: &str) -> Option<Element>;

    /// `document.body`。
    #[wasm_bindgen(method, getter)]
    pub fn body(this: &Document) -> Option<Element>;

    /// `document.createElement(tag)`。
    #[wasm_bindgen(method, js_name = "createElement")]
    pub fn create_element(this: &Document, tag: &str) -> Element;

    /// `document.createRange()`。
    #[wasm_bindgen(method, js_name = "createRange")]
    pub fn create_range(this: &Document) -> Range;

    /// `document.getSelection()`：可编辑镜像的当前选区。
    #[wasm_bindgen(method, js_name = "getSelection")]
    pub fn get_selection(this: &Document) -> Option<Selection>;

    /// `document.activeElement`——**调试用**：确认焦点到底在谁身上。
    #[wasm_bindgen(method, getter, js_name = "activeElement")]
    pub fn active_element(this: &Document) -> Option<Element>;

    /// `document.hidden`：页面是否处于后台标签页/最小化窗口。
    ///
    /// 与 window `focus`/`blur` 是两条独立轴：标签页切到后台通常两者都会变，
    /// 但页面隐藏也可能发生在 window 尚未失焦的浏览器实现里。
    #[wasm_bindgen(method, getter)]
    pub fn hidden(this: &Document) -> bool;

    /// `document.hasFocus()`：页面当前是否持有键盘焦点。
    ///
    /// 用于给 Web 后端的 active 生命周期轴种入真实初始值：后台标签页 /
    /// 未获焦 iframe 加载后不应假装已经激活。
    #[wasm_bindgen(method, js_name = "hasFocus")]
    pub fn has_focus(this: &Document) -> bool;

    /// `document.execCommand(command)`：**同步**的旧式命令入口。
    ///
    /// 为什么还需要这个已废弃的 API：它是浏览器里**唯一**能在"没有用户手势、
    /// 也没有 Promise 权限"时写系统剪贴板的同步路径（`navigator.clipboard.writeText`
    /// 返回 Promise，而框架的 `Clipboard` trait 是同步的）。
    /// 目前 Chrome / Firefox / Safari 都还支持 `"copy"`；返回 `false` 表示没执行成功，
    /// 调用方应回退到 `writeText`。
    #[wasm_bindgen(method, js_name = "execCommand")]
    pub fn exec_command(this: &Document, command: &str) -> bool;

    /// `document.exitFullscreen()`：退出当前元素的全屏。
    ///
    /// 返回 Promise；浏览器拒绝时由调用方附加的 `catch` 处理，不能留下
    /// unhandled rejection。
    #[wasm_bindgen(method, catch, js_name = "exitFullscreen")]
    pub fn exit_fullscreen(this: &Document) -> Result<Promise, JsValue>;
}

/// 浏览器原生 `Promise`。
///
/// 只用来给 Fullscreen API 的异步拒绝挂 `catch`；框架的同步
/// `WindowBackend::set_fullscreen` 不能阻塞等待 Promise。
#[wasm_bindgen]
extern "C" {
    /// 原生 `Promise` 类型。
    #[wasm_bindgen(js_name = "Promise")]
    pub type Promise;

    /// `promise.catch(onRejected)`。
    ///
    /// 回调用 `Closure::once_into_js` 创建，所有权交给 JS，避免每帧泄漏
    /// Rust `Closure`，也避免浏览器把拒绝报告成未处理 Promise。
    #[wasm_bindgen(method, js_name = "catch")]
    pub fn catch(this: &Promise, on_rejected: &JsValue) -> Promise;
}

/// DOM `Element`（取到后用 `unchecked_into` 转成 `HtmlCanvasElement`）。
#[wasm_bindgen]
extern "C" {
    /// DOM `Element`（可用 `unchecked_into` 转成具体类型）。
    #[wasm_bindgen(js_name = "Element")]
    pub type Element;

    /// `element.setAttribute(name, value)`。
    #[wasm_bindgen(method, js_name = "setAttribute")]
    pub fn set_attribute(this: &Element, name: &str, value: &str);

    /// `element.style`（`CSSStyleDeclaration`）。
    ///
    /// 隐藏 IME 代理的初始 `style` 属性只设置一次；之后移动候选锚点必须
    /// 用 `style.setProperty("left"/"top", ...)` 逐项更新，不能整条覆盖
    /// `style` 属性，否则会丢掉透明度、尺寸等既有声明。
    #[wasm_bindgen(method, getter, structural, js_name = "style")]
    pub fn style(this: &Element) -> CssStyleDeclaration;

    /// `element.getAttribute(name)`。
    ///
    /// ARIA 委托 click 用它读取 `data-y901-id`；缺失时浏览器返回 `null`，
    /// 这里映射成 `None`。
    #[wasm_bindgen(method, js_name = "getAttribute")]
    pub fn get_attribute(this: &Element, name: &str) -> Option<String>;

    /// `element.closest(selector)`：从命中节点向上找最近的匹配祖先。
    ///
    /// 监听器挂在不会随语义树重建而替换的 ARIA 容器上，`event.target`
    /// 可能是某个镜像节点内部的文本节点/子元素，因此不能只看 target 本身。
    #[wasm_bindgen(method, js_name = "closest")]
    pub fn closest(this: &Element, selector: &str) -> Option<Element>;

    /// `element.removeAttribute(name)`。
    ///
    /// 焦点代理在“没有聚焦控件”时必须**删掉**旧属性，而不是写成空串：
    /// 空的 `aria-label` 仍可能占用属性位并触发无谓的无障碍树更新。
    #[wasm_bindgen(method, js_name = "removeAttribute")]
    pub fn remove_attribute(this: &Element, name: &str);

    /// `parent.appendChild(child)`。
    ///
    /// 用 `structural`：参数声明为 `&Element`，但实际传的是 `HtmlInputElement`；
    /// 不加 `structural` 的话 wasm-bindgen 会在 JS 侧做 `instanceof Element` 检查。
    #[wasm_bindgen(method, structural, js_name = "appendChild")]
    pub fn append_child(this: &Element, child: &Element) -> Element;

    /// `parent.insertBefore(child, reference)`：ARIA reconcile 只移动真正错位的节点。
    #[wasm_bindgen(method, structural, js_name = "insertBefore")]
    pub fn insert_before(this: &Element, child: &Element, reference: &Element) -> Element;

    /// `element.remove()`——从它的父节点上摘掉。
    ///
    /// 用作 `dispose()`：隐藏 `input` 是我们机动插进 `body` 的，
    /// 不清理就会在页面上积累（热重启多次就堆多个）。
    #[wasm_bindgen(method, structural, js_name = "remove")]
    pub fn remove(this: &Element);

    /// `element.tagName`（大写，如 `"CANVAS"` / `"INPUT"`）。
    #[wasm_bindgen(method, getter, js_name = "tagName")]
    pub fn tag_name(this: &Element) -> String;

    /// `element.parentElement`。
    ///
    /// 同 id 的 IME 节点被外部删除/搬走后，需要判断缓存节点是否仍在
    /// `body`；live region 也必须校验是否仍直接挂在实例 container 下。
    #[wasm_bindgen(method, getter, js_name = "parentElement")]
    pub fn parent_element(this: &Element) -> Option<Element>;

    /// `element.firstElementChild`：ARIA reconcile 直接从元素子节点开始。
    ///
    /// 不用 `textContent = ""` 的原因：那会把整棵子树 detach 后再重建，
    /// 节点身份虽然能复用，但无障碍树仍会经历一次无谓的整层消失。
    #[wasm_bindgen(method, getter, js_name = "firstElementChild")]
    pub fn first_element_child(this: &Element) -> Option<Element>;

    /// `element.firstChild`：可编辑镜像写入纯文本后取得唯一文本节点端点。
    #[wasm_bindgen(method, getter, js_name = "firstChild")]
    pub fn first_child(this: &Element) -> Option<Node>;

    /// `element.contains(node)`：确认 DOM Selection 端点仍在本镜像节点内。
    #[wasm_bindgen(method, js_name = "contains")]
    pub fn contains(this: &Element, other: &Node) -> bool;

    /// `element.nextElementSibling`：与 `firstElementChild` 配合枚举直接子元素。
    #[wasm_bindgen(method, getter, js_name = "nextElementSibling")]
    pub fn next_element_sibling(this: &Element) -> Option<Element>;

    /// `element.isConnected`：节点是否仍挂在当前 document 上。
    ///
    /// 外部脚本可以整体删除 ARIA 容器或 IME 承接节点。只比较缓存句柄是不够的：
    /// 节点仍可能被 detach 却继续接收写入；拓扑恢复前必须先看这一位。
    #[wasm_bindgen(method, getter, js_name = "isConnected")]
    pub fn is_connected(this: &Element) -> bool;

    /// `element.hasChildNodes()`：语义内容层是否仍有镜像节点。
    ///
    /// 指纹相同只能证明语义没变，不能证明外部没有清空内容层。为空时下一帧必须
    /// 强制重建；否则读屏器会一直看到空容器。
    #[wasm_bindgen(method, js_name = "hasChildNodes")]
    pub fn has_child_nodes(this: &Element) -> bool;

    /// `element.querySelectorAll(selector)`：只读统计镜像节点数量。
    ///
    /// reconcile 复用节点后，同指纹帧不需要遍历整棵 JS 子树；查询一次节点数
    /// 即可发现“外部删掉了某一个镜像节点但内容层仍非空”的损坏。
    #[wasm_bindgen(method, js_name = "querySelectorAll")]
    pub fn query_selector_all(this: &Element, selector: &str) -> NodeList;

    /// `element.textContent = value`。
    ///
    /// 用 `structural`：ARIA 镜像容器是 `Element`，删子节点最省事的方式是清空文本内容
    /// （会把所有子元素一起移除）。这里只用于"清空"，不做富文本。
    #[wasm_bindgen(method, structural, js_name = "textContent", setter)]
    pub fn set_text_content(this: &Element, value: &str);

    /// `element.textContent`：读取 live region 当前文本。
    ///
    /// 语义指纹不变时仍要校验公告 DOM 是否被外部清空；文本相同就不写，
    /// 避免正常重复帧触发无谓的 `aria-live` 播报。
    #[wasm_bindgen(method, getter, js_name = "textContent")]
    pub fn text_content(this: &Element) -> Option<String>;

    /// `element.id`。
    #[wasm_bindgen(method, getter)]
    pub fn id(this: &Element) -> String;

    /// `element.focus()`：把键盘焦点还给这个元素。
    ///
    /// 剪贴板复制会临时把焦点移到屏幕外元素；结束后必须把焦点还给复制前的
    /// `activeElement`，否则隐藏 IME input 会失焦，后续字符输入与粘贴都会失效。
    #[wasm_bindgen(method)]
    pub fn focus(this: &Element);

    /// `a.isSameNode(b)`：判断两个 DOM 节点是否是同一个对象。
    ///
    /// 不能只比较 `tagName`：页面里可能有多个 `<canvas>`，焦点归属判断必须
    /// 精确到 Y901 自己的画布。
    #[wasm_bindgen(method, structural, js_name = "isSameNode")]
    pub fn is_same_node(this: &Element, other: &Element) -> bool;
}

/// 浏览器原生 `NodeList`（只读取长度，不把静态列表长期持有）。
#[wasm_bindgen]
extern "C" {
    /// `NodeList`。
    #[wasm_bindgen(js_name = "NodeList")]
    pub type NodeList;

    /// `nodeList.length`。
    #[wasm_bindgen(method, getter)]
    pub fn length(this: &NodeList) -> u32;
}

/// `HTMLInputElement`——**隐藏的 IME 承接元素**。
///
/// 为何要它：浏览器的输入法（拼音）只作用在**可编辑元素**上。canvas
/// 收不到 `composition*` 事件，所以在页面里放一个 1px、透明的 input，把它设为焦点，
/// 拼音组字就发到它身上，我们再转成 `RawEvent::Ime`。
#[wasm_bindgen]
extern "C" {
    /// `HTMLInputElement`：承接输入法组字的隐藏元素。
    #[wasm_bindgen(js_name = "HTMLInputElement")]
    pub type HtmlInputElement;

    /// `input.value`。
    #[wasm_bindgen(method, getter)]
    pub fn value(this: &HtmlInputElement) -> String;

    /// `input.value = v`。
    #[wasm_bindgen(method, setter)]
    pub fn set_value(this: &HtmlInputElement, v: &str);

    /// `input.selectionStart`（UTF-16 码元偏移；不可选元素可能为 null）。
    #[wasm_bindgen(method, getter, js_name = "selectionStart")]
    pub fn selection_start(this: &HtmlInputElement) -> Option<u32>;

    /// `input.selectionEnd`（UTF-16 码元偏移；不可选元素可能为 null）。
    #[wasm_bindgen(method, getter, js_name = "selectionEnd")]
    pub fn selection_end(this: &HtmlInputElement) -> Option<u32>;

    /// `input.selectionDirection`：`none` / `forward` / `backward`。
    #[wasm_bindgen(method, getter, js_name = "selectionDirection")]
    pub fn selection_direction(this: &HtmlInputElement) -> String;

    /// `input.setSelectionRange(start, end, direction)`。
    #[wasm_bindgen(method, js_name = "setSelectionRange")]
    pub fn set_selection_range(this: &HtmlInputElement, start: u32, end: u32, direction: &str);

    /// `input.type = v`。
    ///
    /// 敏感控件聚焦时把 IME 桥切成 `password`：组字串仍由浏览器放在 value 里
    /// （页面脚本可读，这是密码输入框的既有语义），但**无障碍树不再暴露原文**。
    /// 非敏感焦点恢复 `text`，否则部分输入法不会启动候选窗。
    #[wasm_bindgen(method, setter, js_name = "type")]
    pub fn set_type(this: &HtmlInputElement, v: &str);

    /// `input.focus()`——**唤醒输入法的关键一步**。
    #[wasm_bindgen(method)]
    pub fn focus(this: &HtmlInputElement);

    /// `input.select()`：选中全部内容。
    ///
    /// 用途：`execCommand("copy")` 复制的是**当前选区**，所以写系统剪贴板的同步路径
    /// 必须是"建临时 input → 填值 → select() → execCommand("copy") → 移除"。
    #[wasm_bindgen(method)]
    pub fn select(this: &HtmlInputElement);
}

/// `HTMLTextAreaElement`——同步写系统剪贴板时的临时多行容器。
///
/// 为什么不用 `<input>`：`input` 的 value 清洗会去掉换行，复制 `TextArea`
/// 的多行文本时会变成一行。`textarea` 保留换行，同时仍支持 `focus/select`。
#[wasm_bindgen]
extern "C" {
    /// `HTMLTextAreaElement`：临时承接待复制文本。
    #[wasm_bindgen(js_name = "HTMLTextAreaElement")]
    pub type HtmlTextAreaElement;

    /// `textarea.value`。
    #[wasm_bindgen(method, getter)]
    pub fn value(this: &HtmlTextAreaElement) -> String;

    /// `textarea.value = v`。
    #[wasm_bindgen(method, setter)]
    pub fn set_value(this: &HtmlTextAreaElement, v: &str);

    /// `textarea.selectionStart`（UTF-16 码元偏移）。
    #[wasm_bindgen(method, getter, js_name = "selectionStart")]
    pub fn selection_start(this: &HtmlTextAreaElement) -> Option<u32>;

    /// `textarea.selectionEnd`（UTF-16 码元偏移）。
    #[wasm_bindgen(method, getter, js_name = "selectionEnd")]
    pub fn selection_end(this: &HtmlTextAreaElement) -> Option<u32>;

    /// `textarea.selectionDirection`：`none` / `forward` / `backward`。
    #[wasm_bindgen(method, getter, js_name = "selectionDirection")]
    pub fn selection_direction(this: &HtmlTextAreaElement) -> String;

    /// `textarea.setSelectionRange(start, end, direction)`。
    #[wasm_bindgen(method, js_name = "setSelectionRange")]
    pub fn set_selection_range(this: &HtmlTextAreaElement, start: u32, end: u32, direction: &str);

    /// `textarea.focus()`。
    #[wasm_bindgen(method)]
    pub fn focus(this: &HtmlTextAreaElement);

    /// `textarea.select()`：选中全部内容供 `execCommand("copy")` 复制。
    #[wasm_bindgen(method)]
    pub fn select(this: &HtmlTextAreaElement);
}

/// `CompositionEvent`：输入法组字事件。
#[wasm_bindgen]
extern "C" {
    /// `CompositionEvent`：输入法组字事件。
    #[wasm_bindgen(js_name = "CompositionEvent")]
    pub type CompositionEvent;

    /// `event.data`：当前组字串（`compositionend` 时是最终提交串）。
    #[wasm_bindgen(method, getter)]
    pub fn data(this: &CompositionEvent) -> String;
}

/// 取全局 `window`（调用方便用）。
pub fn global_window() -> Option<Window> {
    // thread_local_v2 的访问器把 `&Window` 交给回调；拷一份 `JsValue` 再转回 `Window`。
    GLOBAL_WINDOW.with(|w| {
        let js: wasm_bindgen::JsValue = wasm_bindgen::JsValue::from(w);
        Some(<Window as wasm_bindgen::JsCast>::unchecked_from_js(js))
    })
}

/// 剪贴板事件（`copy` / `cut` / `paste`）。
///
/// **为什么走事件而不是 `navigator.clipboard.readText()`**：读写 Promise 都需要
/// 安全上下文与用户手势，而框架的 `Clipboard` trait 是同步的。`paste` 事件
/// 自带 `clipboardData`，是**同步**拿到外部内容的唯一可靠入口。
#[wasm_bindgen]
extern "C" {
    /// 剪贴板事件。
    #[wasm_bindgen(js_name = "ClipboardEvent")]
    pub type ClipboardEvent;

    /// `event.clipboardData`（某些浏览器在合成事件里给 `undefined`）。
    #[wasm_bindgen(method, getter, js_name = "clipboardData")]
    pub fn clipboard_data(this: &ClipboardEvent) -> Option<DataTransfer>;
}

/// `DataTransfer`：剪贴板与拖放的载荷容器。
#[wasm_bindgen]
extern "C" {
    /// `DataTransfer`。
    #[wasm_bindgen(js_name = "DataTransfer")]
    pub type DataTransfer;

    /// `dataTransfer.getData("text/plain")`：读纯文本。
    #[wasm_bindgen(method, js_name = "getData")]
    pub fn get_data(this: &DataTransfer, format: &str) -> String;

    /// `dataTransfer.setData("text/plain", value)`：写纯文本（同步路径用）。
    #[wasm_bindgen(method, js_name = "setData")]
    pub fn set_data(this: &DataTransfer, format: &str, value: &str);

    /// `dataTransfer.files`：拖入的文件列表（文本拖放时为空）。
    #[wasm_bindgen(method, getter, js_name = "files")]
    pub fn files(this: &DataTransfer) -> Option<FileList>;
}

/// `DragEvent`：DOM 拖放事件。
///
/// 它继承 `MouseEvent`，坐标仍从 `offsetX/offsetY` 取；这里只补
/// `dataTransfer`。
#[wasm_bindgen]
extern "C" {
    /// `DragEvent`。
    #[wasm_bindgen(js_name = "DragEvent")]
    pub type DragEvent;

    /// `event.dataTransfer`。
    #[wasm_bindgen(method, getter, js_name = "dataTransfer")]
    pub fn data_transfer(this: &DragEvent) -> Option<DataTransfer>;
}

/// `FileList`：`DataTransfer.files` 的只读列表。
#[wasm_bindgen]
extern "C" {
    /// `FileList`。
    #[wasm_bindgen(js_name = "FileList")]
    pub type FileList;

    /// 文件数量。
    #[wasm_bindgen(method, getter)]
    pub fn length(this: &FileList) -> u32;

    /// `list.item(index)`。
    #[wasm_bindgen(method, js_name = "item")]
    pub fn item(this: &FileList, index: u32) -> Option<File>;
}

/// `File`：浏览器提供的文件元数据（**没有路径**）。
#[wasm_bindgen]
extern "C" {
    /// `File`。
    #[wasm_bindgen(js_name = "File")]
    pub type File;

    /// 文件名。
    #[wasm_bindgen(method, getter, js_name = "name")]
    pub fn name(this: &File) -> String;

    /// 字节数。
    #[wasm_bindgen(method, getter, js_name = "size")]
    pub fn size(this: &File) -> f64;

    /// MIME 类型（未知时通常是空串）。
    #[wasm_bindgen(method, getter, js_name = "type")]
    pub fn mime_type(this: &File) -> String;
}

/// `navigator` / `navigator.clipboard`（异步标准 API，仅安全上下文存在）。
#[wasm_bindgen]
extern "C" {
    /// `navigator` 对象。
    #[wasm_bindgen(js_name = "Navigator")]
    pub type Navigator;

    /// `navigator.clipboard`（非安全上下文下是 `undefined`，因此是 `Option`）。
    #[wasm_bindgen(method, getter, structural)]
    pub fn clipboard(this: &Navigator) -> Option<AsyncClipboard>;

    /// `navigator.userActivation`（现代浏览器提供；旧浏览器为 `undefined`）。
    #[wasm_bindgen(method, getter, structural, js_name = "userActivation")]
    pub fn user_activation(this: &Navigator) -> Option<UserActivation>;

    /// `UserActivation`：浏览器用户激活状态。
    #[wasm_bindgen(js_name = "UserActivation")]
    pub type UserActivation;

    /// `navigator.userActivation.isActive`：当前是否仍处于瞬时用户激活窗口。
    #[wasm_bindgen(method, getter, js_name = "isActive")]
    pub fn is_active(this: &UserActivation) -> bool;

    /// `Clipboard`（异步剪贴板）。
    #[wasm_bindgen(js_name = "Clipboard")]
    pub type AsyncClipboard;

    /// `clipboard.writeText(text)`：返回 Promise。
    ///
    /// 返回 Promise 而不是 `JsValue`，这样调用方可以复用 [`Promise::catch`]
    /// 接住权限拒绝；只 catch 同步抛错会留下一个未处理的 Promise 拒绝。
    #[wasm_bindgen(method, catch, js_name = "writeText")]
    pub fn write_text(this: &AsyncClipboard, text: &str) -> Result<Promise, JsValue>;

    /// 全局 `navigator` 对象（`thread_local_v2`，与 `GLOBAL_WINDOW` 同一写法）。
    #[wasm_bindgen(thread_local_v2, js_name = "navigator")]
    static NAVIGATOR: Navigator;
}

/// 取 `navigator.clipboard`（不可用时返回 `None`，不 panic）。
pub fn navigator_clipboard() -> Option<AsyncClipboard> {
    NAVIGATOR.with(|n| n.clipboard())
}

/// 当前浏览器是否仍有用户手势激活。
///
/// `None` = 浏览器没有 `navigator.userActivation`（旧浏览器）。调用方应
/// 继续尝试 Fullscreen API，而不是把“无法判断”误判成“没有手势”。
pub fn user_activation_is_active() -> Option<bool> {
    NAVIGATOR.with(|n| n.user_activation().map(|activation| activation.is_active()))
}

/// DOM `Node`：`Selection` / `Range` 的端点既可能是元素，也可能是文本节点。
///
/// 这里只暴露实验性可编辑镜像需要的端点身份，不引入 web-sys / js-sys。
#[wasm_bindgen]
extern "C" {
    /// DOM `Node`。
    #[wasm_bindgen(js_name = "Node")]
    pub type Node;

    /// `node.nodeType`：`3` 表示文本节点。
    #[wasm_bindgen(method, getter, js_name = "nodeType")]
    pub fn node_type(this: &Node) -> u16;

    /// `node.nextSibling`：校验可编辑镜像是否只剩一个文本节点。
    #[wasm_bindgen(method, getter, js_name = "nextSibling")]
    pub fn next_sibling(this: &Node) -> Option<Node>;

    /// `node.remove()`：清掉容器/非叶语义节点里的页面注入文本。
    ///
    /// 真实 DOM 节点（Element / Text / Comment）都实现了 `ChildNode.remove()`；
    /// 这里按结构调用，不引入 web-sys。
    #[wasm_bindgen(method, js_name = "remove")]
    pub fn remove(this: &Node);
}

/// DOM `Range`：从可编辑元素起点到选区端点求扁平文本长度。
#[wasm_bindgen]
extern "C" {
    /// DOM `Range`。
    #[wasm_bindgen(js_name = "Range")]
    pub type Range;

    /// `range.selectNodeContents(node)`。
    #[wasm_bindgen(method, js_name = "selectNodeContents")]
    pub fn select_node_contents(this: &Range, node: &Node);

    /// `range.setStart(node, offset)`。
    #[wasm_bindgen(method, js_name = "setStart")]
    pub fn set_start(this: &Range, node: &Node, offset: u32);

    /// `range.setEnd(node, offset)`。
    #[wasm_bindgen(method, js_name = "setEnd")]
    pub fn set_end(this: &Range, node: &Node, offset: u32);

    /// `range.toString()`：Range 内扁平文本，UTF-16 长度用于选区映射。
    #[wasm_bindgen(method, js_name = "toString")]
    pub fn stringify(this: &Range) -> String;
}

/// DOM `Selection`：`contenteditable` 的唯一选区来源。
#[wasm_bindgen]
extern "C" {
    /// DOM `Selection`。
    #[wasm_bindgen(js_name = "Selection")]
    pub type Selection;

    /// `selection.anchorNode`。
    #[wasm_bindgen(method, getter, js_name = "anchorNode")]
    pub fn anchor_node(this: &Selection) -> Option<Node>;

    /// `selection.anchorOffset`（UTF-16 码元偏移）。
    #[wasm_bindgen(method, getter, js_name = "anchorOffset")]
    pub fn anchor_offset(this: &Selection) -> u32;

    /// `selection.focusNode`。
    #[wasm_bindgen(method, getter, js_name = "focusNode")]
    pub fn focus_node(this: &Selection) -> Option<Node>;

    /// `selection.focusOffset`（UTF-16 码元偏移）。
    #[wasm_bindgen(method, getter, js_name = "focusOffset")]
    pub fn focus_offset(this: &Selection) -> u32;

    /// `selection.setBaseAndExtent(anchorNode, anchorOffset, focusNode, focusOffset)`。
    ///
    /// 一次调用同时设置锚点、活动端与方向，避免 `collapse + extend` 产生中间帧。
    #[wasm_bindgen(method, js_name = "setBaseAndExtent")]
    pub fn set_base_and_extent(
        this: &Selection,
        anchor: &Node,
        anchor_offset: u32,
        focus: &Node,
        focus_offset: u32,
    );
}

/// `InputEvent`：实验性可编辑镜像的纯文本闸门。
#[wasm_bindgen]
extern "C" {
    /// DOM `InputEvent`。
    #[wasm_bindgen(js_name = "InputEvent")]
    pub type InputEvent;

    /// `event.inputType`。
    #[wasm_bindgen(method, getter, js_name = "inputType")]
    pub fn input_type(this: &InputEvent) -> String;

    /// `event.data`（部分 inputType 为 null）。
    #[wasm_bindgen(method, getter)]
    pub fn data(this: &InputEvent) -> Option<String>;
}

/// `console.log`。
#[wasm_bindgen]
extern "C" {
    /// `console.log`。
    #[wasm_bindgen(js_name = "console.log")]
    pub fn console_log(s: &str);
}

/// `Date.now()`——毫秒时间戳。
///
/// 用途：区分"输入法提交后紧跟的幻影 keydown"与"真实按键"。
/// 为何用这个而不用 `performance.now()`：两者都行，`Date.now` 更普通，
/// 且不需要 `performance` 对象。
#[wasm_bindgen]
extern "C" {
    /// `Date.now()`：毫秒时间戳。
    #[wasm_bindgen(js_namespace = Date, js_name = now)]
    pub fn date_now() -> f64;
}

/// 微型内联 JS 辅助：MutationObserver 需要对象选项，而本仓库刻意不依赖 js-sys。
///
/// 这些函数只做 DOM 适配，不承载业务逻辑：
/// - 观察 ARIA 语义内容层的任何外部增删、属性/文本改动；
/// - 断开观察以便框架自身写入不产生回声；
/// - 清理外部注入的 `aria-*` / `data-y901-*` 属性。
#[wasm_bindgen(inline_js = r#"
export function y901_observe_aria_content(node, callback) {
  const observer = new MutationObserver(() => callback());
  observer.observe(node, {
    subtree: true,
    childList: true,
    attributes: true,
    characterData: true,
  });
  return observer;
}

export function y901_reobserve_aria_content(observer, node) {
  observer.observe(node, {
    subtree: true,
    childList: true,
    attributes: true,
    characterData: true,
  });
}

export function y901_disconnect_aria_observer(observer) {
  observer.disconnect();
}

export function y901_scrub_mirror_attrs(node, allowed) {
  const keep = new Set(allowed ? allowed.split(" ") : []);
  for (const name of node.getAttributeNames()) {
    if (
      (name.startsWith("aria-") || name.startsWith("data-y901-")) &&
      !keep.has(name)
    ) {
      node.removeAttribute(name);
    }
  }
}
"#)]
extern "C" {
    /// 在语义内容层上安装 MutationObserver；回调只置一个 Rust `Cell<bool>`。
    pub fn y901_observe_aria_content(node: &Element, callback: &Closure<dyn FnMut()>) -> JsValue;

    /// 断开后重新观察同一个内容层。
    pub fn y901_reobserve_aria_content(observer: &JsValue, node: &Element);

    /// `observer.disconnect()`；同时丢弃尚未投递的自身写回记录。
    pub fn y901_disconnect_aria_observer(observer: &JsValue);

    /// 删除不在 `allowed`（空格分隔）中的 `aria-*` / `data-y901-*` 属性。
    pub fn y901_scrub_mirror_attrs(node: &Element, allowed: &str);
}
