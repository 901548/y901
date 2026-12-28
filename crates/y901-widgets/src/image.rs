//! Image 控件：持有一张 RGBA 位图，首次渲染时上传为纹理并绘制。

use y901_ui::image::{ImageFit, ImageStyle, TextureId};
use y901_ui::{
    Constraints, EventCtx, EventResult, Rect, RenderCtx, Role, Semantics, Size, TextMetrics,
    UiEvent, Widget,
};

/// 单边上限（像素）。
///
/// 为什么需要：`(w * h * 4)` 在 `usize` 上会溢出，而溢出后分配到的是
/// 一个"看起来合法"的小缓冲，后续越界读写就是 UB 前的未定义行为。
pub const MAX_IMAGE_SIDE: u32 = 16_384;
/// 总字节上限（128 MiB）。
pub const MAX_IMAGE_BYTES: usize = 128 * 1024 * 1024;

/// 尺寸是否可接受（同时检查单边与乘法溢出）。
fn is_supported_size(w: u32, h: u32) -> bool {
    if w == 0 || h == 0 || w > MAX_IMAGE_SIDE || h > MAX_IMAGE_SIDE {
        return false;
    }
    (w as usize)
        .checked_mul(h as usize)
        .and_then(|n| n.checked_mul(4))
        .is_some_and(|bytes| bytes <= MAX_IMAGE_BYTES)
}

/// 图片控件。
pub struct Image {
    id: String,
    /// 无障碍名称（读屏器念它）。空 = 不提供名称（**不再拿 id 顶替**）。
    label: String,
    /// 位图宽度
    width: u32,
    /// 位图高度
    height: u32,
    /// RGBA8（行优先，无 padding）
    rgba: Vec<u8>,
    /// 绘制参数
    style: ImageStyle,
    /// 惰性上传后的纹理句柄（`None` = 还没上传）
    texture: Option<TextureId>,
    /// 是否已为收养的纹理做过一次 `retain`。
    ///
    /// 为什么记张标志：`retain` 需要 `RenderCtx`，而它只在渲染阶段存在；
    /// 重复 retain 会让计数偏高 → 纹理永不释放。
    retained: bool,
    /// 当前纹理是否由本控件上传并拥有。
    ///
    /// 收养纹理只有在真正渲染并 `retain` 成功后才允许在卸载时 `release`；
    /// 本控件自己上传的纹理则从上传成功起由本控件拥有。两者不能只靠
    /// `retained` 判断，否则“收养但从未渲染”的纹理会被错误释放。
    owns_texture: bool,
    /// 布局矩形
    rect: Rect,
    /// 在 Flex 中的尺寸约束
    item: y901_ui::FlexItem,
}

impl Image {
    /// 设置在 Flex 中的尺寸约束（链式）。
    pub fn flex_item(mut self, item: y901_ui::FlexItem) -> Self {
        self.item = item;
        self
    }
    /// 从原始 RGBA 数据创建。
    ///
    /// 输入：`id`、尺寸、`rgba`（长度必须 ≥ `w*h*4`）。
    /// 行为：长度不足时**截断为黑底透明**，不 panic —— 调用方给错数据不该炸掉 UI。
    pub fn from_rgba(id: impl Into<String>, w: u32, h: u32, rgba: &[u8]) -> Self {
        // 超限的图片不能进入渲染路径：先在这里截断（不 panic、不分配），
        // 严格调用方请用 `try_from_rgba` 取得明确错误。
        if !is_supported_size(w, h) {
            eprintln!("[y901] Image::from_rgba 尺寸超限：{w}x{h}，已忽略");
            return Self::empty(id);
        }
        let need = (w as usize) * (h as usize) * 4;
        let mut data = Vec::with_capacity(need);
        data.extend_from_slice(&rgba[..rgba.len().min(need)]);
        data.resize(need, 0);
        Self {
            id: id.into(),
            label: String::new(),
            width: w,
            height: h,
            rgba: data,
            style: ImageStyle::default(),
            texture: None,
            retained: false,
            owns_texture: false,
            rect: Rect::ZERO,
            item: y901_ui::FlexItem::default(),
        }
    }

