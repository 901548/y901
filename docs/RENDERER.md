# 渲染器指南

本文说明 Y901 渲染层的公共契约、各后端共享的语义、允许的像素差异，以及资源生命周期。
它描述的是当前代码的真实行为，不把尚未实现的能力写成"已支持"。

## 1. 分层

| 层 | 位置 | 职责 |
|---|---|---|
| 渲染状态 | `y901-ui` / `RenderState` | 裁剪栈、变换栈、透明度栈、主题、悬停、动画快照 |
| 绘制契约 | `y901-ui` / `RenderCtx` | 控件只依赖这组方法，不感知具体后端 |
| 场景录制 | `y901-render` / `GpuScene` + `GpuCanvas` | 把 `RenderCtx` 调用录成 96 字节实例与批次 |
| 字形引擎 | `y901-render` / `FontEngine` | 轮廓光栅化、图集、字形缓存、shaping 适配 |
| CPU 参考实现 | `y901-render` / `SoftBackend` | 确定性几何/像素 oracle，也是无 GPU 时的上屏路径 |
| GPU 后端 | D3D11、EGL/GLES3、WebGL2 | 消费同一份实例流与图集增量 |
| 系统后端 | `y901-backend-win32`、`-x11`、`-web` | 窗口、事件、上屏、回退与恢复 |

控件与布局只调用 `RenderCtx`。GPU 后端不直接实现控件绘制；它们消费 `GpuScene`
产出的实例、纹理上传和图集增量。这样同一个控件在软光栅、D3D11、EGL/GLES3 与
WebGL2 上使用同一份几何输入。

## 2. 坐标、变换与裁剪

### 2.1 设备像素空间

`RenderCtx` 的坐标单位是**逻辑像素**，由调用方乘以 DPI 缩放后交给具体后端；
`GpuScene` 的实例坐标与视口是**设备像素**。

### 2.2 变换

`push_transform(origin, scale)` / `pop_transform()` 是栈式的。当前只支持以
`origin` 为原点、等比 `scale` 的仿射（即平移 + 均匀缩放），不支持旋转、错切或
非均匀缩放。变换只作用于后续几何的位置与尺寸；它不会自动缩放裁剪矩形。

### 2.3 裁剪

`push_clip(rect)` / `pop_clip()` 是 LIFO 栈，压栈时与当前裁剪求交；空交会压入空
矩形，后续绘制全部被丢弃。裁剪矩形位于**设备像素空间**，不随 `push_transform`
缩放。CPU 与 GPU 后端都使用半开区间语义：

```text
像素 (x, y) 在矩形 [x0, x1) × [y0, y1) 内，当且仅当
x0 <= x < x1 且 y0 <= y < y1
```

### 2.4 透明度

`push_opacity(alpha)` / `pop_opacity()` 也是栈式的，每层透明度会相乘并钳制到
`[0, 1]`。当前语义是**逐图元混合**（每个实例的颜色乘以当前透明度），不是离屏
合成。因此：

- 单个不透明图形被透明度覆盖时，结果与组透明度一致；
- 多个重叠图元在同一个透明度层内时，重叠区域会叠加两次，不等价于先合成再整体
  透明。需要严格组透明度的场景属于未实现能力，见第 5 节。

## 3. 图元

`RenderCtx` 提供、且各后端承诺实现语义的图元：

| 图元 | 契约 |
|---|---|
| `fill_rect` | 轴对齐实心矩形；半开像素覆盖 |
| `fill_round_rect` | 圆角实心矩形；半径钳制到短边一半 |
| `stroke_rect` | 矩形描边；宽度 `<= 0` 或非有限值直接拒绝 |
| `stroke_round_rect` | 圆角描边；半径钳制，宽度校验同上 |
| `fill_gradient_rect_dir` | 线性渐变；方向向量归一化，裁剪后保持原始渐变相位 |
| `draw_text` | 逐字形绘制；受主题前景色、透明度与裁剪影响 |
| 图像 (`upload_texture` / `draw_image`) | RGBA 纹理、`ImageFit` 适配与 tint；引用计数管理生命周期 |
| `push_clip` / `pop_clip` | 相交裁剪栈 |
| `push_transform` / `pop_transform` | 平移 + 均匀缩放栈 |
| `push_opacity` / `pop_opacity` | 逐图元透明度乘栈 |

不容忍的输入：

- `NaN` / 无穷的尺寸、半径或宽度在软后端与 GPU 场景中都被拒绝或钳制，不产生
  未定义绘制；
