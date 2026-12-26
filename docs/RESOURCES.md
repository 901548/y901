# 资源管理（RESOURCES）

本文说明 Y901 当前的图片/纹理、PNG 解码、字体 bytes、WASM 显式字体注册、
内存与引用计数、资源生命周期和安全边界。当前没有完整的资源打包/热更新系统，
应用仍需负责资源来源、缓存策略、权限和生命周期。

> 事实口径：工作区 `0.16.0` 已发布到 crates.io（上一版 `0.15.0`）。默认 feature 为空，`shaping` 等能力需要显式开启；
> `y901::app` 是实验性 v1，不承诺 1.0 稳定。

相关文档：[RENDERER.md](RENDERER.md)、[WASM.md](WASM.md)、
[ZERO_C_PROOF.md](ZERO_C_PROOF.md)、[TEXT_PIPELINE.md](TEXT_PIPELINE.md)、
[PLATFORMS.md](PLATFORMS.md)。

## 1. 图片与纹理资源模型

### 1.1 `TextureId`、`ImageFit`、`ImageStyle`

纹理与图片绘制参数定义在 `crates/y901-ui/src/image.rs`：

- `TextureId(pub u64)`：后端分配的运行时纹理句柄；
  `TextureId::INVALID`（0）表示未上传或上传失败，`is_valid()` 判断句柄是否有效。
  `TextureId` 是当前后端生命周期内的不透明句柄，不应作为跨进程、跨设备或
  跨会话的持久资源 ID。
- `ImageFit::{Fill, Contain, Cover, None}`：默认 `Fill`（拉伸填满）；
  `Contain` 保持比例完整可见；`Cover` 保持比例并居中裁剪源图；
  `None` 按原始像素 1:1 居中并在超出目标时双向裁剪。
- `ImageStyle { fit, tint, clip }`：`tint` 为可选着色，`clip` 为目标区域
  额外裁剪；`ImageStyle::layout(target, src_w, src_h) -> (dst, src)` 是纯函数，
  返回目标子矩形与对应源图子矩形，后端无需各自重复推导 fit 语义。

### 1.2 `Image` 控件

`Image` 位于 `crates/y901-widgets/src/image.rs`。它持有一张 RGBA8 位图或
一个已存在的 `TextureId`，首次渲染时惰性上传纹理。

资源上限：

- `MAX_IMAGE_SIDE = 16_384` 像素；
- `MAX_IMAGE_BYTES = 128 MiB`（按 `w * h * 4` 计算总字节数）；
- 尺寸为 0、单边超限、总字节超限或乘法溢出均视为不支持的尺寸。

构造入口：

- `Image::from_rgba(id, w, h, rgba)`：非严格入口。非法尺寸会打印错误并返回
  透明 1×1 占位图，不 panic；字节数不足会用透明补齐到 `w*h*4`。
- `Image::try_from_rgba(id, w, h, rgba) -> Result<Image, String>`：严格入口；
  尺寸超限、乘法溢出或字节不足都返回可读错误。
- `Image::from_png(id, bytes) -> Result<Image, String>`：使用纯 Rust `png` crate
  和 `Cursor` 解码 PNG，不引入 C 解码器。读取/解码失败或
  `output_buffer_size()` 为 `None` 时返回 `Err`。当前实际转换只接受
  `png::ColorType::Rgba` 和 `ColorType::Rgb`；其他颜色类型返回“不支持”错误。
  解码后通过 `from_rgba` 构造，因此超大尺寸会落入占位图路径而不是 panic；
  需要严格拒绝时调用方应先检查/使用自己的尺寸校验。
- `Image::from_texture(id, texture, width, height)`：收养一个已存在的纹理，
  不需要自己的 RGBA 位图；控件不拥有纹理身份，首次渲染时 `retain_texture`
  一次，卸载时 `release_textures`/`release_texture` 一次，多个 `Image` 可以
  共享同一张纹理，最后一个引用释放时才销毁。

其他公开入口包括 `label`（无障碍名称，空表示不提供）、`fit`、`tint`、
`with_style`、`image_size`、`flex_item`；`adopt_texture_for_test` 是
`#[doc(hidden)]` 测试入口。

### 1.3 上传、引用计数与释放

- `RenderCtx::upload_texture` 默认返回 `TextureId::INVALID`；
  `draw_image`/`retain_texture`/`release_texture` 默认 no-op。不支持纹理的
  测试 mock/后端因此会安静地不绘制图片，而不是 panic。
- 首次 `Image::render` 发现尚无纹理时会调用 `ctx.upload_texture`；
  返回无效句柄时静默跳过绘制。RGBA `Vec` 仍保留在 `Image` 中直到控件 drop，
  上传成功后不会自动清空，以便支持后续上传/重试路径。
