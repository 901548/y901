//! XInput2（XI2）2.2+ 触控事件的私有协议闭环。
//!
//! 只覆盖 Y901 当前需要的子集：版本协商、在主窗口上选择
//! `TouchBegin`/`TouchUpdate`/`TouchEnd`、解码固定字段，以及把多触点序列
//! 归一化为 `y901_runtime::RawEvent::Pointer*`。
//!
//! 这里不处理 `TouchOwnership`，也不支持笔设备分类；原生弹层继续走
//! 指针模拟路径。真实触摸硬件、驱动手势与多设备热插拔仍未验收；这些
//! 协议解析与状态机单测用于固定线格式和 fail-closed 行为。

use std::collections::BTreeMap;

use y901_runtime::RawEvent;
use y901_ui::{Modifiers, MouseButton, PointerId, PointerKind};

/// `XIQueryVersion`（XI2 minor opcode）。
const XI_QUERY_VERSION: u8 = 47;
/// `XISelectEvents`（XI2 minor opcode）。
const XI_SELECT_EVENTS: u8 = 46;
/// 选择所有 master 设备；事件里的 `sourceid` 指向实际 slave 设备。
const XI_ALL_MASTER_DEVICES: u16 = 1;
/// TouchBegin / TouchUpdate / TouchEnd 的事件码。
const XI_TOUCH_BEGIN: u16 = 18;
const XI_TOUCH_UPDATE: u16 = 19;
const XI_TOUCH_END: u16 = 20;
/// TouchBegin/Update/End 必须同时选择；不选择 TouchOwnership，只接收当前
/// owner 的触控序列。
const XI_TOUCH_MASK: u32 = (1 << 18) | (1 << 19) | (1 << 20);
/// TouchBegin/Update/End 的固定字段长度（不包含 button/valuator mask 与轴值）。
const TOUCH_FIXED_BYTES: usize = 80;
/// GenericEvent 头的固定长度。
const GENERIC_EVENT_HEAD_BYTES: usize = 32;
/// 协议支持的最高 XI2 版本；2.2 才引入触控事件语义。
pub(crate) const XI2_VERSION_MAJOR: u16 = 2;
pub(crate) const XI2_VERSION_MINOR: u16 = 2;

/// 编码 `XIQueryVersion` 请求（XI2 minor opcode 47）。
///
/// 线格式（8 字节 = 2 个单位）：
/// `[major_opcode, 47, length=2, major:u16, minor:u16]`。
pub(crate) fn encode_query_version(major_opcode: u8, major: u16, minor: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    out.push(major_opcode);
    out.push(XI_QUERY_VERSION);
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&major.to_le_bytes());
    out.extend_from_slice(&minor.to_le_bytes());
    out
}

/// 编码 `XISelectEvents` 请求（XI2 minor opcode 46），在 `window` 上为
/// `XIAllMasterDevices` 选择 TouchBegin/Update/End。
///
/// 线格式（20 字节 = 5 个单位）：
/// ```text
/// 0     : major opcode
/// 1     : 46 (XISelectEvents)
/// 2-3   : length = 5
/// 4-7   : window
/// 8-9   : num_mask = 1
/// 10-11 : pad
/// 12-13 : deviceid = XIAllMasterDevices (1)
/// 14-15 : mask_len = 1
/// 16-19 : touch event mask
/// ```
pub(crate) fn encode_select_touch(major_opcode: u8, window: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(20);
    out.push(major_opcode);
    out.push(XI_SELECT_EVENTS);
    out.extend_from_slice(&5u16.to_le_bytes());
    out.extend_from_slice(&window.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&XI_ALL_MASTER_DEVICES.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&XI_TOUCH_MASK.to_le_bytes());
    out
}

/// 解析 `XIQueryVersion` 响应中的 `(major, minor)`。
///
/// 响应布局：byte0 = 1，byte8..10 = major，byte10..12 = minor。非 Reply
/// 或长度不足时返回 `None`。
pub(crate) fn parse_query_version_reply(head: &[u8; 32]) -> Option<(u16, u16)> {
    if head[0] != 1 {
        return None;
    }
    Some((
        u16::from_le_bytes([head[8], head[9]]),
        u16::from_le_bytes([head[10], head[11]]),
    ))
}

