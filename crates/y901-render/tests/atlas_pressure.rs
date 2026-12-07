//! M4：图集工作集超过容量时的确定性压力回归。
//!
//! 现有 `glyphs_never_vanish_when_the_atlas_fills` 只断言 `glyph()` 返回
//! `Some`，`lru_evicts_when_pressure_is_high` 只覆盖打包器层；两者都没有验证
//! “持续显示的热字形在图集里的像素仍正确”，也没有给驱逐/脏区抖动设上界。
//!
//! 本用例把工作集拆成：
//! - **热集**：每帧都显示，必须始终在缓存中且像素指纹不变；
//! - **冷集**：远大于图集容量，逐帧轮换，负责制造真实压力。
//!
//! 每个热字形在进入压力阶段前记录图集指纹。之后每帧先重放热集，再插入一批
//! 冷字形；热集阶段产生的脏区必须为 0（证明没有重光栅化），冷字形插入后
//! 再次校验热集指纹（证明没有被挤掉后静默重画或变空白）。
//!
//! 输出一行稳定的机器可读 JSON，便于门禁/证据收集：
//! `ATLAS_PRESSURE_JSON={"schema_version":3,...}`。
//!
//! v3 把每次 `take_dirty()` 的结果也纳入契约：逐帧记录 reset、AtlasUpdate/
//! 脏矩形数量、脏像素与上传字节，并断言热集回放零上传、压力阶段无静默 reset。

use y901_render::atlas_pressure::{ATLAS_PRESSURE_SCHEMA_VERSION, LIMITS};
use y901_render::{rasterize_glyph_phased, AtlasUpdate, GlyphInfo, MyFontEngine};
use y901_ui::{Json, Size};

use std::cmp::Reverse;

const ATLAS_SIZE: u32 = 128;
const PX: f32 = 15.0;
const PHASES: u8 = 4;
const DEFAULT_COLD_BATCH: usize = 4;
const DEFAULT_STEADY_ROUNDS: usize = 3;
const BYTES_PER_PIXEL: u64 = 4;
const COLD_BATCH_ENV: &str = "Y901_ATLAS_PRESSURE_COLD_BATCH";
const STEADY_ROUNDS_ENV: &str = "Y901_ATLAS_PRESSURE_STEADY_ROUNDS";

#[derive(Clone, Copy)]
struct GlyphSlot {
    ch: char,
    phase: u8,
}

#[derive(Clone, Copy)]
struct HotFingerprint {
    slot: GlyphSlot,
    atlas_x: u32,
    atlas_y: u32,
    width: u32,
    height: u32,
    hash: u64,
    ink_sum: u64,
}