- `Image::release_textures` 把有效 `TextureId` 交给 `UiTree` 的释放列表；
  树在下一帧渲染/帧边界统一调用 `RenderCtx::release_texture`。
  `remove_node`、`replace_root` 等卸载路径会递归执行 `release_textures`
  与 `on_unmount`。
- 后端引用计数由后端实现：
  - `SoftBackend` 维护纹理表和 `u32` 引用计数，提供 `texture_count()`、
    `texture_refcount(id)`；成功上传时复制所需字节并将引用计数置为 1，
    `retain`/`release` 采用饱和计数，归零时释放纹理和相关 mip。
  - GPU 场景（`GpuScene`）的纹理项保存 `Arc<[u8]>` 和引用计数，使用
    pending upload/release 队列；`request_image_reupload_all` 用于设备/上下文
    恢复后重新上传，已保留的 RGBA 数据是重传来源。
  - 各后端会拒绝零尺寸、乘法溢出或字节不足的上传并返回无效句柄；
    具体帧上传/释放统计见 [RENDERER.md](RENDERER.md)。
- `UiTree` 自己不会为图片创建独立的长期资源管理器：释放时机取决于控件卸载、
  树重建和后端引用计数；手动持有后端纹理句柄的调用方仍需匹配自己的
  retain/release 生命周期。

## 2. PNG 与其他图像格式

- PNG 解码使用纯 Rust `png`（0.18）实现，符合项目的零 C 依赖约束，
  参见 [ZERO_C_PROOF.md](ZERO_C_PROOF.md)。
- `from_png` 当前只把 RGBA/RGB PNG 转成 RGBA8；灰度、调色板、16 位等颜色类型
  目前返回错误（源码注释虽提到统一转换，但实际 match 只实现了 Rgba/Rgb，
  使用时应以实际行为为准）。
- 没有公开的 JPEG/WebP/GIF/SVG 解码器，也没有 APNG/逐帧动画接口；
  应用需先自行解码成 RGBA8，再调用 `from_rgba`/`try_from_rgba` 或创建纹理。
- `Image` 没有内置图片下载、缓存淘汰或跨控件共享 RGBA 缓存；共享应通过
  `TextureId` + `from_texture` 完成，而不是重复上传同一图片。

## 3. 字体资源与生命周期

字体资源基础设施位于 `crates/y901-render/src/backend_font.rs`、
`crates/y901-render/src/font_engine/` 等模块，属于内部/后端接口。

### 3.1 `FontResourceSnapshot` 与 `FontResourceId`

- `FontResourceSnapshot` 表示一份不可变的字体字节快照，内部以
  `Arc<[u8]>` 共享，可保存完整 TTC/OTC collection。
- `clone()` 共享同一个 `FontResourceId` 与 bytes；独立 `from_bytes` /
  `from_shared_bytes` 会分配新的资源身份。相同 bytes、路径或指针不会自动
  在通用 API 层合并身份。
- native 平台使用进程级 checked atomic 分配器；空间耗尽返回
  `FontContextError::ResourceIdExhausted`，不回绕。WASM 当前使用线程局部
  分配器，其 `FontResourceId` 只在当前执行上下文内有效，不能跨 Worker
  当作全局资源 ID 使用。
- 资源 bytes 变化或重新加载必须产生新快照/新 ID；旧 `ResolvedFaceId` 不能
  悄悄指向新资源。

### 3.2 `FontContext`、`ResolvedFaceId` 与 `FaceSlot`

- `FontContext` 以锁保护不可变的 `FontContextSnapshot { revision, policy,
  catalog: Arc<FontCatalog> }`。`replace_catalog` 校验上下文、比较内容，
  仅在内容变化且 checked revision 递增时一次发布；失败时旧 catalog/policy/
  revision 仍有效。`FontGeneration = (context, revision)` 参与布局缓存键。
- `ResolvedFaceId = context + resource + face_index + VariationKey`；
  `face_index` 是 TTC/OTC collection 内的 face 序号，不是旧 glyph cache
  的 fallback chain 槽位。
- `FaceSlot` 保存共享资源 bytes、已验证的 face index 和由同一 bytes/face
  解析出的 metrics。shaping 与 rasterization 显式使用同一份 bytes 与
  face index；非空 `VariationKey` 会按 `fvar` 轴范围验证后在构造时绑定，
  未知轴、越界值或解析器坐标耗尽 fail closed（不 clamp）。平台 locator
  会把已验证的 `fvar` 命名实例展开进 catalog：实例共享资源与 face index，
  由独立 `VariationKey`/`ResolvedFaceId` 区分，并按 `wght`/`wdth`/`ital`/`slnt`
  投影 weight/stretch/style；损坏的命名实例表只保留默认 face。