/// XI2 触控事件类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Xi2TouchKind {
    /// `TouchBegin`
    Begin,
    /// `TouchUpdate`
    Update,
    /// `TouchEnd`
    End,
}

/// 解码后的 XI2 触控事件（仅保留 Y901 需要的字段）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Xi2TouchEvent {
    pub(crate) kind: Xi2TouchKind,
    pub(crate) sequence: u16,
    pub(crate) device_id: u16,
    pub(crate) source_id: u16,
    pub(crate) touch_id: u32,
    pub(crate) event: u32,
    pub(crate) event_x: i32,
    pub(crate) event_y: i32,
    pub(crate) mods_effective: u32,
}

fn bytes_at<'a>(head: &'a [u8], extra: &'a [u8], offset: usize, len: usize) -> Option<&'a [u8]> {
    if offset.checked_add(len)? > head.len().checked_add(extra.len())? {
        return None;
    }
    if offset < GENERIC_EVENT_HEAD_BYTES {
        let end = offset.checked_add(len)?;
        if end <= GENERIC_EVENT_HEAD_BYTES {
            return head.get(offset..end);
        }
        return None;
    }
    let local = offset.checked_sub(GENERIC_EVENT_HEAD_BYTES)?;
    extra.get(local..local.checked_add(len)?)
}

