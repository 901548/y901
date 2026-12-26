# GPU 离屏图层隔离与组透明度契约

> 状态：P7.3 的 GPU 图层合成子集已实现，并随 `0.16.0` 发布。
> 遮罩（mask）仍未实现；真实 GPU/WARP 像素验收仍为 **NOT VERIFIED**。

## 1. 范围

本文冻结 `RenderCtx::push_layer(bounds, opacity)` / `pop_layer()` 在共享
`GpuScene` 与 GPU 后端上的执行契约，覆盖：

- alpha blending 与 premultiplied alpha 的既有基础语义；
- 离屏图层隔离（layer isolation）；
- 组透明度（group opacity）与嵌套组合成（group compositing）；
- 设备像素 bounds 与 viewport、裁剪链、脏区 scissor 的关系；
- WebGL2、X11 EGL/GLES3、Win32 D3D11 与 `SoftBackend` oracle 的一致性；
- 图层目标资源的创建、复用、尺寸失效、设备重建与销毁。

以下内容明确不在本轮范围内：

- 遮罩（mask）、裁剪之外的任意合成路径；
- 加法、乘法等通用 blend mode；
- 旋转、错切、非均匀缩放等一般仿射；
- 生产控件或 `UiTree` 对 `push_layer` 的接入；
- 真实 GPU 设备、不同驱动、WARP 与 X11 实体桌面的像素验收。

## 2. 录制契约

### 2.1 `RenderCtx` 可见语义

`push_layer(bounds, opacity)` 压入一个离屏图层，`pop_layer()` 弹出栈顶图层并
将其合成到父目标。`bounds` 使用设备像素坐标，不随 `push_transform` 缩放。

有效边界计算顺序：

1. 拒绝非有限字段或 `x + w` / `y + h` 溢出的矩形；
2. 拒绝空矩形；
3. 与视口 `[0, viewport.w) × [0, viewport.h)` 求交；
4. 如果存在当前裁剪，再与当前裁剪求交；
5. 结果为空或非有限时 fail closed。

嵌套深度上限为 8。无效 bounds、空交集或越界深度会返回 `false`，但仍压入一个
占位层：其内部实例全部被丢弃，`pop_layer` 必须配对，调用方不得绘制该层内容。
无效层不会退化成逐图元透明度。

压栈时捕获 clip / transform / opacity 栈深度。弹栈时恢复到压栈前深度，调用方
遗留在层内的状态栈项全部丢弃。帧末仍未闭合的图层会截断到最早未闭合层的实例
起点，并丢弃其中已完成的子层记录。

### 2.2 逐图元透明度与组透明度

两者是独立契约：

- `push_opacity(alpha)` 在录制实例时乘入该实例的 `params.w`，属于逐图元混合；
- `push_layer(bounds, opacity)` 的 `opacity` **不写入**层内实例。层内图元先按
  各自的逐图元透明度与 alpha 混合写进隔离目标；
- 弹栈合成时，组透明度才一次性乘到预乘图层样本上，再 source-over 到父目标；
- 嵌套图层的组透明度逐层相乘，例如父 `0.5`、子 `0.5`，子层进入父层后 alpha
  为 `0.25`。

对非有限 opacity，录制时归一化为 `0.0`；有限值钳制到 `[0, 1]`。

### 2.3 `GpuLayer` 与顺序指令

`GpuScene` 把有效层记录为实例流上的区间：

```text
GpuLayer { start, end, bounds, opacity, depth }
```

- `start` / `end` 为实例下标半开区间 `[start, end)`；
- `depth` 是从 0 开始的嵌套深度；
- `bounds` 是已与视口和当前裁剪求交的有效边界；
- 空区间层不记录。

`plan_gpu_render_ops(instance_count, batches, layers)` 把实例批次和嵌套层区间
整理为严格嵌套的 `GpuRenderOp` 序列：

```text
BeginLayer(layer)
Draw(batch)
EndLayer(layer)
```

规划规则：