- `FontCatalog`/`FontPolicy`/`FontResolver` 负责确定性候选选择和 fallback
  声明顺序；Win32/Linux 自研引擎通过平台 locator 发布只含请求字族与策略回退
  字族的 catalog（失败回退旧路径），详见 [I18N.md](I18N.md) 与
  [TEXT_PIPELINE.md](TEXT_PIPELINE.md)。
- 运行时替换/注销 catalog 中的字体后，旧 `Arc`/`FaceSlot` 引用在还没有被
  释放时仍会存活；生命周期由 Rust 的 `Arc` 引用计数决定，不要求立即全局回收。

### 3.3 格式与平台限制

- TTC face index 1 与 CFF OTC face 0/1 已验证（后者使用固定
  `Y901Cff-test.otc`）；平台 locator 发现真实系统 CFF OTC 仍未验收；
  显式 bytes 的 variable font 轴实例化已由 `NotoSansVar-test.ttf` 验证；
  平台 locator 命名实例展开已由同一 fixture 在 Win32/X11 locator 单测验证，
  真实系统 variable font 运行验收仍未完成（**NOT VERIFIED**）。
- 彩色字形不完全支持：COLR/CPAL/SVG 不展开，CBDT/sbix 位图只作为单色剪影。
- Windows DirectWrite 测试字体注入使用固定 fixture bytes/测试 collection，
  不安装系统字体；Web/WASM 只使用显式注册字体；这些是测试/平台基础设施，
  不等同于生产系统字体发现已经完成。

## 4. Web / WASM 显式字体 registry

WASM 不枚举系统字体、不使用 CSS `FontFace` 获取系统字体、不访问网络。
应用必须通过 JS/注册 API 显式提供字体 bytes。

### 4.1 `ExplicitFontRegistry`

`crates/y901-backend-web/src/font_registry.rs` 提供显式字体注册表：

- `FontRegistrationId`：非零注册 ID，回收/复用语义由 registry 保证；
- `FontRole::{Primary, Fallback}`；
- `FontRegistrationSpec`：`primary`、`fallback`、`legacy_primary`、
  `legacy_fallback` 构造器，支持显式 `face_index`；
- `FontRegistryError`：注册/替换/上下文不匹配/耗尽等错误；
- `ExplicitFontRegistry` 公开 `new(context)`、`context()`、`len()`、`is_empty()`、
  `register`、`replace`、`unregister`、`clear`、`set_primary`、`add_fallback`、
  `register_with_variation`、`replace_with_variation`、
  `set_primary_with_variation`、`add_fallback_with_variation`、`sync_to`。

行为边界：

- 同一 registry 中内容完全相同的 bytes 会复用已有 `FontResourceSnapshot`/
  `FontResourceId`；相同 bytes 但不同 `face_index` 仍通过 `ResolvedFaceId`
  区分 face。不同 bytes 不会因 hash/路径自动合并。
- `set_primary`/注册新的 primary 会替换旧 primary；fallback 按注册顺序参与
  候选链。
- 显式注册允许把 `VariationKey` 绑定到 variable font 实例；非 variable 字体、
  未知轴、越界值与非有限值 fail closed。仅 variation 变化会生成新的
  `ResolvedFaceId`，但复用原 `FontResourceId`，catalog/engine 变化只推进一次
  revision。
- 没有 primary 时只暂存 fallback，不发布 catalog/engine 变更；`sync_to`
  在 catalog 或引擎链实际变化时原子发布并至多递增一次 revision；
  没有变化时不递增 revision，失败时保留旧 catalog/engine/revision。
- 同步成功后字体 context revision 变化，使 layout/shaped cache 与字体资源
  身份失效并按约定刷新；具体浏览器运行时生命周期、IME 和设备视觉验收
  仍需单独验证。

### 4.2 JS 导出边界

`crates/y901-shell/src/wasm_entry.rs` 提供显式字体入口（均支持 `*_for` 变体
指定 runtime 实例）：

- `y901_font_loaded` / `y901_font_loaded_for`
- `y901_font_loaded_with_face` / `y901_font_loaded_with_face_for`
- `y901_font_fallback_loaded` / `y901_font_fallback_loaded_for`
- `y901_font_fallback_loaded_with_face` /
  `y901_font_fallback_loaded_with_face_for`