fn u16_at(head: &[u8], extra: &[u8], offset: usize) -> Option<u16> {
    let bytes = bytes_at(head, extra, offset, 2)?;
    Some(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn u32_at(head: &[u8], extra: &[u8], offset: usize) -> Option<u32> {
    let bytes = bytes_at(head, extra, offset, 4)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn i32_at(head: &[u8], extra: &[u8], offset: usize) -> Option<i32> {
    let bytes = bytes_at(head, extra, offset, 4)?;
    Some(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// 解码一个 XI2 TouchBegin/TouchUpdate/TouchEnd GenericEvent。
///
/// `head` 是 32 字节 GenericEvent 头，`extra` 是 `length × 4` 字节附加数据。
/// 只有 response type、扩展 opcode、event type、声明长度以及
/// button/valuator/axis 负载都结构一致时才返回事件；其余情况 fail closed。
pub(crate) fn decode_touch_event(
    head: &[u8],
    extra: &[u8],
    expected_extension: u8,
) -> Option<Xi2TouchEvent> {
    if head.len() != GENERIC_EVENT_HEAD_BYTES || head[0] != 35 || head[1] != expected_extension {
        return None;
    }
    let total = GENERIC_EVENT_HEAD_BYTES.checked_add(extra.len())?;
    let declared_words = u32_at(head, extra, 4)? as usize;
    if declared_words.checked_mul(4)? != extra.len() || total < TOUCH_FIXED_BYTES {
        return None;
    }
    let kind = match u16_at(head, extra, 8)? {
        XI_TOUCH_BEGIN => Xi2TouchKind::Begin,
        XI_TOUCH_UPDATE => Xi2TouchKind::Update,
        XI_TOUCH_END => Xi2TouchKind::End,
        _ => return None,
    };
    let sequence = u16_at(head, extra, 2)?;
    let device_id = u16_at(head, extra, 10)?;
    let touch_id = u32_at(head, extra, 16)?;
    let event = u32_at(head, extra, 24)?;
    let event_x = i32_at(head, extra, 40)?;
    let event_y = i32_at(head, extra, 44)?;
    let buttons_len = u16_at(head, extra, 48)? as usize;
    let valuators_len = u16_at(head, extra, 50)? as usize;
    let source_id = u16_at(head, extra, 52)?;
    let mods_effective = u32_at(head, extra, 72)?;

    let buttons_bytes = buttons_len.checked_mul(4)?;
    let valuator_mask_start = TOUCH_FIXED_BYTES.checked_add(buttons_bytes)?;
    let valuators_bytes = valuators_len.checked_mul(4)?;
    let masks_end = valuator_mask_start.checked_add(valuators_bytes)?;
    if masks_end > total {
        return None;
    }
    let mut axis_count = 0usize;
    for index in 0..valuators_len {
        let word_offset = valuator_mask_start.checked_add(index.checked_mul(4)?)?;
        let word = u32_at(head, extra, word_offset)?;
        axis_count = axis_count.checked_add(word.count_ones() as usize)?;
    }
    let axis_end = masks_end.checked_add(axis_count.checked_mul(8)?)?;
    if axis_end != total {
        return None;
    }

    Some(Xi2TouchEvent {
        kind,
        sequence,
        device_id,
        source_id,
        touch_id,
        event,
        event_x,
        event_y,
        mods_effective,
    })
}

/// 一条触控序列的稳定身份：master device、slave source 与 touch id
/// 共同标识一个触点，避免多个从设备复用相同 touch id 时互相覆盖。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct TouchKey {
    pub(crate) device_id: u16,
    pub(crate) source_id: u16,
    pub(crate) touch_id: u32,
}

#[derive(Clone, Copy)]
struct TouchPoint {
    pointer: PointerId,
    x: f32,
    y: f32,
}

/// 多触点生命周期状态机。
///
/// 只接受每个触点严格的 Begin → Update* → End 顺序；重复的 Begin、未配对
/// 的 Update/End 以及非有限坐标均忽略（fail closed）。取消时按分配的
/// `PointerId` 升序稳定输出，保证重复运行顺序一致。
#[derive(Default)]
pub(crate) struct TouchTracker {
    active: BTreeMap<TouchKey, TouchPoint>,
    next_pointer: u64,
}

impl TouchTracker {
    /// 分配一个非零且当前未占用的 `PointerId`。
    fn allocate_pointer(&mut self) -> PointerId {
        loop {
            let raw = self.next_pointer.max(1);
            self.next_pointer = raw.wrapping_add(1).max(1);
            if !self.active.values().any(|point| point.pointer.raw() == raw) {
                return PointerId::new(raw);
            }
        }
    }

    /// 处理 TouchBegin；重复触点或非有限坐标不产生事件。
    pub(crate) fn begin(
        &mut self,
        key: TouchKey,
        x: f32,
        y: f32,
        mods: Modifiers,
    ) -> Option<RawEvent> {
        if !x.is_finite() || !y.is_finite() || self.active.contains_key(&key) {
            return None;
        }
        let pointer = self.allocate_pointer();
        self.active.insert(key, TouchPoint { pointer, x, y });
        Some(RawEvent::PointerDown {
            pointer,
            kind: PointerKind::Touch,
            x,
            y,
            button: MouseButton::Left,
            mods,
        })
    }

    /// 处理 TouchUpdate；未登记触点或非有限坐标不产生事件。
    pub(crate) fn update(&mut self, key: TouchKey, x: f32, y: f32) -> Option<RawEvent> {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        let point = self.active.get_mut(&key)?;
        point.x = x;
        point.y = y;
        Some(RawEvent::PointerMove {
            pointer: point.pointer,
            kind: PointerKind::Touch,
            x,
            y,
        })
    }

    /// 处理 TouchEnd；未登记触点不产生事件。结束坐标非法时沿用最后已知位置，
    /// 避免把一个真实结束的触点永久留在 active 集合里。
    pub(crate) fn end(
        &mut self,
        key: TouchKey,
        x: f32,
        y: f32,
        mods: Modifiers,
    ) -> Option<RawEvent> {
        let point = self.active.remove(&key)?;
        let (x, y) = if x.is_finite() && y.is_finite() {
            (x, y)
        } else {
            (point.x, point.y)
        };
        Some(RawEvent::PointerUp {
            pointer: point.pointer,
            kind: PointerKind::Touch,
            x,
            y,
            button: MouseButton::Left,
            mods,
        })
    }

    /// 取消全部活动触点并清空状态；按 `PointerId` 升序稳定输出。
    pub(crate) fn cancel_all(&mut self) -> Vec<RawEvent> {
        let mut points: Vec<TouchPoint> = std::mem::take(&mut self.active).into_values().collect();
        points.sort_by_key(|point| point.pointer.raw());
        points
            .into_iter()
            .map(|point| RawEvent::PointerCancel {
                pointer: point.pointer,
                kind: PointerKind::Touch,
                x: point.x,
                y: point.y,
            })
            .collect()
    }

    /// 当前是否有活动触点。
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.active.is_empty()
    }
}

/// 把 XI2 `FP1616` 坐标换算为逻辑像素。
pub(crate) fn fp1616_to_f32(value: i32) -> f32 {
    (value as f64 / 65536.0) as f32
}

/// 从 XI2 `ModifierInfo.effective` 提取框架修饰键。
///
/// XI2 修饰位与 core `state` 的低 16 位一致：Shift=bit0、Control=bit2、
/// Mod1(Alt)=bit3。
pub(crate) fn modifiers_from_effective(effective: u32) -> Modifiers {
    crate::keys::modifiers_from_state((effective & 0xFFFF) as u16)
}

/// 构造一份最小（无 button/valuator 负载）Touch 测试包，供协议与连接层单测
/// 共用。返回 `(32 字节 GenericEvent 头, length × 4 字节附加数据)`。
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn test_touch_packet(
    extension: u8,
    kind: Xi2TouchKind,
    sequence: u16,
    device_id: u16,
    source_id: u16,
    touch_id: u32,
    event: u32,
    event_x: i32,
    event_y: i32,
    effective_mods: u32,
) -> ([u8; 32], Vec<u8>) {
    let mut bytes = [0u8; TOUCH_FIXED_BYTES];
    bytes[0] = 35;
    bytes[1] = extension;
    bytes[2..4].copy_from_slice(&sequence.to_le_bytes());
    bytes[4..8].copy_from_slice(&12u32.to_le_bytes());
    let event_type = match kind {
        Xi2TouchKind::Begin => XI_TOUCH_BEGIN,
        Xi2TouchKind::Update => XI_TOUCH_UPDATE,
        Xi2TouchKind::End => XI_TOUCH_END,
    };
    bytes[8..10].copy_from_slice(&event_type.to_le_bytes());
    bytes[10..12].copy_from_slice(&device_id.to_le_bytes());
    bytes[16..20].copy_from_slice(&touch_id.to_le_bytes());
    bytes[24..28].copy_from_slice(&event.to_le_bytes());
    bytes[40..44].copy_from_slice(&event_x.to_le_bytes());
    bytes[44..48].copy_from_slice(&event_y.to_le_bytes());
    bytes[52..54].copy_from_slice(&source_id.to_le_bytes());
    bytes[72..76].copy_from_slice(&effective_mods.to_le_bytes());
    let mut head = [0u8; 32];
    head.copy_from_slice(&bytes[..32]);
    (head, bytes[32..].to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(device_id: u16, source_id: u16, touch_id: u32) -> TouchKey {
        TouchKey {
            device_id,
            source_id,
            touch_id,
        }
    }

    #[test]
    fn encode_query_version_uses_exact_wire_layout() {
        assert_eq!(
            encode_query_version(0x40, 2, 2),
            vec![0x40, 47, 2, 0, 2, 0, 2, 0]
        );
    }

    #[test]
    fn encode_select_touch_uses_exact_wire_layout() {
        assert_eq!(
            encode_select_touch(0x40, 0x1234_5678),
            vec![
                0x40, 46, 5, 0, 0x78, 0x56, 0x34, 0x12, 1, 0, 0, 0, 1, 0, 1, 0, 0x00, 0x00, 0x1C,
                0x00,
            ]
        );
    }

    #[test]
    fn query_version_reply_parses_major_and_minor() {
        let mut head = [0u8; 32];
        head[0] = 1;
        head[8..10].copy_from_slice(&2u16.to_le_bytes());
        head[10..12].copy_from_slice(&4u16.to_le_bytes());
        assert_eq!(parse_query_version_reply(&head), Some((2, 4)));
        head[0] = 0;
        assert_eq!(parse_query_version_reply(&head), None);
    }

    #[test]
    fn touch_decode_preserves_phase_identity_coordinates_and_modifiers() {
        for kind in [Xi2TouchKind::Begin, Xi2TouchKind::Update, Xi2TouchKind::End] {
            let (head, extra) = test_touch_packet(
                0x40,
                kind,
                0x1234,
                5,
                7,
                0xDEAD_BEEF,
                0x5566_7788,
                98_304,
                -16_384,
                0x0D,
            );
            assert_eq!(
                decode_touch_event(&head, &extra, 0x40),
                Some(Xi2TouchEvent {
                    kind,
                    sequence: 0x1234,
                    device_id: 5,
                    source_id: 7,
                    touch_id: 0xDEAD_BEEF,
                    event: 0x5566_7788,
                    event_x: 98_304,
                    event_y: -16_384,
                    mods_effective: 0x0D,
                })
            );
        }
    }

    #[test]
    fn touch_decode_validates_button_valuator_and_axis_payload_lengths() {
        let (mut head, mut extra) =
            test_touch_packet(0x40, Xi2TouchKind::Begin, 1, 2, 3, 4, 5, 6, 7, 0);
        // 1 个 button mask 字 + 2 个 valuator mask 字 + 3 个轴值（8 字节/个）。
        // 完整事件固定字段 80 字节，负载为 4 + 8 + 24 = 36 字节。
        extra.extend_from_slice(&[0u8; 4 + 8 + 24]);
        // 头里的 length 覆盖全部附加数据：48 + 36 = 84 字节 = 21 个单位。
        head[4..8].copy_from_slice(&21u32.to_le_bytes());
        let mut full = Vec::with_capacity(TOUCH_FIXED_BYTES + 36);
        full.extend_from_slice(&head);
        full.extend_from_slice(&extra);
        full[48..50].copy_from_slice(&1u16.to_le_bytes());
        full[50..52].copy_from_slice(&2u16.to_le_bytes());
        full[80..84].copy_from_slice(&u32::MAX.to_le_bytes());
        full[84..88].copy_from_slice(&0b101u32.to_le_bytes());
        full[88..92].copy_from_slice(&0b1u32.to_le_bytes());
        let split = 32;
        assert_eq!(
            decode_touch_event(&full[..split], &full[split..], 0x40).map(|event| event.kind),
            Some(Xi2TouchKind::Begin),
            "3 个轴值（24 字节）对应 popcount(0b101)+popcount(0b1)"
        );

        // 多一个不属于掩码/轴值的尾随字也必须拒绝（长度不自洽）。
        let mut trailing = full.clone();
        trailing.extend_from_slice(&0u32.to_le_bytes());
        trailing[4..8].copy_from_slice(&22u32.to_le_bytes());
        assert_eq!(
            decode_touch_event(&trailing[..split], &trailing[split..], 0x40),
            None
        );

        // 去掉最后一个轴值字节：结构不完整，必须拒绝。
        full.pop();
        assert_eq!(
            decode_touch_event(&full[..split], &full[split..], 0x40),
            None
        );
    }

    #[test]
    fn touch_decode_rejects_wrong_envelope_truncation_and_bad_lengths() {
        let (mut head, extra) =
            test_touch_packet(0x40, Xi2TouchKind::Begin, 1, 2, 3, 4, 5, 6, 7, 0);
        assert!(decode_touch_event(&head, &extra, 0x40).is_some());
        assert!(decode_touch_event(&head, &extra, 0x41).is_none());

        head[0] = 1;
        assert!(decode_touch_event(&head, &extra, 0x40).is_none());
        head[0] = 35;

        head[8..10].copy_from_slice(&21u16.to_le_bytes());
        assert!(decode_touch_event(&head, &extra, 0x40).is_none());
        head[8..10].copy_from_slice(&18u16.to_le_bytes());

        head[4..8].copy_from_slice(&13u32.to_le_bytes());
        assert!(decode_touch_event(&head, &extra, 0x40).is_none());
        head[4..8].copy_from_slice(&12u32.to_le_bytes());

        // offset 50..52 是总长度内的 valuators_len（落在附加数据的
        // 32..48 区间里，head 本身只有 32 字节）。
        let mut bad_valuators = extra.clone();
        bad_valuators[50 - GENERIC_EVENT_HEAD_BYTES..52 - GENERIC_EVENT_HEAD_BYTES]
            .copy_from_slice(&u16::MAX.to_le_bytes());
        assert!(decode_touch_event(&head, &bad_valuators, 0x40).is_none());

        // 声明 11 个单位（44 字节）且附加数据确实只有 44 字节：长度自洽，
        // 但总长 76 < 80，必须因固定字段不完整而拒绝。
        let mut short_extra = extra.clone();
        short_extra.truncate(44);
        head[4..8].copy_from_slice(&11u32.to_le_bytes());
        assert!(decode_touch_event(&head, &short_extra, 0x40).is_none());
    }

    #[test]
    fn fp1616_conversion_handles_fraction_and_negative_values() {
        assert_eq!(fp1616_to_f32(65_536), 1.0);
        assert_eq!(fp1616_to_f32(98_304), 1.5);
        assert_eq!(fp1616_to_f32(-65_536), -1.0);
        assert_eq!(fp1616_to_f32(0), 0.0);
    }

    #[test]
    fn effective_modifiers_match_core_state_bits() {
        assert_eq!(
            modifiers_from_effective(0x0D),
            Modifiers {
                shift: true,
                ctrl: true,
                alt: true,
            }
        );
        assert_eq!(modifiers_from_effective(0xFFFF_0000), Modifiers::default());
    }

    #[test]
    fn touch_tracker_emits_pointer_sequence_with_stable_identity() {
        let mut tracker = TouchTracker::default();
        let point = key(5, 7, 0x10);
        let mods = Modifiers {
            shift: true,
            ctrl: false,
            alt: false,
        };
        assert_eq!(
            tracker.begin(point, 10.5, 20.25, mods),
            Some(RawEvent::PointerDown {
                pointer: PointerId::new(1),
                kind: PointerKind::Touch,
                x: 10.5,
                y: 20.25,
                button: MouseButton::Left,
                mods,
            })
        );
        assert_eq!(
            tracker.update(point, 11.0, 21.0),
            Some(RawEvent::PointerMove {
                pointer: PointerId::new(1),
                kind: PointerKind::Touch,
                x: 11.0,
                y: 21.0,
            })
        );
        assert_eq!(
            tracker.end(point, 12.0, 22.0, Modifiers::default()),
            Some(RawEvent::PointerUp {
                pointer: PointerId::new(1),
                kind: PointerKind::Touch,
                x: 12.0,
                y: 22.0,
                button: MouseButton::Left,
                mods: Modifiers::default(),
            })
        );
        assert!(tracker.is_empty());
    }

    #[test]
    fn touch_tracker_multiple_contacts_are_independent() {
        let mut tracker = TouchTracker::default();
        let first = key(1, 2, 10);
        let second = key(1, 2, 11);
        assert!(matches!(
            tracker.begin(first, 1.0, 2.0, Modifiers::default()),
            Some(RawEvent::PointerDown {
                pointer,
                ..
            }) if pointer == PointerId::new(1)
        ));
        assert!(matches!(
            tracker.begin(second, 3.0, 4.0, Modifiers::default()),
            Some(RawEvent::PointerDown {
                pointer,
                ..
            }) if pointer == PointerId::new(2)
        ));
        assert_eq!(
            tracker.update(second, 5.0, 6.0),
            Some(RawEvent::PointerMove {
                pointer: PointerId::new(2),
                kind: PointerKind::Touch,
                x: 5.0,
                y: 6.0,
            })
        );
        assert!(matches!(
            tracker.end(first, 7.0, 8.0, Modifiers::default()),
            Some(RawEvent::PointerUp {
                pointer,
                ..
            }) if pointer == PointerId::new(1)
        ));
        assert!(!tracker.is_empty());
        assert!(tracker.update(first, 9.0, 10.0).is_none());
        assert!(matches!(
            tracker.end(second, 11.0, 12.0, Modifiers::default()),
            Some(RawEvent::PointerUp {
                pointer,
                ..
            }) if pointer == PointerId::new(2)
        ));
        assert!(tracker.is_empty());
    }

    #[test]
    fn touch_tracker_rejects_duplicate_begin_and_unpaired_events() {
        let mut tracker = TouchTracker::default();
        let point = key(1, 2, 3);
        assert!(tracker
            .begin(point, 1.0, 2.0, Modifiers::default())
            .is_some());
        assert!(tracker
            .begin(point, 3.0, 4.0, Modifiers::default())
            .is_none());
        assert!(tracker.update(key(1, 2, 99), 1.0, 2.0).is_none());
        assert!(tracker
            .end(key(1, 2, 99), 1.0, 2.0, Modifiers::default())
            .is_none());
        assert!(tracker.end(point, 3.0, 4.0, Modifiers::default()).is_some());
        assert!(tracker.end(point, 3.0, 4.0, Modifiers::default()).is_none());
    }

    #[test]
    fn touch_tracker_cancel_all_is_stable_and_clears_active_set() {
        let mut tracker = TouchTracker::default();
        let first = key(1, 1, 30);
        let second = key(1, 1, 10);
        let third = key(1, 1, 20);
        assert!(tracker
            .begin(first, 1.0, 2.0, Modifiers::default())
            .is_some());
        assert!(tracker
            .begin(second, 3.0, 4.0, Modifiers::default())
            .is_some());
        assert!(tracker
            .begin(third, 5.0, 6.0, Modifiers::default())
            .is_some());
        assert!(tracker.update(second, 7.0, 8.0).is_some());

        assert_eq!(
            tracker.cancel_all(),
            vec![
                RawEvent::PointerCancel {
                    pointer: PointerId::new(1),
                    kind: PointerKind::Touch,
                    x: 1.0,
                    y: 2.0,
                },
                RawEvent::PointerCancel {
                    pointer: PointerId::new(2),
                    kind: PointerKind::Touch,
                    x: 7.0,
                    y: 8.0,
                },
                RawEvent::PointerCancel {
                    pointer: PointerId::new(3),
                    kind: PointerKind::Touch,
                    x: 5.0,
                    y: 6.0,
                },
            ]
        );
        assert!(tracker.is_empty());
        assert!(tracker.cancel_all().is_empty());
        assert!(matches!(
            tracker.begin(first, 0.0, 0.0, Modifiers::default()),
            Some(RawEvent::PointerDown {
                pointer,
                ..
            }) if pointer == PointerId::new(4)
        ));
    }

    #[test]
    fn touch_tracker_rejects_non_finite_coordinates_and_keeps_last_end_position() {
        let mut tracker = TouchTracker::default();
        let point = key(1, 2, 3);
        assert!(tracker
            .begin(point, f32::NAN, 0.0, Modifiers::default())
            .is_none());
        assert!(tracker
            .begin(point, 1.0, 2.0, Modifiers::default())
            .is_some());
        assert!(tracker.update(point, f32::INFINITY, 0.0).is_none());
        assert_eq!(
            tracker.end(point, f32::NAN, f32::NAN, Modifiers::default()),
            Some(RawEvent::PointerUp {
                pointer: PointerId::new(1),
                kind: PointerKind::Touch,
                x: 1.0,
                y: 2.0,
                button: MouseButton::Left,
                mods: Modifiers::default(),
            })
        );
        assert!(tracker.is_empty());
    }
}