    /// 无障碍名称（读屏器念的名字；空 = 不提供）。
    ///
    /// 为什么不给默认值：语义里曾经写 `format!("… {}", self.id)`，于是读屏器把
    /// **内部 id** 念给用户听（真机 UIA 验收抓到的缺陷之一）。组件编不出人话，
    /// 就该留空让使用方补 —— 空名字比"念实现细节"好。
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.label = text.into();
        self
    }

    /// 从**已有纹理**创建（图标复用）。
    ///
    /// 输入：`id`、纹理句柄、原始尺寸（布局与 `ImageStyle::layout` 要用）。
    /// 行为：控件**不拥有**这张纹理，首次渲染时 `retain` 一次，卸载时 `release` 一次。
    /// 于是：多个 Image 可以共享同一张纹理，**最后一个卸载时才真正释放**。
    pub fn from_texture(
        id: impl Into<String>,
        texture: TextureId,
        width: u32,
        height: u32,
    ) -> Self {
        Self {
            id: id.into(),
            label: String::new(),
            width: width.max(1),
            height: height.max(1),
            // 不需要自己的位图；纹理已存在
            rgba: Vec::new(),
            style: ImageStyle::default(),
            texture: Some(texture),
            retained: false,
            owns_texture: false,
            rect: Rect::ZERO,
            item: y901_ui::FlexItem::default(),
        }
    }

    /// 严格版：尺寸/字节数超限返回 `Err`，而不是静默失败。
    ///
    /// 输入：`id`、宽高、`rgba`（必须 ≥ `w*h*4`）。
    /// 输出：`Err` 带可读原因（尺寸超限 / 字节数不足 / 乘法溢出）。
    ///
    /// 为什么要单独一个入口而不改 `from_rgba` 的签名：后者已被现有调用方使用，
    /// 改成 `Result` 会破坏所有构造点；而“不 panic”本来就是它的契约。
    pub fn try_from_rgba(
        id: impl Into<String>,
        w: u32,
        h: u32,
        rgba: &[u8],
    ) -> Result<Self, String> {
        if !is_supported_size(w, h) {
            return Err(format!(
                "尺寸超限：{w}x{h}（上限 {MAX_IMAGE_SIDE}，总字节上限 {MAX_IMAGE_BYTES}）"
            ));
        }
        let need = (w as usize)
            .checked_mul(h as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| format!("尺寸乘法溢出：{w}x{h}"))?;
        if rgba.len() < need {
            return Err(format!("字节数不足：需 {need}，实际 {}", rgba.len()));
        }
        Ok(Self::from_rgba(id, w, h, rgba))
    }

    /// 空图片（无位图、无纹理）——超限时的占位值。
    fn empty(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: String::new(),
            width: 1,
            height: 1,
            rgba: vec![0, 0, 0, 0],
            style: ImageStyle::default(),
            texture: None,
            retained: false,
            owns_texture: false,
            rect: Rect::ZERO,
            item: y901_ui::FlexItem::default(),
        }
    }

    /// 从 PNG 字节解码创建。
    ///
    /// 返回值：`Err` 带可读原因（解码失败/不支持的颜色类型）。
    ///
    /// 为什么用 `png` crate 而不是手写解码：它只依赖 `flate2`→`miniz_oxide`，
    /// **全链纯 Rust**，零 C 依赖守卫测试会替我们继续盯着这一点。
    pub fn from_png(id: impl Into<String>, bytes: &[u8]) -> Result<Self, String> {
        // **`Cursor` 而不是裸 `&[u8]`**：`png` 0.18 的 `Decoder::new` 要求
        // `R: Read + Seek`，而 `&[u8]` 只实现 `Read`/`BufRead`（0.17 时代够用）。
        // `Cursor<&[u8]>` 不复制字节，只是加了个位置指针。
        let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
        // 统一把调色板、低位深灰度、tRNS 与 16 位样本规范化成 8 位输出。
        // 若保留 IDENTITY，调用方需要分别处理所有颜色/位深组合，且 16 位
        // 图像会按双倍宽度进入随后的线性转换。
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder
            .read_info()
            .map_err(|e| format!("PNG 读取失败: {e}"))?;
        let (w, h) = (reader.info().width, reader.info().height);
        if !is_supported_size(w, h) {
            return Err(format!(
                "PNG 尺寸超限：{w}x{h}（单边上限 {MAX_IMAGE_SIDE}，总字节上限 {MAX_IMAGE_BYTES}）"
            ));
        }
        // **`None` 不 panic**：0.18 在尺寸溢出 `usize`（或头部信息不足）时返回 `None`，
        // 而调用方拿到的是 `Result`，就该报错而不是炸掉整个 UI。
        let need = reader
            .output_buffer_size()
            .ok_or_else(|| "PNG 解码缓冲尺寸无法确定（图像过大或头部损坏）".to_string())?;
        let mut buf = vec![0; need];
        let info = reader
            .next_frame(&mut buf)
            .map_err(|e| format!("PNG 解码失败: {e}"))?;
        let (w, h) = (info.width, info.height);
        if !is_supported_size(w, h) {
            return Err(format!(
                "PNG 解码尺寸超限：{w}x{h}（单边上限 {MAX_IMAGE_SIDE}，总字节上限 {MAX_IMAGE_BYTES}）"
            ));
        }
        let pixel_count = (w as usize)
            .checked_mul(h as usize)
            .ok_or_else(|| format!("PNG 像素乘法溢出：{w}x{h}"))?;
        // 规范化后只会出现四种 8 位输出格式；这里统一转成 RGBA8，保证
        // 上传纹理的布局与 Image::from_rgba 的契约一致。
        let rgba = match info.color_type {
            png::ColorType::Rgba => {
                let len = pixel_count
                    .checked_mul(4)
                    .ok_or_else(|| "PNG RGBA 缓冲长度溢出".to_string())?;
                let pixels = buf
                    .get(..len)
                    .ok_or_else(|| "PNG 解码结果短于 RGBA 所需长度".to_string())?;
                pixels.to_vec()
            }
            png::ColorType::Rgb => {
                let len = pixel_count
                    .checked_mul(3)
                    .ok_or_else(|| "PNG RGB 缓冲长度溢出".to_string())?;
                let pixels = buf
                    .get(..len)
                    .ok_or_else(|| "PNG 解码结果短于 RGB 所需长度".to_string())?;
                let mut out = Vec::with_capacity(pixel_count * 4);
                for px in pixels.chunks_exact(3) {
                    out.extend_from_slice(&[px[0], px[1], px[2], 255]);
                }
                out
            }
            png::ColorType::Grayscale => {
                let pixels = buf
                    .get(..pixel_count)
                    .ok_or_else(|| "PNG 解码结果短于灰度所需长度".to_string())?;
                let mut out = Vec::with_capacity(pixel_count * 4);
                for &gray in pixels {
                    out.extend_from_slice(&[gray, gray, gray, 255]);
                }
                out
            }
            png::ColorType::GrayscaleAlpha => {
                let len = pixel_count
                    .checked_mul(2)
                    .ok_or_else(|| "PNG 灰度透明缓冲长度溢出".to_string())?;
                let pixels = buf
                    .get(..len)
                    .ok_or_else(|| "PNG 解码结果短于灰度透明所需长度".to_string())?;
                let mut out = Vec::with_capacity(pixel_count * 4);
                for px in pixels.chunks_exact(2) {
                    out.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
                }
                out
            }
            png::ColorType::Indexed => {
                return Err("PNG 索引色在规范化后仍未被展开".to_string());
            }
        };
        Ok(Self::from_rgba(id, w, h, &rgba))
    }

    /// 设置绘制参数（适配模式、着色、裁剪）。
    pub fn with_style(mut self, style: ImageStyle) -> Self {
        self.style = style;
        self
    }

    /// **仅测试用**：收养一张已有纹理（不上传自己的位图）。
    #[doc(hidden)]
    pub fn adopt_texture_for_test(&mut self, id: y901_ui::image::TextureId) {
        self.texture = Some(id);
        self.retained = false;
        self.owns_texture = false;
    }

    /// 位图尺寸。
    pub fn image_size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// 便捷：指定适配模式。
    pub fn fit(mut self, fit: ImageFit) -> Self {
        self.style.fit = fit;
        self
    }

    /// 便捷：指定着色。
    pub fn tint(mut self, color: y901_ui::Color) -> Self {
        self.style.tint = Some(color);
        self
    }
}