- 越界纹理上传返回无效句柄，不发明文句柄；
- 裁剪与矩形先做有限值规范化，再参与相交运算。

### 3.1 裁剪与渐变相位

线性渐变在裁剪时必须保持**原始映射矩形的相位**，不能用裁剪后的可见矩形重新
计算 `t`。`GpuScene` 把渐变基准（`basis_pos` / `basis_size`）编码进实例参数；
软后端直接按原始矩形投影。两者由同名测试固定：

- `soft::render_contract_tests::clipped_gradient_keeps_original_basis_and_round_fill_uses_sdf`
- `gpu::tests::clipped_gradient_preserves_basis_phase`
- `gpu::tests::diagonal_clipped_gradient_offsets_both_axes`
- `gpu::tests::clipped_gradient_round_rect_keeps_basis_and_radius`

## 4. 场景与批次

`GpuScene` 在每帧 `begin_frame()` 时清空实例列表并压入整视口裁剪。`GpuCanvas`
实现 `RenderCtx`，把绘制调用录成 `GpuInstance`：

- 普通图元与字形共用一个 `Vec<GpuInstance>`；
- 图片绑定在实例的纹理槽上，跨纹理切换时 `batches()` 按纹理切分；
- 字形图集通过 `AtlasDelta::commit(font)` 取得**一次且仅一次**；后端不得再次调用
  `FontEngine::take_dirty()`，也不得重排、合并或过滤已提交的脏矩形；
- `finish(font)` 返回 `GpuFrameMeta`：图集尺寸、是否整张重建、图集增量、图片
  上传/释放列表与实例计数。

批次是只读视图，后端可迭代 `batches_iter()` 以避免分配。

## 5. 合成能力与边界

已实现：

- 源 alpha / 直线 alpha 混合（具体像素通道格式见下一节）；
- 嵌套透明度乘栈；
- LIFO 相交裁剪链；
- 平移 + 均匀缩放；
- 纹理 tint、适配模式与引用计数；
- 线性渐变、圆角 SDF、描边。

明确未实现（不应在文档或 PR 中声称完成）：

- 离屏图层隔离（layer isolation）；
- 组透明度（group opacity）；
- 遮罩（mask）；
- 阴影（shadow 作为通用图元；控件可用描边/渐变近似，但没有独立 shadow pipeline）；
- 径向/锥形渐变；
- 旋转、错切、非均匀缩放等一般仿射；
- 混合模式（加色、乘色等）。

这些能力的缺口是**设计边界**，不是当前缺陷；需要时另行设计并接入全部后端。

## 6. 后端一致性与允许差异

`SoftBackend` 是确定性参考实现（oracle）。几何、裁剪、渐变相位、文本光栅的
逐像素行为以它为基准。真实 GPU 输出允许以下受控差异：

1. **通道排列与预乘**：软后端缓冲为 `0xAARRGGBB` 直线 alpha；D3D11/WebGL/GLES
   可按各自的混合状态做预乘或直线混合。契约要求合成结果在 8 位量化误差内一致，
   不要求中间纹理格式相同。
2. **字形 gamma**：GPU 字形采样可应用 gamma（常见 1.0/2.2 或 sRGB 纹理），软
   后端按线性覆盖度直接混合；边缘覆盖度允许有限差异，字形位置、前进宽度与裁剪
   必须一致。
3. **ClearType**：Windows 参考后端可启用 RGB 子像素抗锯齿，软后端只做灰阶覆盖；
   两者都不得改变字形布局与墨迹包围盒语义。
4. **圆角裁剪切边**：当圆角矩形被裁剪链切掉一部分时，GPU SDF 路径以裁剪后的
   矩形作为几何重新求 SDF，软后端则保留原矩形面积覆盖并叠加裁剪；在切边附近
   可能出现一像素级的抗锯齿差异。
5. **WebGL2**：没有独立 scissor 状态，裁剪由 CPU 端四边形求交完成；图片纹理在
   该批次前按需上传。
6. **X11 GPU**：EGL/GLES3 首帧懒初始化；瞬态初始化、surface resize 或提交失败
   由 CPU 路径保底，并按 250/500/1000ms 有界退避最多重试 3 次；第 4 次连续失败
   或命中永久禁用条件后固定 CPU。重建后的 GPU 图集完整重传，累计帧统计保留。

任何超出上述范围的差异都应视为缺陷，并先在 `SoftBackend` 上补 oracle 测试。

## 7. 资源生命周期

### 7.1 字形图集