- `y901_font_register` / `y901_font_register_for`
- `y901_font_replace` / `y901_font_replace_for`
- `y901_font_register_with_variation` / `y901_font_register_with_variation_for`
- `y901_font_replace_with_variation` / `y901_font_replace_with_variation_for`
- `y901_font_unregister` / `y901_font_unregister_for`
- `y901_font_clear` / `y901_font_clear_for`

`style`：`0 = Normal`、`1 = Italic`、`2 = Oblique`；`role`：
`0 = Primary`、`1 = Fallback`。参数细节和历史兼容入口以
[WASM.md](WASM.md) 的当前实现说明为准。应用必须自行获取字体 bytes 并确保
授权/许可证合规；框架不替应用验证外部字体的版权来源。

## 5. 无完整资源打包/热更新系统

当前仓库没有：

- 完整 asset bundle/资源归档格式、VFS、资源索引或打包工具；
- 运行时资源热更新/热重载、文件监听、自动重载图片或字体；
- 内置加密、签名、完整性校验、授权 DRM 或远程下载管道；
- 全局资源配额、跨资源自动 LRU 淘汰或统一资源缓存服务。

调试快照/断线帧中的 PNG 编码属于诊断输出，不是可部署的资源包格式。
应用应自行负责：

1. 资源来源、下载/读取、解压、许可证与信任边界；
2. 将外部图片解码为 RGBA8/纹理，将字体 bytes 注册到 `FontContext` 或
   WASM registry；
3. 控制资源数量、大小和缓存生命周期，必要时在应用层实现淘汰/重载策略；
4. 在热更新时显式调用字体 context/registry 更新、布局缓存失效与重绘路径，
   而不是期待框架自动监听文件。

## 6. 内存、生命周期与清理规则

- 图片 RGBA 数据在 `Image` 控件存活期间保留；上传后仍占用控件内存，直到
  drop 或控件被替换。长期存在的大图应复用纹理或由应用主动释放节点。
- `from_texture` 的纹理引用由首次渲染 retain、卸载 release 配对；
  重复创建/卸载 `Image` 不会泄漏引用，但共享纹理的最后一个引用何时释放取决于
  所有持有它的控件/手动句柄。
- `UiTree` 的卸载钩子（`release_textures`/`on_unmount`）负责把控件持有的
  资源交给下一帧统一释放；如果直接 drop 整个树或后端，需由调用方确认底层
  后端资源也随窗口/上下文销毁。
- 字体 bytes 由 `Arc` 共享；catalog 替换或注销后，旧资源会在最后一个引用
  （catalog、FaceSlot、引擎缓存等）释放后回收。替换字体上下文/字体时会通过
  revision/generation 淘汰相关的 shaped/布局缓存，但旧 `Arc` 仍可安全存活。
- 没有自动的文件监听、热重载或资源泄漏检测；应用应对长生命周期窗口和
  频繁替换资源的场景做内存/设备资源验收。

## 7. 安全与信任边界

- 图片尺寸、单边像素和总字节数受硬上限约束，并在构造/上传中使用 checked
  乘法；非法数据退化为占位或错误，不 panic。
- PNG 解码为纯 Rust 实现，没有原生 C 解码器；后端会再次校验纹理尺寸、溢出
  和字节长度，拒绝非法上传。
- 字体 bytes 通过 ttf-parser/FaceSlot 验证可解析性与 face index，但框架不做
  字体文件来源认证、签名、沙箱隔离或恶意字体沙箱；应用应只加载可信来源。
- 不实现自动下载、网络字体获取或系统字体枚举；WASM 也不把浏览器字体注入
  文本解析路径。涉及用户数据、远程资源和第三方许可证时，责任在应用层。
- 资源 bytes 和纹理句柄不应包含凭据；当前框架没有为资源提供加密存储或
  访问控制，应用需要避免把敏感内容写入可被其他进程/调试工具读取的共享缓存
  或调试快照。

## 8. 未完成/未验证事项

- 完整 asset bundle、VFS、热更新、自动缓存淘汰和全局资源配额。
- 图片格式覆盖（JPEG/WebP/SVG/动画等）、图片缩放/裁剪后的高质量重采样
  策略和浏览器/平台特定的资源加载策略。
- 系统字体热更新、真实设备上的生产 catalog 验收与完整跨平台 fallback；
  平台 locator 发现真实系统 CFF OTC、真实系统 variable font 命名实例运行验收
  和完整彩色字形绘制。
- WASM 多 Worker/共享内存场景下的全局资源身份（当前线程局部 ID 不可跨
  Worker 视作全局唯一）以及浏览器端完整资源生命周期验收。
- 上述项目的验证结果必须在目标平台上单独执行并记录；本文件不把未执行验证
  表述为已通过。