impl Widget for Image {
    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        Role::IMAGE
    }

    fn measure(
        &mut self,
        _m: &dyn TextMetrics,
        c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        // 按原始像素尺寸申请空间，再由约束裁剪；尺寸未知时退回约束上限
        let want = Size::new(self.width.max(1) as f32, self.height.max(1) as f32);
        c.constrain(want)
    }

    fn arrange(
        &mut self,
        rect: Rect,
        _m: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
    }

    fn flex(&self) -> y901_ui::FlexItem {
        self.item
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, _ctx: &mut EventCtx, _event: &UiEvent) -> EventResult {
        EventResult::Ignored
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if self.rect.w <= 0.0 || self.rect.h <= 0.0 {
            return;
        }
        // 惰性上传：纹理属于后端，控件只在第一次渲染时创建它。
        // 为什么不在构造时上传：构造时手里没有 `RenderCtx`（它只存在于渲染阶段）。
        let texture = match self.texture {
            Some(t) if t.is_valid() => {
                // 收养的纹理：第一次真正用到它时才 retain，而不是构造时（那时拿不到 ctx）。
                if !self.retained {
                    ctx.retain_texture(t);
                    self.retained = true;
                }
                t
            }
            _ => {
                let t = ctx.upload_texture(self.width, self.height, &self.rgba);
                self.texture = Some(t);
                self.retained = false;
                self.owns_texture = t.is_valid();
                t
            }
        };
        if !texture.is_valid() {
            // 后端不支持纹理（如还未实现 `upload_texture` 的旧版后端）。
            //
            // 这里**什么都不画**：既然能拿到有效句柄就一定会走 `draw_image`，
            // 不支持的后端会让它变成空白区域 —— 这是合理降级，不要画带误导性的框。
            return;
        }
        ctx.draw_image(self.rect, texture, self.style);
    }

    /// 告诉框架"我占用了哪张纹理"。
    ///
    /// 为什么不在 `Drop` 里释放：那时没有 `RenderCtx`，而纹理属于后端。
    /// 框架会把这些 id 堆到下一帧渲染前统一交给 `RenderCtx::release_texture`。
    fn release_textures(&mut self, out: &mut Vec<y901_ui::image::TextureId>) {
        if let Some(id) = self.texture.take() {
            // 收养的纹理只有在 render 阶段成功 retain 后才算持有一次引用；
            // 由本控件上传的纹理从上传成功起就是自己的引用。二者都未成立时
            // 不能把句柄交给后端 release，否则会提前释放其他控件共享的纹理。
            if id.is_valid() && (self.owns_texture || self.retained) {
                out.push(id);
            }
        }
        self.retained = false;
        self.owns_texture = false;
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
            .exposed(true)
            .label(self.label.clone())
            .prop("width", self.width.to_string())
            .prop("height", self.height.to_string())
            .prop("fit", format!("{:?}", self.style.fit))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use y901_render::soft::SoftBackend;
    use y901_render::MyFontEngine;
    use y901_ui::layout::LayoutCache;
    use y901_ui::{RenderCtx, Widget};

    fn soft() -> SoftBackend {
        let (cw, ch) = y901_render::cell_metrics_for(15.0);
        let cell = Size::new(cw, ch);
        let engine = MyFontEngine::new(crate::test_fonts::latin(), 15.0, cell).expect("engine");
        SoftBackend::new_headless(32, 32, Box::new(engine), cell).expect("soft")
    }

    fn arrange(image: &mut Image, metrics: &SoftBackend) {
        let mut cache = LayoutCache::new();
        image.arrange(Rect::new(0.0, 0.0, 16.0, 16.0), metrics, &mut cache);
    }

    fn encode_png(
        width: u32,
        height: u32,
        color: png::ColorType,
        depth: png::BitDepth,
        pixels: &[u8],
        palette: Option<&[u8]>,
        transparency: Option<&[u8]>,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, width, height);
            encoder.set_color(color);
            encoder.set_depth(depth);
            if let Some(palette) = palette {
                encoder.set_palette(palette.to_vec());
            }
            if let Some(transparency) = transparency {
                encoder.set_trns(transparency.to_vec());
            }
            let mut writer = encoder.write_header().expect("PNG header");
            writer.write_image_data(pixels).expect("PNG pixels");
            writer.finish().expect("PNG finish");
        }
        out
    }

    #[test]
    fn png_decodes_grayscale_and_grayscale_alpha() {
        let gray = encode_png(
            2,
            1,
            png::ColorType::Grayscale,
            png::BitDepth::Eight,
            &[10, 200],
            None,
            None,
        );
        let image = Image::from_png("gray", &gray).expect("grayscale PNG");
        assert_eq!(image.image_size(), (2, 1));
        assert_eq!(image.rgba, vec![10, 10, 10, 255, 200, 200, 200, 255]);

        let gray_alpha = encode_png(
            2,
            1,
            png::ColorType::GrayscaleAlpha,
            png::BitDepth::Eight,
            &[64, 128, 220, 32],
            None,
            None,
        );
        let image = Image::from_png("gray-alpha", &gray_alpha).expect("grayscale-alpha PNG");
        assert_eq!(image.rgba, vec![64, 64, 64, 128, 220, 220, 220, 32]);
    }

    #[test]
    fn png_decodes_indexed_palette_and_transparency() {
        let opaque = encode_png(
            2,
            1,
            png::ColorType::Indexed,
            png::BitDepth::Eight,
            &[0, 1],
            Some(&[255, 0, 0, 0, 255, 0]),
            None,
        );
        let image = Image::from_png("indexed", &opaque).expect("indexed PNG");
        assert_eq!(image.rgba, vec![255, 0, 0, 255, 0, 255, 0, 255]);

        let transparent = encode_png(
            2,
            1,
            png::ColorType::Indexed,
            png::BitDepth::Eight,
            &[0, 1],
            Some(&[255, 0, 0, 0, 255, 0]),
            Some(&[255, 128]),
        );
        let image = Image::from_png("indexed-alpha", &transparent).expect("indexed-alpha PNG");
        assert_eq!(image.rgba, vec![255, 0, 0, 255, 0, 255, 0, 128]);
    }

    #[test]
    fn png_normalizes_sixteen_bit_samples_to_eight_bit_rgba() {
        let gray = encode_png(
            2,
            1,
            png::ColorType::Grayscale,
            png::BitDepth::Sixteen,
            &[0x12, 0xFF, 0xAB, 0xCD],
            None,
            None,
        );
        let image = Image::from_png("gray16", &gray).expect("16-bit grayscale PNG");
        assert_eq!(
            image.rgba,
            vec![0x12, 0x12, 0x12, 255, 0xAB, 0xAB, 0xAB, 255]
        );

        let rgba = encode_png(
            2,
            1,
            png::ColorType::Rgba,
            png::BitDepth::Sixteen,
            &[
                0x12, 0xFF, 0x34, 0x00, 0x80, 0x01, 0xFF, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0x00, 0xFF,
                0x7F, 0x00,
            ],
            None,
            None,
        );
        let image = Image::from_png("rgba16", &rgba).expect("16-bit RGBA PNG");
        assert_eq!(
            image.rgba,
            vec![0x12, 0x34, 0x80, 0xFF, 0x00, 0xFF, 0x00, 0x7F]
        );
    }

    #[test]
    fn png_rejects_dimensions_over_the_image_limit() {
        let pixels = vec![0u8; (MAX_IMAGE_SIDE as usize + 1) * 4];
        let oversized = encode_png(
            MAX_IMAGE_SIDE + 1,
            1,
            png::ColorType::Rgba,
            png::BitDepth::Eight,
            &pixels,
            None,
            None,
        );
        let error = Image::from_png("too-wide", &oversized)
            .err()
            .expect("oversized PNG must be rejected");
        assert!(error.contains("尺寸超限"), "unexpected error: {error}");
    }

    #[test]
    fn adopted_texture_is_not_released_before_it_is_retained_by_render() {
        let mut image = Image::from_texture("icon", TextureId(42), 1, 1);
        let mut released = Vec::new();
        image.release_textures(&mut released);
        assert!(
            released.is_empty(),
            "adopted texture must not be released without a matching retain"
        );
    }

    #[test]
    fn adopted_texture_is_released_once_after_render_retains_it() {
        let mut metrics = soft();
        let texture = metrics.upload_texture(1, 1, &[255, 0, 0, 255]);
        assert!(texture.is_valid());
        let mut image = Image::from_texture("icon", texture, 1, 1);
        arrange(&mut image, &metrics);
        image.render(&mut metrics);

        let mut released = Vec::new();
        image.release_textures(&mut released);
        assert_eq!(released, vec![texture]);

        image.release_textures(&mut released);
        assert_eq!(released, vec![texture], "release must be one-shot");
    }

    #[test]
    fn uploaded_texture_is_released_once_for_owned_image() {
        let mut metrics = soft();
        let mut image = Image::from_rgba("pixel", 1, 1, &[0, 255, 0, 255]);
        arrange(&mut image, &metrics);
        image.render(&mut metrics);

        let mut released = Vec::new();
        image.release_textures(&mut released);
        assert_eq!(released.len(), 1);
        assert!(released[0].is_valid());

        image.release_textures(&mut released);
        assert_eq!(released.len(), 1, "release must be one-shot");
    }

    #[test]
    fn image_reports_the_image_role() {
        assert_eq!(
            Image::from_rgba("pixel", 1, 1, &[0, 0, 0, 255]).role(),
            Role::IMAGE
        );
    }
}