1. 批次空洞由图集批次补齐，保证实例下标 `0..instance_count` 恰好覆盖一次；
2. 批次在层边界处切开，图像纹理批次不会跨入或跨出图层；
3. 同一起点按 `depth` 从外到内开始；
4. 同一终点按 `depth` 从内到外结束；
5. 同一点先结束已有层，再开始新层，因此相邻兄弟层复用同一 depth；
6. 与前面 `Draw` 纹理类型相同且连续时合并，避免无意义拆分；
7. 没有图层时退化为原有 `Draw(batch)` 快路径。

后端在真正提交前仍必须验证指令流：深度与 active 栈一致、区间连续且不越界、层
嵌套严格、bounds 有限并位于视口内。非法指令 fail closed，不产生半帧提交。

## 3. 后端执行契约

### 3.1 通用规则

每个 GPU 图层深度对应一张与视口等大的离屏目标，格式为：

| 后端 | 图层目标格式 | 合成 UV |
|---|---|---|
| WebGL2 | `RGBA8` 纹理 + FBO | 翻转 V：`[x/w, 1-y/h, right/w, 1-bottom/h]` |
| X11 EGL/GLES3 | `RGBA8` 纹理 + FBO | 翻转 V：`[x/w, 1-y/h, right/w, 1-bottom/h]` |
| Win32 D3D11 | `DXGI_FORMAT_B8G8R8A8_UNORM` 纹理 + RTV + SRV | 不翻转 V：`[x/w, y/h, right/w, bottom/h]` |

目标纹理采样使用最近邻、`CLAMP_TO_EDGE`，避免相邻层目标串色。目标按 depth
索引并惰性创建，只分配本帧实际需要的深度；同深度兄弟层复用时必须在开始前透明
清屏。

预乘合成规则：

- 场景片元着色器输出预乘 RGB 与 alpha；
- 混合状态为 `ONE` / `ONE_MINUS_SRC_ALPHA`（源一、目标一减源 alpha）；
- 图层内混合写进离屏目标，RGB 与 alpha 都携带预乘结果；
- 合成时读取目标纹理并乘组透明度一次，不再二次预乘 RGB；
- 采样目标纹理前必须将 TEXTURE1 从任何可能成为 RTV/FBO 的目标上解绑，避免
  采样-渲染反馈环。

`EndLayer` 时必须把目标合成到父层目标；栈为空时合成到根目标。无论成功或中途
失败，后端都恢复根目标、viewport、场景管线、scissor 与图集着色器绑定，避免后续
脏区 blit、自检重绘或下一帧继承图层状态。

### 3.2 SoftBackend oracle

`SoftBackend` 是确定性参考实现：

- 每个有效层使用视口等大的直线 alpha 缓冲；
- 层内图元按既有 Soft 混合规则绘制，组透明度只在 `pop_layer` 合成时缩放 alpha；
- 合成仅遍历与视口相交后的 `bounds` 像素区域；
- 嵌套层逐层 source-over，保留直线 alpha 量化口径。

GPU 侧在预乘空间缩放全部四个通道，与 Soft 侧直线空间仅缩放 alpha 在数学上
等价；8 位量化舍入及图层边缘的光栅化覆盖可能存在受控差异。

### 3.3 脏区与剪裁

- `SoftBackend` 与 GPU 录制均先与当前 clip 链求交，图层内容本身不会再画到
  有效 bounds 之外；
- D3D11 额外使用 scissor 把当前层目标绘制限制在“父 scissor 与层边界外扩取整”
  的交集；脏区部分重绘时不会污染脏区外像素；
- WebGL2 / GLES3 不使用独立 scissor 路径，依赖实例几何按当前 clip 预裁以及合成
  四边形精确落在 `bounds`；
- 多脏区 `PerRectScissor` 提交会对每个脏区重新清空并绘制图层；`PreClippedStream`
  在实例已按脏区预裁的前提下只提交一次，透明层目标在脏区外不改变根目标。

### 3.4 无效与未闭合输入

以下输入必须 fail closed：

- 非有限、空、负尺寸或越出视口的层 bounds；
- 与当前 clip 交集为空的层；
- 超过 8 层的嵌套；
- 深度与栈不一致、End 缺少 Begin、Begin/End 不匹配、Draw 区间缺口或越界；
- 帧末仍未闭合的层指令。

