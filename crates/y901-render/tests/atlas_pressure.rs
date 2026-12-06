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
//! `ATLAS_PRESSURE_JSON={"schema_version":2,...}`。

use y901_render::atlas_pressure::{ATLAS_PRESSURE_SCHEMA_VERSION, LIMITS};
use y901_render::{rasterize_glyph_phased, GlyphInfo, MyFontEngine};
use y901_ui::Size;

use std::cmp::Reverse;

const ATLAS_SIZE: u32 = 128;
const PX: f32 = 15.0;
const PHASES: u8 = 4;
const COLD_BATCH: usize = 4;
const STEADY_ROUNDS: usize = 3;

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

fn is_full_atlas_dirty(dirty: &[y901_render::DirtyRect], atlas_size: u32) -> bool {
    dirty
        .iter()
        .any(|r| r.x == 0 && r.y == 0 && r.width == atlas_size && r.height == atlas_size)
}

#[test]
fn atlas_pressure_hot_set_never_blanks_or_thrashes() {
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

    let mut frames = 0usize;
    let mut total_evictions = 0usize;
    let mut max_evictions_per_frame = 0usize;
    let mut max_dirty_per_frame = 0usize;
    let mut hot_dirty_rects = 0usize;
    let mut max_hot_phase_dirty_rects = 0usize;
    let mut hot_rerasterization_rects = 0usize;
    let mut max_after_cold_hot_recovery_rects = 0usize;
    let mut full_atlas_dirty_frames = 0usize;
    let mut mismatches = 0usize;
    let mut hot_relocations = 0usize;

    let mut step = 0usize;
    let total_steps = cold_slots.len().div_ceil(COLD_BATCH) * (STEADY_ROUNDS + 1);
    while step < total_steps {
        let frame = frames + 1;
        e.begin_frame();

        // 上一帧末尾已消费脏区；这里再次清空，确保下面的计数只归本帧。
        let _ = e.take_dirty();

        // 热集：每帧都“显示”。若发生驱逐，这里会重新光栅化并产生脏区。
        touch_slots(&mut e, &hot_slots, "热集", frame);
        let (_, hot_dirty) = e.take_dirty();
        hot_dirty_rects += hot_dirty.len();
        max_hot_phase_dirty_rects = max_hot_phase_dirty_rects.max(hot_dirty.len());
        hot_rerasterization_rects += hot_dirty.len();

        // 冷集：每帧轮换一批，持续把工作集压过容量。
        let start = (step * COLD_BATCH) % cold_slots.len();
        let end = (start + COLD_BATCH).min(cold_slots.len());
        let batch = &cold_slots[start..end];
        touch_slots(&mut e, batch, "冷集", frame);

        let evictions = e.evicted_last_frame();
        total_evictions += evictions;
        max_evictions_per_frame = max_evictions_per_frame.max(evictions);

        let (_, cold_dirty) = e.take_dirty();
        let dirty_rects = hot_dirty.len() + cold_dirty.len();
        max_dirty_per_frame = max_dirty_per_frame.max(dirty_rects);
        if is_full_atlas_dirty(&cold_dirty, ATLAS_SIZE) {
            full_atlas_dirty_frames += 1;
        }

        // 冷集插入后再次访问热集。若压力挤出少量热字形，这里会触发恢复并产生
        // 脏区；同时比较图集指纹，抓住“返回 Some 但像素已变空白/串字”的静默错误。
        let (frame_mismatches, frame_relocations) =
            verify_hot_fingerprints(&mut e, &expected_hot, frame);
        mismatches += frame_mismatches;
        hot_relocations += frame_relocations;
        let (_, verify_dirty) = e.take_dirty();
        if !verify_dirty.is_empty() {
            eprintln!(
                "[atlas-pressure] frame={frame} evictions={evictions} cold_dirty={} \
                 verify_dirty={} glyphs={} occupancy={:.3}",
                cold_dirty.len(),
                verify_dirty.len(),
                e.glyph_count(),
                e.occupancy()
            );
        }
        hot_rerasterization_rects += verify_dirty.len();
        max_after_cold_hot_recovery_rects =
            max_after_cold_hot_recovery_rects.max(verify_dirty.len());

        frames += 1;
        step += 1;
    }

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
        max_after_cold_hot_recovery_rects, LIMITS.max_after_cold_hot_recovery_rects_per_frame,
        "冷压力后单帧热集恢复脏区 {max_after_cold_hot_recovery_rects} 超过上界 \
         {}",
        LIMITS.max_after_cold_hot_recovery_rects_per_frame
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
    let max_full_atlas_dirty_frames = frames / 2 + LIMITS.full_atlas_dirty_frame_margin;
    assert!(
        full_atlas_dirty_frames <= max_full_atlas_dirty_frames,
        "整图重打包帧数 {} 超过上界 {}",
        full_atlas_dirty_frames,
        max_full_atlas_dirty_frames
    );
    assert!(e.occupancy() <= 1.0, "占用率超过 100%");

    let pressure_ratio = working_set_area as f64 / atlas_area as f64;
    let limits = LIMITS.to_json().dump();
    eprintln!(
        "ATLAS_PRESSURE_JSON={{\
         \"schema_version\":{ATLAS_PRESSURE_SCHEMA_VERSION},\
         \"test\":\"atlas_pressure_hot_set_never_blanks_or_thrashes\",\
         \"atlas_size\":{ATLAS_SIZE},\
         \"frames\":{frames},\
         \"hot_slots\":{},\
         \"cold_slots\":{},\
         \"cold_batch\":{COLD_BATCH},\
         \"working_set_area\":{working_set_area},\
         \"atlas_area\":{atlas_area},\
         \"pressure_ratio\":{pressure_ratio:.3},\
         \"total_evictions\":{total_evictions},\
         \"max_evictions_per_frame\":{max_evictions_per_frame},\
         \"max_dirty_rects_per_frame\":{max_dirty_per_frame},\
         \"hot_rerasterization_rects\":{hot_rerasterization_rects},\
         \"hot_phase_rerasterization_rects\":{hot_dirty_rects},\
         \"max_hot_phase_rerasterization_rects_per_frame\":{max_hot_phase_dirty_rects},\
         \"max_after_cold_hot_recovery_rects_per_frame\":{max_after_cold_hot_recovery_rects},\
         \"full_atlas_dirty_frames\":{full_atlas_dirty_frames},\
         \"hot_pixel_mismatches\":{mismatches},\
         \"hot_relocations\":{hot_relocations},\
         \"limits\":{limits}}}",
        hot_slots.len(),
        cold_slots.len()
    );
}