fn positive_env_usize(name: &str, default: usize) -> usize {
    match std::env::var(name) {
        Ok(raw) => raw
            .trim()
            .parse::<usize>()
            .unwrap_or_else(|_| panic!("{name} 必须是正整数，实际为 {raw:?}"))
            .max(1),
        Err(std::env::VarError::NotPresent) => default,
        Err(error) => panic!("读取 {name} 失败：{error}"),
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct UploadBatch {
    reset: bool,
    atlas_updates: usize,
    dirty_pixels: u64,
    upload_bytes: u64,
    full_atlas_updates: usize,
}

impl UploadBatch {
    fn capture(e: &mut MyFontEngine, atlas_size: u32, label: &str, frame: usize) -> UploadBatch {
        let (reset, dirty) = e.take_dirty();
        let updates: Vec<AtlasUpdate> = dirty
            .into_iter()
            .map(|d| AtlasUpdate {
                x: d.x,
                y: d.y,
                w: d.width,
                h: d.height,
            })
            .collect();
        for (index, update) in updates.iter().enumerate() {
            assert!(
                update.is_in_bounds(atlas_size),
                "{label} 第 {frame} 帧 AtlasUpdate[{index}] 越界或为空：{update:?}"
            );
        }
        let full_atlas_updates = updates
            .iter()
            .filter(|u| u.x == 0 && u.y == 0 && u.w == atlas_size && u.h == atlas_size)
            .count();
        let dirty_pixels = updates
            .iter()
            .map(|u| u64::from(u.w) * u64::from(u.h))
            .sum();
        let atlas_pixels = u64::from(atlas_size) * u64::from(atlas_size);
        let upload_bytes = if reset {
            atlas_pixels * BYTES_PER_PIXEL
        } else {
            dirty_pixels * BYTES_PER_PIXEL
        };
        UploadBatch {
            reset,
            atlas_updates: updates.len(),
            dirty_pixels,
            upload_bytes,
            full_atlas_updates,
        }
    }

    fn upload_batches(self) -> usize {
        usize::from(self.reset || self.atlas_updates > 0)
    }

    fn full_atlas_upload(self) -> bool {
        self.reset || self.full_atlas_updates > 0
    }

    fn to_json(self) -> Json {
        Json::obj()
            .set("reset", self.reset)
            .set("upload_batches", self.upload_batches())
            .set("atlas_updates", self.atlas_updates)
            .set("dirty_rects", self.atlas_updates)
            .set("dirty_pixels", self.dirty_pixels)
            .set("upload_bytes", self.upload_bytes)
            .set("full_atlas_updates", self.full_atlas_updates)
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct UploadTotals {
    frames: usize,
    take_dirty_calls: usize,
    upload_batches: usize,
    reset_batches: usize,
    atlas_updates: usize,
    dirty_pixels: u64,
    upload_bytes: u64,
    full_atlas_updates: usize,
    full_atlas_upload_batches: usize,
    max_upload_batches_per_frame: usize,
    max_dirty_rects_per_frame: usize,
    max_upload_bytes_per_frame: u64,
}

impl UploadTotals {
    fn add_batch(&mut self, batch: UploadBatch) {
        self.take_dirty_calls += 1;
        self.upload_batches += batch.upload_batches();
        self.reset_batches += usize::from(batch.reset);
        self.atlas_updates += batch.atlas_updates;
        self.dirty_pixels += batch.dirty_pixels;
        self.upload_bytes += batch.upload_bytes;
        self.full_atlas_updates += batch.full_atlas_updates;
        self.full_atlas_upload_batches += usize::from(batch.full_atlas_upload());
    }

    fn record_one(&mut self, batch: UploadBatch) {
        self.frames += 1;
        self.add_batch(batch);
        self.max_upload_batches_per_frame = self
            .max_upload_batches_per_frame
            .max(batch.upload_batches());
        self.max_dirty_rects_per_frame = self.max_dirty_rects_per_frame.max(batch.atlas_updates);
        self.max_upload_bytes_per_frame = self.max_upload_bytes_per_frame.max(batch.upload_bytes);
    }

    fn record_frame(&mut self, batches: &[UploadBatch]) {
        self.frames += 1;
        let mut upload_batches = 0usize;
        let mut dirty_rects = 0usize;
        let mut upload_bytes = 0u64;
        for &batch in batches {
            self.add_batch(batch);
            upload_batches += batch.upload_batches();
            dirty_rects += batch.atlas_updates;
            upload_bytes += batch.upload_bytes;
        }
        self.max_upload_batches_per_frame = self.max_upload_batches_per_frame.max(upload_batches);
        self.max_dirty_rects_per_frame = self.max_dirty_rects_per_frame.max(dirty_rects);
        self.max_upload_bytes_per_frame = self.max_upload_bytes_per_frame.max(upload_bytes);
    }

    fn to_json(self) -> Json {
        Json::obj()
            .set("frames", self.frames)
            .set("take_dirty_calls", self.take_dirty_calls)
            .set("upload_batches", self.upload_batches)
            .set("reset_batches", self.reset_batches)
            .set("atlas_updates", self.atlas_updates)
            .set("dirty_rects", self.atlas_updates)
            .set("dirty_pixels", self.dirty_pixels)
            .set("upload_bytes", self.upload_bytes)
            .set("full_atlas_updates", self.full_atlas_updates)
            .set("full_atlas_upload_batches", self.full_atlas_upload_batches)
            .set(
                "max_upload_batches_per_frame",
                self.max_upload_batches_per_frame,
            )
            .set("max_dirty_rects_per_frame", self.max_dirty_rects_per_frame)
            .set(
                "max_upload_bytes_per_frame",
                self.max_upload_bytes_per_frame,
            )
    }
}

#[derive(Clone, Copy, Debug)]
struct FrameUploads {
    frame: usize,
    hot: UploadBatch,
    cold: UploadBatch,
    verify: UploadBatch,
}

impl FrameUploads {
    fn to_json(self) -> Json {
        let batches = [self.hot, self.cold, self.verify];
        let mut upload_batches = 0usize;
        let mut reset_batches = 0usize;
        let mut atlas_updates = 0usize;
        let mut dirty_pixels = 0u64;
        let mut upload_bytes = 0u64;
        let mut full_atlas_updates = 0usize;
        for batch in batches {
            upload_batches += batch.upload_batches();
            reset_batches += usize::from(batch.reset);
            atlas_updates += batch.atlas_updates;
            dirty_pixels += batch.dirty_pixels;
            upload_bytes += batch.upload_bytes;
            full_atlas_updates += batch.full_atlas_updates;
        }
        Json::obj()
            .set("frame", self.frame)
            .set("hot", self.hot.to_json())
            .set("cold", self.cold.to_json())
            .set("verify", self.verify.to_json())
            .set(
                "total",
                Json::obj()
                    .set("take_dirty_calls", 3)
                    .set("upload_batches", upload_batches)
                    .set("reset_batches", reset_batches)
                    .set("atlas_updates", atlas_updates)
                    .set("dirty_rects", atlas_updates)
                    .set("dirty_pixels", dirty_pixels)
                    .set("upload_bytes", upload_bytes)
                    .set("full_atlas_updates", full_atlas_updates),
            )
    }
}

fn engine() -> MyFontEngine {
    let data = y901_render::load_font(&y901_render::default_test_font_path()).expect("测试字体");
    let (cw, ch) = y901_render::cell_metrics_for(PX);
    MyFontEngine::with_atlas_size(data, PX, Size::new(cw, ch), ATLAS_SIZE).expect("字形引擎")
}

fn slot_padded_area(font_data: &[u8], slot: GlyphSlot) -> Option<u64> {
    let bmp = rasterize_glyph_phased(font_data, slot.ch, PX, slot.phase)?;
    if bmp.coverage.iter().all(|c| *c == 0) {
        return None;
    }
    Some(u64::from(bmp.width.max(1) + 1) * u64::from(bmp.height.max(1) + 1))
}

fn supported_slots(font_data: &[u8], chars: &[char]) -> Vec<GlyphSlot> {
    let mut slots = Vec::new();
    for &ch in chars {
        for phase in 0..PHASES {
            let slot = GlyphSlot { ch, phase };
            if slot_padded_area(font_data, slot).is_some() {
                slots.push(slot);
            }
        }
    }
    slots
}

fn atlas_hash(atlas: &[u8], atlas_size: u32, info: &GlyphInfo) -> u64 {
    // FNV-1a：只比较 RGB 中的一个通道；三通道在引擎里始终相同。
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let stride = atlas_size as usize * 4;
    for y in 0..info.height as usize {
        for x in 0..info.width as usize {
            let i = (info.atlas_y as usize + y) * stride + (info.atlas_x as usize + x) * 4;
            hash ^= u64::from(atlas[i]);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

fn atlas_ink_sum(atlas: &[u8], atlas_size: u32, info: &GlyphInfo) -> u64 {
    let stride = atlas_size as usize * 4;
    let mut sum = 0u64;
    for y in 0..info.height as usize {
        for x in 0..info.width as usize {
            let i = (info.atlas_y as usize + y) * stride + (info.atlas_x as usize + x) * 4;
            sum += u64::from(atlas[i]);
        }
    }
    sum
}

fn capture_hot_fingerprints(e: &mut MyFontEngine, hot_slots: &[GlyphSlot]) -> Vec<HotFingerprint> {
    let mut fingerprints = Vec::with_capacity(hot_slots.len());
    for &slot in hot_slots {
        let (atlas_x, atlas_y, width, height, info) = {
            let info = e
                .glyph_phased(slot.ch, slot.phase)
                .unwrap_or_else(|| panic!("热字形 {:?} p{} 首次入图集失败", slot.ch, slot.phase))
                .clone();
            (info.atlas_x, info.atlas_y, info.width, info.height, info)
        };
        fingerprints.push(HotFingerprint {
            slot,
            atlas_x,
            atlas_y,
            width,
            height,
            hash: atlas_hash(e.atlas(), e.atlas_size(), &info),
            ink_sum: atlas_ink_sum(e.atlas(), e.atlas_size(), &info),
        });
    }
    fingerprints
}

fn verify_hot_fingerprints(
    e: &mut MyFontEngine,
    fingerprints: &[HotFingerprint],
    frame: usize,
) -> (usize, usize) {
    let mut mismatches = 0usize;
    let mut relocations = 0usize;
    for fp in fingerprints {
        let info = e
            .glyph_phased(fp.slot.ch, fp.slot.phase)
            .unwrap_or_else(|| {
                panic!(
                    "第 {frame} 帧热字形 {:?} p{} 静默消失",
                    fp.slot.ch, fp.slot.phase
                )
            })
            .clone();
        let hash = atlas_hash(e.atlas(), e.atlas_size(), &info);
        let ink = atlas_ink_sum(e.atlas(), e.atlas_size(), &info);
        assert!(
            ink > 0,
            "第 {frame} 帧热字形 {:?} p{} 的图集像素被清零",
            fp.slot.ch,
            fp.slot.phase
        );
        if (info.atlas_x, info.atlas_y) != (fp.atlas_x, fp.atlas_y) {
            relocations += 1;
        }
        if hash != fp.hash
            || ink != fp.ink_sum
            || (info.width, info.height) != (fp.width, fp.height)
        {
            mismatches += 1;
        }
    }
    (mismatches, relocations)
}

fn touch_slots(e: &mut MyFontEngine, slots: &[GlyphSlot], label: &str, frame: usize) {
    for &slot in slots {
        assert!(
            e.glyph_phased(slot.ch, slot.phase).is_some(),
            "第 {frame} 帧 {label} 字形 {:?} p{} 入图集失败",
            slot.ch,
            slot.phase
        );
    }
}

#[test]
fn atlas_pressure_hot_set_never_blanks_or_thrashes() {
    let cold_batch = positive_env_usize(COLD_BATCH_ENV, DEFAULT_COLD_BATCH);
    let steady_rounds = positive_env_usize(STEADY_ROUNDS_ENV, DEFAULT_STEADY_ROUNDS);
    let font_data =
        y901_render::load_font(&y901_render::default_test_font_path()).expect("测试字体");

    // 宽字形 + 全部 4 个相位。32 个槽足以在 128² 图集里常驻，同时给冷集留下压力空间。
    let hot_chars = ['M', 'W', 'H', 'Q', 'B', 'R', 'A', 'E'];
    let hot_slots = supported_slots(&font_data, &hot_chars);
    assert_eq!(
        hot_slots.len(),
        hot_chars.len() * PHASES as usize,
        "热集字符必须全部支持 4 个相位"
    );

    // 冷集使用大写字母与数字（去重热字符），避免标点的极端高低差把
    // Skyline 碎片放大到失真；每项 4 个相位，使工作集仍显著超容量。
    let cold_chars: Vec<char> = ('A'..='Z')
        .chain('0'..='9')
        .filter(|ch| !hot_chars.contains(ch))
        .collect();
    let mut cold_slots = supported_slots(&font_data, &cold_chars);
    cold_slots.sort_by_key(|slot| Reverse(slot_padded_area(&font_data, *slot).expect("冷集槽")));
    assert!(
        cold_slots.len() >= 100,
        "冷集槽数不足，压力场景无效：{}",
        cold_slots.len()
    );

    let hot_area: u64 = hot_slots
        .iter()
        .map(|slot| slot_padded_area(&font_data, *slot).expect("热集槽"))
        .sum();
    let cold_area: u64 = cold_slots
        .iter()
        .map(|slot| slot_padded_area(&font_data, *slot).expect("冷集槽"))
        .sum();
    let working_set_area = hot_area + cold_area;
    let atlas_area = u64::from(ATLAS_SIZE) * u64::from(ATLAS_SIZE);
    assert!(
        working_set_area > atlas_area,
        "工作集 {working_set_area}px 未超过图集容量 {atlas_area}px，无法形成压力"
    );

    let mut e = engine();
    assert_eq!(e.atlas_dim(), ATLAS_SIZE);

    // 预热：只装热集，记下每个字形在图集里的像素指纹。
    e.begin_frame();
    touch_slots(&mut e, &hot_slots, "预热", 0);
    let _ = e.take_dirty();
    let expected_hot = capture_hot_fingerprints(&mut e, &hot_slots);
    let _ = e.take_dirty();
    assert_eq!(
        e.pending_dirty_len(),
        0,
        "预热后仍有未消费脏区，压力阶段计数会被污染"
    );

    let mut frames = 0usize;
    let mut total_evictions = 0usize;
    let mut max_evictions_per_frame = 0usize;
    let mut full_atlas_dirty_frames = 0usize;
    let mut mismatches = 0usize;
    let mut hot_relocations = 0usize;
    let mut hot_uploads = UploadTotals::default();
    let mut cold_uploads = UploadTotals::default();
    let mut verify_uploads = UploadTotals::default();
    let mut frame_uploads_total = UploadTotals::default();
    let mut frame_uploads = Vec::new();

    let mut step = 0usize;
    let total_steps = cold_slots.len().div_ceil(cold_batch) * (steady_rounds + 1);
    while step < total_steps {
        let frame = frames + 1;
        e.begin_frame();
        assert_eq!(
            e.pending_dirty_len(),
            0,
            "第 {frame} 帧开始仍有未消费脏区，上一帧有上传证据泄漏"
        );

        // 热集：每帧都“显示”。若发生驱逐，这里会重新光栅化并产生脏区。
        touch_slots(&mut e, &hot_slots, "热集", frame);
        let hot = UploadBatch::capture(&mut e, ATLAS_SIZE, "hot_replay", frame);
        hot_uploads.record_one(hot);

        // 冷集：每帧轮换一批，持续把工作集压过容量。
        let start = (step * cold_batch) % cold_slots.len();
        let end = (start + cold_batch).min(cold_slots.len());
        let batch = &cold_slots[start..end];
        touch_slots(&mut e, batch, "冷集", frame);

        let evictions = e.evicted_last_frame();
        total_evictions += evictions;
        max_evictions_per_frame = max_evictions_per_frame.max(evictions);

        let cold = UploadBatch::capture(&mut e, ATLAS_SIZE, "cold_insert", frame);
        cold_uploads.record_one(cold);

        // 冷集插入后再次访问热集。若压力挤出少量热字形，这里会触发恢复并产生
        // 脏区；同时比较图集指纹，抓住“返回 Some 但像素已变空白/串字”的静默错误。
        let (frame_mismatches, frame_relocations) =
            verify_hot_fingerprints(&mut e, &expected_hot, frame);
        mismatches += frame_mismatches;
        hot_relocations += frame_relocations;
        let verify = UploadBatch::capture(&mut e, ATLAS_SIZE, "hot_verify", frame);
        verify_uploads.record_one(verify);

        let frame_batches = [hot, cold, verify];
        frame_uploads_total.record_frame(&frame_batches);
        if frame_batches.iter().any(|batch| batch.full_atlas_upload()) {
            full_atlas_dirty_frames += 1;
        }
        if verify.atlas_updates > 0 {
            eprintln!(
                "[atlas-pressure] frame={frame} evictions={evictions} cold_dirty={} \
                 verify_dirty={} glyphs={} occupancy={:.3}",
                cold.atlas_updates,
                verify.atlas_updates,
                e.glyph_count(),
                e.occupancy()
            );
        }
        frame_uploads.push(FrameUploads {
            frame,
            hot,
            cold,
            verify,
        });
        assert_eq!(e.pending_dirty_len(), 0, "第 {frame} 帧结束仍有未消费脏区");

        frames += 1;
        step += 1;
    }

    let hot_dirty_rects = hot_uploads.atlas_updates;
    let max_hot_phase_dirty_rects = hot_uploads.max_dirty_rects_per_frame;
    let max_after_cold_hot_recovery_rects = verify_uploads.max_dirty_rects_per_frame;
    let hot_rerasterization_rects = hot_uploads.atlas_updates + verify_uploads.atlas_updates;
    let max_dirty_per_frame = frame_uploads_total.max_dirty_rects_per_frame;
    assert_eq!(frame_uploads.len(), frames, "逐帧上传证据数量不一致");
    assert_eq!(hot_uploads.take_dirty_calls, frames);
    assert_eq!(cold_uploads.take_dirty_calls, frames);
    assert_eq!(verify_uploads.take_dirty_calls, frames);
    assert_eq!(
        frame_uploads_total.take_dirty_calls,
        frames * 3,
        "每帧必须恰好消费 hot/cold/verify 三个 take_dirty 批次"
    );
    assert_eq!(
        mismatches, 0,
        "热集图集指纹发生变化：{mismatches} 个槽被改写或搬移"
    );
    assert_eq!(
        hot_dirty_rects, LIMITS.max_hot_phase_rerasterization_rects,
        "热集阶段重光栅化脏区 {hot_dirty_rects} 超过上界 {}",
        LIMITS.max_hot_phase_rerasterization_rects
    );
    assert_eq!(
        hot_uploads.upload_batches, 0,
        "热集回放产生了 {} 个非空上传批次",
        hot_uploads.upload_batches
    );
    assert_eq!(hot_uploads.reset_batches, 0, "热集回放产生了整图 reset");
    assert_eq!(
        hot_uploads.upload_bytes, 0,
        "热集回放上传了 {} 字节",
        hot_uploads.upload_bytes
    );
    assert_eq!(
        max_after_cold_hot_recovery_rects, LIMITS.max_after_cold_hot_recovery_rects_per_frame,
        "冷压力后单帧热集恢复脏区 {max_after_cold_hot_recovery_rects} 超过上界 \
         {}",
        LIMITS.max_after_cold_hot_recovery_rects_per_frame
    );
    assert_eq!(
        verify_uploads.upload_batches, 0,
        "冷集后热集校验产生了 {} 个非空上传批次",
        verify_uploads.upload_batches
    );
    assert_eq!(
        verify_uploads.upload_bytes, 0,
        "冷集后热集校验上传了 {} 字节",
        verify_uploads.upload_bytes
    );
    assert!(
        cold_uploads.upload_batches > 0,
        "冷集插入没有产生任何上传批次，压力场景无效"
    );
    assert!(
        cold_uploads.atlas_updates > 0,
        "冷集插入没有产生任何脏矩形，压力场景无效"
    );
    assert!(
        cold_uploads.upload_bytes > 0,
        "冷集插入没有产生任何上传字节，压力场景无效"
    );
    assert_eq!(
        frame_uploads_total.upload_batches, cold_uploads.upload_batches,
        "除冷集插入外不应有上传批次"
    );
    assert_eq!(
        frame_uploads_total.atlas_updates, cold_uploads.atlas_updates,
        "除冷集插入外不应有 AtlasUpdate"
    );
    assert_eq!(
        frame_uploads_total.upload_bytes, cold_uploads.upload_bytes,
        "除冷集插入外不应有上传字节"
    );
    assert!(
        total_evictions > 0,
        "整个压力阶段没有驱逐，工作集/容量配置无效"
    );
    assert!(
        max_evictions_per_frame <= LIMITS.max_evictions_per_frame,
        "单帧驱逐 {} 超过上界 {}",
        max_evictions_per_frame,
        LIMITS.max_evictions_per_frame
    );
    assert!(
        max_dirty_per_frame <= LIMITS.max_dirty_rects_per_frame,
        "单帧脏区 {} 超过上界 {}",
        max_dirty_per_frame,
        LIMITS.max_dirty_rects_per_frame
    );
    assert!(
        cold_uploads.max_upload_batches_per_frame <= LIMITS.max_upload_batches_per_frame,
        "冷集单帧上传批次 {} 超过上界 {}",
        cold_uploads.max_upload_batches_per_frame,
        LIMITS.max_upload_batches_per_frame
    );
    assert!(
        cold_uploads.max_dirty_rects_per_frame <= LIMITS.max_dirty_rects_per_frame,
        "冷集单帧脏区 {} 超过上界 {}",
        cold_uploads.max_dirty_rects_per_frame,
        LIMITS.max_dirty_rects_per_frame
    );
    assert!(
        cold_uploads.max_upload_bytes_per_frame <= LIMITS.max_upload_bytes_per_frame,
        "冷集单帧上传字节 {} 超过上界 {}",
        cold_uploads.max_upload_bytes_per_frame,
        LIMITS.max_upload_bytes_per_frame
    );
    assert!(
        frame_uploads_total.max_upload_batches_per_frame <= LIMITS.max_upload_batches_per_frame,
        "单帧非空上传批次 {} 超过上界 {}",
        frame_uploads_total.max_upload_batches_per_frame,
        LIMITS.max_upload_batches_per_frame
    );
    assert!(
        frame_uploads_total.max_upload_bytes_per_frame <= LIMITS.max_upload_bytes_per_frame,
        "单帧上传字节 {} 超过上界 {}",
        frame_uploads_total.max_upload_bytes_per_frame,
        LIMITS.max_upload_bytes_per_frame
    );
    assert_eq!(
        frame_uploads_total.reset_batches, 0,
        "压力阶段 reset 批次数必须为 0（LIMITS.max_reset_batches={}）",
        LIMITS.max_reset_batches
    );
    let max_full_atlas_dirty_frames = frames / 2 + LIMITS.full_atlas_dirty_frame_margin;
    assert!(
        full_atlas_dirty_frames <= max_full_atlas_dirty_frames,
        "整图重打包帧数 {} 超过上界 {}",
        full_atlas_dirty_frames,
        max_full_atlas_dirty_frames
    );
    assert!(e.occupancy() <= 1.0, "占用率超过 100%");

    let pressure_ratio = (working_set_area as f64 / atlas_area as f64 * 1000.0).round() / 1000.0;
    let scenarios = Json::obj()
        .set("hot_replay", hot_uploads.to_json())
        .set("cold_insert", cold_uploads.to_json())
        .set("hot_verify", verify_uploads.to_json())
        .set("frame_total", frame_uploads_total.to_json());
    let evidence = Json::Arr(
        frame_uploads
            .into_iter()
            .map(FrameUploads::to_json)
            .collect(),
    );
    let json = Json::obj()
        .set("schema_version", ATLAS_PRESSURE_SCHEMA_VERSION)
        .set("test", "atlas_pressure_hot_set_never_blanks_or_thrashes")
        .set("atlas_size", ATLAS_SIZE)
        .set("frames", frames)
        .set("hot_slots", hot_slots.len())
        .set("cold_slots", cold_slots.len())
        .set("cold_batch", cold_batch)
        .set("steady_rounds", steady_rounds)
        .set("working_set_area", working_set_area)
        .set("atlas_area", atlas_area)
        .set("pressure_ratio", pressure_ratio)
        .set("total_evictions", total_evictions)
        .set("max_evictions_per_frame", max_evictions_per_frame)
        .set("max_dirty_rects_per_frame", max_dirty_per_frame)
        .set("hot_rerasterization_rects", hot_rerasterization_rects)
        .set("hot_phase_rerasterization_rects", hot_dirty_rects)
        .set(
            "max_hot_phase_rerasterization_rects_per_frame",
            max_hot_phase_dirty_rects,
        )
        .set(
            "max_after_cold_hot_recovery_rects_per_frame",
            max_after_cold_hot_recovery_rects,
        )
        .set("full_atlas_dirty_frames", full_atlas_dirty_frames)
        .set("hot_pixel_mismatches", mismatches)
        .set("hot_relocations", hot_relocations)
        .set("take_dirty_calls", frame_uploads_total.take_dirty_calls)
        .set("upload_batches", frame_uploads_total.upload_batches)
        .set("reset_batches", frame_uploads_total.reset_batches)
        .set("atlas_updates", frame_uploads_total.atlas_updates)
        .set("dirty_pixels", frame_uploads_total.dirty_pixels)
        .set("upload_bytes", frame_uploads_total.upload_bytes)
        .set(
            "full_atlas_upload_batches",
            frame_uploads_total.full_atlas_upload_batches,
        )
        .set(
            "max_upload_batches_per_frame",
            frame_uploads_total.max_upload_batches_per_frame,
        )
        .set(
            "max_upload_bytes_per_frame",
            frame_uploads_total.max_upload_bytes_per_frame,
        )
        .set("scenarios", scenarios)
        .set("frame_evidence", evidence)
        .set("limits", LIMITS.to_json());
    eprintln!("ATLAS_PRESSURE_JSON={}", json.dump());
}