`GpuScene` 在录制/收帧阶段丢弃未闭合层内容；GPU 后端在指令验证阶段拒绝畸形
指令并恢复根状态。不得 silently re-segment、重新推导动态 bounds 或降级成逐图元
透明度。

## 4. 资源生命周期

### 4.1 创建与复用

- 图层目标池按 depth 惰性增长，最多 8 个目标；
- 视口尺寸变化时清空整个池并在新尺寸下重新创建；
- 同帧多个兄弟层复用相同 depth 的目标，通过透明清屏隔离内容；
- 单张目标创建失败时不发布该失败项（D3D11 使用本地 `Vec` 原子提交整批；WebGL/
  GLES 删除失败项的 FBO/纹理，保留已成功项供下一帧补齐）。

### 4.2 销毁与设备重建

- WebGL2：资源重建与 `Drop` 时删除所有 layer FBO 与其纹理；上下文丢失时跳过
  GL 调用；
- X11 GLES3：`SceneResources::destroy` 在创建上下文仍为 current 时先删除 FBO
  再删除纹理；
- D3D11：交换链 resize、设备丢失重建与资源重建前清空目标池；新设备按需重建，
  并沿用 `force_full` 全帧重绘语义。

视口等大目标的内存占用与嵌套深度的乘积成正比。当前最大 8 层是确定性上限；
按需分配避免没有深层嵌套时的额外开销。P7.4 生命周期加固只处理创建失败、
尺寸/设备失效与销毁；图层目标池的显式预算/降级策略仍未实现，不在本契约内
改变语义。

## 5. 验证矩阵

当前已覆盖：

- `y901-render::gpu`：图层录制、bounds/clip 求交、状态栈恢复、无效/过深层 fail
  closed、未闭合层收帧截断、嵌套与兄弟层指令顺序、图像批次跨层切分、opacity
  归一化；
- `y901-backend-web`：WebGL2 图层程序分支、合成四边形 V 翻转与组透明度、FBO
  创建/完整性检查/重建销毁、根 framebuffer 错误恢复源码守卫；
- `y901-backend-x11`：GLES3 合成四边形 V 翻转与组透明度、FBO 符号加载与形状、
  FBO/纹理销毁、根 framebuffer 错误恢复源码守卫；Windows 主机上的 Linux 目标
  `cargo check --tests` 与 clippy 通过：`NOT VERIFIED` 真实 GLES 运行；
- `y901-backend-win32`：D3D11 合成四边形不翻转 V、组透明度只乘一次、scissor
  交集与裁剪、图层指令验证、`ps_layer` HLSL 实际编译、目标格式/绑定标志、
  根状态恢复与 resize/rebuild 生命周期守卫；
- `y901-render::soft`：参考实现的组隔离、嵌套透明度、半透明图元、bounds/clip
  交集和 fail-closed 行为。

未覆盖 / **NOT VERIFIED**：

- Windows 真实 D3D11/WARP 与 WebGL2/SwiftShader 像素对拍；
- X11 真实 EGL/GLES3 上下文中的图层执行与驱动差异；
- 遮罩、通用 blend mode、旋转/错切等其余 compositing 能力。

## 6. 相关位置

- 共享录制与规划：`crates/y901-render/src/gpu.rs`
- Soft 参考实现：`crates/y901-render/src/soft.rs`
- WebGL2：`crates/y901-backend-web/src/webgl.rs`
- X11 GLES3：`crates/y901-backend-x11/src/gpu/gl.rs`
- Win32 D3D11：`crates/y901-backend-win32/src/backend/d3d11.rs`
- Win32 `RenderCtx` 与场景提交：`crates/y901-backend-win32/src/backend/mod.rs`

相关文档：

- [RENDERER.md](../RENDERER.md)
- [gpu-resource-lifecycle.md](gpu-resource-lifecycle.md)
- [ARCHITECTURE.md](../ARCHITECTURE.md)
- [API_STABILITY.md](../API_STABILITY.md)