- 图集由 `FontEngine` 持有，`AtlasDelta` 描述本帧增量；
- 字体切换或上下文重建时 `reset = true`，后端必须整张重传；
- 图集 LRU 热集由 `FontEngine::frame()` + `begin_frame()` 推进；
- 字形光栅与上传分离：CPU 覆盖度缓存归字体引擎，GPU 纹理归后端。

### 7.2 图片纹理

- `upload_texture` 返回引用计数句柄；`retain_texture` / `release_texture` 由控件树
  的绘制生命周期驱动；
- `GpuScene` 追踪本帧存活集合，`finish` 输出 `released_images`；
- 后端释放纹理必须幂等，重复释放不得崩。

### 7.3 D3D11

- `ResizeBuffers` 与 `Map` 保留原始 `HRESULT`，可识别
  `DXGI_ERROR_DEVICE_REMOVED` / `DXGI_ERROR_DEVICE_RESET`；
- 设备丢失后重建设备、交换链与全部 GPU 资源，并标记
  `images_pending_restore`；后续帧在成功上传前继续重试；
- 业务层 `begin_frame` 负责清理帧级裁剪/变换/透明度栈。

### 7.4 EGL/GLES3（X11）

- 首帧按需初始化 EGL 上下文与 surface；
- 初始化失败或 `Y901_FORCE_SOFT` 时同帧切到 CPU 软上屏，并锁定该窗口的软路径；
- 窗口关闭时必须先释放 EGL surface，再关闭 X11 协议连接，避免 `BadWindow`。

### 7.5 WebGL2

- `WebGlRenderer` 在 context lost 时不执行 GL 删除调用（避免无效上下文告警）；
- `Drop` 时删除 blit/scene 的纹理、缓冲、VAO、program 以及 scene 图片纹理；
- context restore 后重建全部 GL 对象并重传图集/图片。

### 7.6 软后端

- 纹理带引用计数与 mipmap；
- `begin_frame` 清空裁剪/变换/透明度栈，并丢弃上一帧遗留的字体脏状态；
- `frame_hash()` 提供确定性帧摘要，适合回归测试，不用于跨平台像素等价断言。

## 8. 正确性与测试体系

### 8.1 几何与像素合同

`SoftBackend` 的合同测试覆盖：

- 裁剪链相交与 LIFO 弹出；
- 变换缩放不改写设备空间裁剪；
- 描边宽度钳制与非法宽度拒绝；
- 直线 alpha、嵌套透明度的逐像素手算值；
- 裁剪后渐变相位与圆角 SDF 覆盖；
- 图片纹素保真、tint 与裁剪；
- 帧开始清栈与字体脏状态回收；
- 文本光栅的确定性、裁剪与无墨迹区。

### 8.2 脏区与缓存

- `DirtyRegion` 维护全量/局部失效；`clear_rects` 只清理脏矩形，`clear` 清理全屏；
- 布局缓存按度量身份与约束判新；字体图集按 `frame()` 推进热集；
- shaping 结果按上下文身份、文本与样式分桶并设槽位上限。

### 8.3 基准

`crates/y901/benches/framework.rs` 提供不依赖第三方 harness 的微基准，覆盖：

- 布局（`layout_tree`）；
- shaping（启用 `shaping` feature 时）；
- 字形光栅化与缓存命中；
- 软光栅绘制；
- GPU 场景录制；
- 文本缓冲区编辑与撤销/重做；
- 缓存查询。

基准不设绝对墙钟门槛，只用于同一机器、同一构建配置下的前后对比。历史机器上
的数值记录在 `PERFORMANCE.md`，并注明采集条件。

## 9. 已知限制

- 纯 CPU 路径的非缩放/旋转能力有限，动画大面积重绘受软光栅吞吐限制；
- GPU 端没有独立的多采样抗锯齿配置，圆角与斜线依赖 SDF/覆盖度近似；
- 离屏图层、遮罩、阴影与一般仿射尚未实现；
- 真实 GPU 设备、不同驱动版本与高分屏混合 DPI 的像素验收仍需在目标机器上执行；
- 图形后端不解析字体文件；字体解析、回退与 collection 支持属于字体系统文档范围。

相关文档：

- [FRAMEWORK.md](FRAMEWORK.md)
- [TEXT_PIPELINE.md](TEXT_PIPELINE.md)
- [PERFORMANCE.md](PERFORMANCE.md)
- [design/dirty-scissor-scheduling.md](design/dirty-scissor-scheduling.md)
- [design/dirty-scissor-calibration.md](design/dirty-scissor-calibration.md)
- [design/d3d-transform-stack.md](design/d3d-transform-stack.md)
