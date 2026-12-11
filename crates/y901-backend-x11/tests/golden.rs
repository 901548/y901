//! X11 协议编码层的 **golden test**。
//!
//! 每个期望字节都是**照着规范的字段布局手算出来的**，
//! 并在注释里标上字段名与偏移——这样一旦实现与规范不符，读者可以直接定位。
//!
//! 诚实声明：golden test 验证的是"实现与我理解的规范一致"。
//! 最终真相只能由 **S2 第二步的真服务器握手**畑开（服务器会拒绝格式错的包）。

use y901_backend_x11::encode::{
    CreateWindowArgs, ImageFormat, PropMode, PutImageArgs, ValueMask, WindowClass,
};
use y901_backend_x11::keys::{keysym_to_char, keysym_to_key, modifiers_from_state, Keymap};
use y901_backend_x11::randr::{
    encode_get_crtc_info, encode_get_output_info, encode_get_screen_resources_current,
    encode_query_version, parse_crtc_info_reply, parse_output_info_reply,
    parse_screen_resources_reply, parse_version_reply,
};
use y901_backend_x11::{
    decode_event, encode_change_property, encode_create_window, encode_get_input_focus,
    encode_get_selection_owner, encode_intern_atom, encode_map_window, encode_no_operation,
    encode_put_image, encode_setup_request, encode_translate_coordinates, pad4, DecodeError,
    X11Event,
};
use y901_ui::Key;

// ---------------------------------------------------------------- 基础工具

/// 验证：`got` 与期望字节逐位相同，不同时报出**第一个不同的位置**。
///
/// 为什么不直接 `assert_eq!(got, want)`：一个 100 字节的数组打印出来根本看不出哪里错。
fn assert_bytes(got: &[u8], want: &[u8], what: &str) {
    for (i, (g, w)) in got.iter().zip(want.iter()).enumerate() {
        assert_eq!(
            g, w,
            "{what}：字节偏移 {i} 不同（得 0x{g:02X}，期望 0x{w:02X}）\n\
             得到：{got:02X?}\n期望：{want:02X?}"
        );
    }
    assert_eq!(
        got.len(),
        want.len(),
        "{what}：长度不同（得 {}，期望 {}）\n得到：{got:02X?}",
        got.len(),
        want.len()
    );
}

// ---------------------------------------------------------------- XRandR

#[test]
fn randr_request_encoders_match_wire_layout() {
    assert_bytes(
        &encode_query_version(0x89),
        &[0x89, 0, 3, 0, 1, 0, 0, 0, 3, 0, 0, 0],
        "XRandR QueryVersion",
    );
    assert_bytes(
        &encode_get_screen_resources_current(0x89, 0x1234_5678),
        &[0x89, 25, 2, 0, 0x78, 0x56, 0x34, 0x12],
        "XRandR GetScreenResourcesCurrent",
    );
    assert_bytes(
        &encode_get_output_info(0x89, 0x1122_3344, 0x5566_7788),
        &[
            0x89, 9, 3, 0, 0x44, 0x33, 0x22, 0x11, 0x88, 0x77, 0x66, 0x55,
        ],
        "XRandR GetOutputInfo",
    );
    assert_bytes(
        &encode_get_crtc_info(0x89, 0x1122_3344, 0x5566_7788),
        &[
            0x89, 20, 3, 0, 0x44, 0x33, 0x22, 0x11, 0x88, 0x77, 0x66, 0x55,
        ],
        "XRandR GetCrtcInfo",
    );
}

#[test]
fn randr_reply_parsers_decode_physical_output_data() {
    let mut reply = [0u8; 32];
    reply[0] = 1;
    reply[8..12].copy_from_slice(&1u32.to_le_bytes());
    reply[12..16].copy_from_slice(&5u32.to_le_bytes());
    assert_eq!(
        parse_version_reply(&reply).unwrap(),
        y901_backend_x11::randr::VersionReply { major: 1, minor: 5 }
    );

    let mut resources = [0u8; 32];
    resources[0] = 1;
    resources[12..16].copy_from_slice(&0x1234u32.to_le_bytes());
    resources[16..18].copy_from_slice(&1u16.to_le_bytes());
    resources[18..20].copy_from_slice(&1u16.to_le_bytes());
    let parsed = parse_screen_resources_reply(
        &resources,
        &[0xBC, 0x9A, 0x78, 0x56, 0x78, 0x56, 0x34, 0x12],
    )
    .unwrap();
    assert_eq!(parsed.config_timestamp, 0x1234);
    assert_eq!(parsed.outputs, vec![0x1234_5678]);

    let mut output = [0u8; 32];
    output[0] = 1;
    output[12..16].copy_from_slice(&0xAABB_CCDDu32.to_le_bytes());
    output[16..20].copy_from_slice(&530u32.to_le_bytes());
    output[20..24].copy_from_slice(&300u32.to_le_bytes());
    output[24] = 0;
    assert_eq!(
        parse_output_info_reply(&output).unwrap(),
        y901_backend_x11::randr::OutputInfoReply {
            connected: true,
            crtc: 0xAABB_CCDD,
            width_mm: 530,
            height_mm: 300,
        }
    );

    let mut crtc = [0u8; 32];
    crtc[0] = 1;
    crtc[12..14].copy_from_slice(&100i16.to_le_bytes());
    crtc[14..16].copy_from_slice(&200i16.to_le_bytes());
    crtc[16..18].copy_from_slice(&1920u16.to_le_bytes());
    crtc[18..20].copy_from_slice(&1080u16.to_le_bytes());
    crtc[28..30].copy_from_slice(&1u16.to_le_bytes());
    assert_eq!(
        parse_crtc_info_reply(&crtc, &0x1234_5678u32.to_le_bytes()).unwrap(),
        y901_backend_x11::randr::CrtcInfoReply {
            x: 100,
            y: 200,
            width: 1920,
            height: 1080,
            outputs: vec![0x1234_5678],
        }
    );
}

#[test]
fn randr_output_geometry_selects_the_containing_monitor() {
    use y901_backend_x11::randr::{dpi_at, OutputDpi};
    let left = OutputDpi {
        output: 1,
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
        dpi_x: 96.0,
        dpi_y: 96.0,
    };
    let right = OutputDpi {
        output: 2,
        x: 1920,
        y: 0,
        width: 2560,
        height: 1440,
        dpi_x: 144.0,
        dpi_y: 144.0,
    };
    let outputs = [left, right];
    assert_eq!(dpi_at(&outputs, 10, 10), Some((96.0, 96.0)));
    assert_eq!(dpi_at(&outputs, 2000, 700), Some((144.0, 144.0)));
    // 右边界是开的：1920 属于右屏，1919 属于左屏。
    assert_eq!(dpi_at(&outputs, 1919, 0), Some((96.0, 96.0)));
    assert_eq!(dpi_at(&outputs, 1920, 0), Some((144.0, 144.0)));
    assert_eq!(dpi_at(&outputs, 5000, 5000), None);
}

// ---------------------------------------------------------------- Setup

#[test]
fn setup_request_layout() {
    let got = encode_setup_request(b"MIT-MAGIC-COOKIE-1", &[0xDE, 0xAD, 0xBE, 0xEF]);
    #[rustfmt::skip]
    let want: &[u8] = &[
        // byte-order 'l'，unused
        b'l', 0x00,
        // protocol-major = 11，protocol-minor = 0
        0x0B, 0x00, 0x00, 0x00,
        // auth-name 长度 = 18（"MIT-MAGIC-COOKIE-1"）
        0x12, 0x00,
        // auth-data 长度 = 4
        0x04, 0x00,
        // unused
        0x00, 0x00,
        // "MIT-MAGIC-COOKIE-1"（18 字节） + 2 字节补齐到 4 的倍数
        b'M', b'I', b'T', b'-', b'M', b'A', b'G', b'I', b'C', b'-', b'C', b'O', b'O', b'K', b'I', b'E', b'-', b'1',
        0x00, 0x00,
        // auth-data（4 字节，无需补齐）
        0xDE, 0xAD, 0xBE, 0xEF,
    ];
    assert_bytes(&got, want, "Setup");
    assert_eq!(got.len(), 36, "12 字节头 + 20 字节名 + 4 字节数据");
}

#[test]
fn setup_request_without_auth_has_no_padding() {
    // 无认证：12 字节头就是全部（这是 Xvfb 默认 `-nolisten` 场景的最小包）
    let got = encode_setup_request(b"", b"");
    #[rustfmt::skip]
    let want: &[u8] = &[b'l', 0, 0x0B, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    assert_bytes(&got, want, "Setup(empty)");
}

// ---------------------------------------------------------------- GetSelectionOwner

#[test]
fn get_selection_owner_is_exactly_8_bytes() {
    // 布局：opcode 23 / unused / length=2 / selection atom
    // 用途：XSettings 里 `_XSETTINGS_S0` 的 owner 就是设置管理器窗口。
    let got = encode_get_selection_owner(0x1234_5678);
    #[rustfmt::skip]
    let want: &[u8] = &[
        23, 0x00,        // opcode 23，unused
        0x02, 0x00,      // length = 2 个 4 字节单位（含头部）
        0x78, 0x56, 0x34, 0x12, // selection atom（小端）
    ];
    assert_bytes(&got, want, "GetSelectionOwner");
    assert_eq!(got.len(), 8, "GetSelectionOwner 固定 8 字节");
}

// ---------------------------------------------------------------- InternAtom

#[test]
fn intern_atom_pads_name_to_4_bytes() {
    // "WM_NAME" = 7 字节 → 补 1 字节 = 8 字节 = 2 个 4 字节单位
    // 请求长度 = 2（头）+ 2（名字）= 4 个单位
    let got = encode_intern_atom(b"WM_NAME", false);
    #[rustfmt::skip]
    let want: &[u8] = &[
        0x10, 0x00,       // opcode 16, only-if-exists = false
        0x04, 0x00,       // length = 4
        0x07, 0x00,       // name length = 7
        0x00, 0x00,       // unused
        b'W', b'M', b'_', b'N', b'A', b'M', b'E',
        0x00,             // padding
    ];
    assert_bytes(&got, want, "InternAtom(WM_NAME)");
}

#[test]
fn intern_atom_with_aligned_name_has_no_padding() {
    // "UTF8_STRING" = 11 字节 → 补 1；换成 8 字节的 "WM_CLASS" 验证"无需补齐"的分支
    let got = encode_intern_atom(b"WM_CLASS", true);
    assert_eq!(got[1], 1, "only-if-exists 应为 1");
    assert_eq!(&got[2..4], &[0x04, 0x00], "8 字节名字 → 长度 2+2=4");
    assert_eq!(got.len(), 8 + 8, "头 8 字节 + 名字 8 字节，无补齐");
    assert_eq!(&got[8..], b"WM_CLASS");
}

// ---------------------------------------------------------------- CreateWindow

const CREATE_VALUES: &[(ValueMask, u32)] = &[
    (ValueMask::BackPixel, 0x00FF_FFFF),
    (ValueMask::EventMask, 0x0000_0003),
];

#[test]
fn create_window_value_mask_and_list_order() {
    let got = encode_create_window(&CreateWindowArgs {
        wid: 0x00A0_0001,
        parent: 0x0000_02A0,
        x: 10,
        y: 20,
        width: 800,
        height: 600,
        border_width: 0,
        class: WindowClass::InputOutput,
        visual: 0, // CopyFromParent
        values: CREATE_VALUES,
    });
    #[rustfmt::skip]
    let want: &[u8] = &[
        0x01, 0x00,             // opcode 1, depth = CopyFromParent
        0x0A, 0x00,             // length = 8 + 2 个 value = 10
        0x01, 0x00, 0xA0, 0x00, // wid   = 0x00A00001
        0xA0, 0x02, 0x00, 0x00, // parent= 0x000002A0
        0x0A, 0x00,             // x = 10
        0x14, 0x00,             // y = 20
        0x20, 0x03,             // width  = 800
        0x58, 0x02,             // height = 600
        0x00, 0x00,             // border-width = 0
        0x01, 0x00,             // class = InputOutput(1)
        0x00, 0x00, 0x00, 0x00, // visual = CopyFromParent
        // value-mask = BackPixel(bit1) | EventMask(bit11) = 0x0802
        // 【真服务器纠正】我一开始把 EventMask 当成 bit10（那是 SaveUnder），
        // 导致 CreateWindow 报 BadValue；规范里 EventMask 是 bit 11。
        0x02, 0x08, 0x00, 0x00,
        // value-list：必须按位升序 → BackPixel 在前，EventMask 在后
        0xFF, 0xFF, 0xFF, 0x00, // BackPixel = 0x00FFFFFF
        0x03, 0x00, 0x00, 0x00, // EventMask = 0x3
    ];
    assert_bytes(&got, want, "CreateWindow");
}

#[test]
fn create_window_sorts_values_by_mask_bit() {
    // 故意**倒序**传入：EventMask 的位(10) 比 BackPixel(1) 高
    // 若实现不排序，value-list 就会写反 → 值填到错误属性上
    const REVERSED: &[(ValueMask, u32)] = &[
        (ValueMask::EventMask, 0x0000_0003),
        (ValueMask::BackPixel, 0x00FF_FFFF),
    ];
    let got = encode_create_window(&CreateWindowArgs {
        wid: 0x1A0_0001,
        parent: 0x2A0,
        x: 0,
        y: 0,
        width: 1,
        height: 1,
        border_width: 0,
        class: WindowClass::InputOutput,
        visual: 0,
        values: REVERSED,
    });
    // 排序后的顺序应与正序传入完全一致
    let sorted = encode_create_window(&CreateWindowArgs {
        wid: 0x1A0_0001,
        parent: 0x2A0,
        x: 0,
        y: 0,
        width: 1,
        height: 1,
        border_width: 0,
        class: WindowClass::InputOutput,
        visual: 0,
        values: CREATE_VALUES,
    });
    assert_bytes(&got, &sorted, "CreateWindow(倒序传入应被排序)");
}

#[test]
fn create_window_without_values_has_no_value_list() {
    let got = encode_create_window(&CreateWindowArgs {
        wid: 1,
        parent: 2,
        x: 0,
        y: 0,
        width: 100,
        height: 50,
        border_width: 1,
        class: WindowClass::InputOnly,
        visual: 0,
        values: &[],
    });
    assert_eq!(got.len(), 32, "无 value 时包长 32 字节");
    assert_eq!(&got[2..4], &[0x08, 0x00], "length = 8");
    assert_eq!(&got[22..24], &[0x02, 0x00], "class = InputOnly(2)");
    assert_eq!(&got[28..32], &[0, 0, 0, 0], "value-mask = 0");
}

// ---------------------------------------------------------------- MapWindow

#[test]
fn map_window_is_exactly_8_bytes() {
    let got = encode_map_window(0x00A0_0001);
    #[rustfmt::skip]
    let want: &[u8] = &[
        0x08, 0x00,             // opcode 8, unused
        0x02, 0x00,             // length = 2
        0x01, 0x00, 0xA0, 0x00, // window
    ];
    assert_bytes(&got, want, "MapWindow");
}

// ---------------------------------------------------------------- PutImage

#[test]
fn put_image_zpixmap_stride_and_length() {
    // 2x1 像素，BGRA 每像素 4 字节 → 8 字节数据，2 个单位
    // 请求长度 = 6（头）+ 2（数据）= 8
    let data: &[u8] = &[0x10, 0x20, 0x30, 0xFF, 0x40, 0x50, 0x60, 0xFF];
    let got = encode_put_image(&PutImageArgs {
        drawable: 0x00A0_0001,
        gc: 0x00A0_0002,
        width: 2,
        height: 1,
        dst_x: 0,
        dst_y: 0,
        depth: 24,
        data,
    });
    #[rustfmt::skip]
    let want: &[u8] = &[
        0x48, 0x02,             // opcode 72, format = ZPixmap(2)
        0x08, 0x00,             // length = 8
        0x01, 0x00, 0xA0, 0x00, // drawable
        0x02, 0x00, 0xA0, 0x00, // gc
        0x02, 0x00,             // width = 2
        0x01, 0x00,             // height = 1
        0x00, 0x00,             // dst-x = 0
        0x00, 0x00,             // dst-y = 0
        0x00,                   // left-pad = 0
        0x18,                   // depth = 24
        0x00, 0x00,             // unused
        0x10, 0x20, 0x30, 0xFF, // pixel 0
        0x40, 0x50, 0x60, 0xFF, // pixel 1
    ];
    assert_bytes(&got, want, "PutImage");
    assert_eq!(ImageFormat::ZPixmap as u8, 2);
}

#[test]
fn put_image_data_is_padded_to_4_bytes() {
    // 1x1 像素但数据只给 3 字节（理论上不该发生，但要验证补齐逻辑）
    let got = encode_put_image(&PutImageArgs {
        drawable: 1,
        gc: 2,
        width: 1,
        height: 1,
        dst_x: 0,
        dst_y: 0,
        depth: 24,
        data: &[1, 2, 3],
    });
    assert_eq!(got.len(), 24 + 4, "数据 3 字节应补到 4");
    assert_eq!(&got[2..4], &[0x07, 0x00], "length = 6 + 1 = 7");
    assert_eq!(&got[24..28], &[1, 2, 3, 0], "补齐应为 0");
}

/// **关键发现：`PutImage` 的 `length` 是 u16，单包最大只能送 ~256 KB 像素。**
///
/// 算法：`length` 以 4 字节为单位，上限 65535 → 数据上限 65529 单位 = 262,116 字节。
/// 对 BGRA（4 字节/像素）而言：**最大 262,116 / 4 = 65,529 个像素**（约 255×256）。
///
/// 结论：1080p 必须**分块**发送（约 40 个块）。这不是 bug，是 X11 协议的硬限制，
/// 也是 S3 必须上 MIT-SHM 的另一个理由（SHM 只传句柄，不受此限制）。
#[test]
fn put_image_length_field_caps_single_request_at_256kb() {
    let max_units = u16::MAX as usize; // 65535
    let max_data_units = max_units - 6; // 去掉 6 个单位的头
    let max_bytes = max_data_units * 4;
    assert_eq!(max_bytes, 262_116);
    assert_eq!(max_bytes / 4, 65_529, "最大像素数");

    // 1920x1080 单帧：8,294,400 字节 → 2,073,606 个单位 ≫ 65535，必须分块
    let full = 6 + (1920usize * 1080 * 4) / 4;
    assert!(
        full > max_units,
        "1080p 单帧需 {full} 个单位，超上限 {max_units}"
    );
    assert_eq!(
        full.div_ceil(max_units - 6),
        32,
        "最少需要 32 个块（每块 ≤ 262,116 字节）"
    );

    // 255x256 = 65,280 像素 = 261,120 字节 → 在限制内
    let fits = 6 + (255usize * 256 * 4) / 4;
    assert!(
        fits <= max_units,
        "255x256 在限制内（{fits} ≤ {max_units}）"
    );

    // 256x256 = 65,536 像素 = 262,144 字节 → 就差那么一点点
    let over = 6 + (256usize * 256 * 4) / 4;
    assert!(over > max_units, "256x256 已超限（{over} > {max_units}）");
}

// ---------------------------------------------------------------- ChangeProperty

#[test]
fn change_property_format8_counts_items_not_bytes() {
    let got = encode_change_property(0x00A0_0001, 39, 31, 8, PropMode::Replace, b"Y901");
    #[rustfmt::skip]
    let want: &[u8] = &[
        0x12, 0x00,             // opcode 18, mode = Replace(0)
        0x07, 0x00,             // length = 6 + 1 = 7
        0x01, 0x00, 0xA0, 0x00, // window
        0x27, 0x00, 0x00, 0x00, // property = 39
        0x1F, 0x00, 0x00, 0x00, // type = 31 (STRING)
        0x08,                   // format = 8
        0x00, 0x00, 0x00,       // unused
        0x04, 0x00, 0x00, 0x00, // data length = 4 **项**（格式 8 时等于字节数）
        b'Y', b'9', b'0', b'1',
    ];
    assert_bytes(&got, want, "ChangeProperty(format=8)");
}

#[test]
fn change_property_format32_divides_bytes_to_items() {
    // format=32 时，data length 是**项目数** = 字节数 / 4。弄错会把标题写成乱码。
    let data: &[u8] = &[1, 0, 0, 0, 2, 0, 0, 0]; // 两个 u32 → 2 项
    let got = encode_change_property(1, 2, 3, 32, PropMode::Replace, data);
    assert_eq!(
        &got[20..24],
        &[0x02, 0x00, 0x00, 0x00],
        "应写 2 项而不是 8 字节"
    );
    assert_eq!(&got[2..4], &[0x08, 0x00], "length = 6 + 2 = 8");
}

// ---------------------------------------------------------------- poll 等价物

#[test]
fn get_input_focus_forces_a_round_trip() {
    let got = encode_get_input_focus();
    assert_bytes(&got, &[0x2B, 0x00, 0x01, 0x00], "GetInputFocus");
}

#[test]
fn translate_coordinates_request_matches_the_protocol_layout() {
    let got = encode_translate_coordinates(0x1122_3344, 0x5566_7788, -2, 300);
    let want = [
        40u8, 0, 4, 0, // opcode / pad / length=4 / pad
        0x44, 0x33, 0x22, 0x11, // src-window
        0x88, 0x77, 0x66, 0x55, // dst-window
        0xFE, 0xFF, // src-x = -2
        0x2C, 0x01, // src-y = 300
    ];
    assert_bytes(&got, &want, "TranslateCoordinates");
}

#[test]
fn no_operation_packet() {
    let got = encode_no_operation();
    assert_bytes(&got, &[0x7F, 0x00, 0x01, 0x00], "NoOperation");
}

// ---------------------------------------------------------------- 补齐工具

#[test]
fn pad4_aligns_upward() {
    assert_eq!(pad4(0), 0);
    assert_eq!(pad4(1), 4);
    assert_eq!(pad4(4), 4);
    assert_eq!(pad4(5), 8);
    assert_eq!(pad4(7), 8);
    assert_eq!(pad4(8), 8);
}

// ---------------------------------------------------------------- 解码器

/// 构造一个 32 字节的事件，并在指定偏移写入字段。
fn event32(code: u8, byte1: u8, fields: &[(usize, &[u8])]) -> [u8; 32] {
    let mut e = [0u8; 32];
    e[0] = code;
    e[1] = byte1;
    for (off, bytes) in fields {
        e[*off..*off + bytes.len()].copy_from_slice(bytes);
    }
    e
}

#[test]
fn decode_expose() {
    // Expose：0=12, 1=unused, 2-3=sequence, 4-7=window, 8-9=x, 10-11=y, 12-13=w, 14-15=h, 16-17=count
    let e = event32(
        12,
        0,
        &[
            (2, &[0x01, 0x00]),
            (4, &[0x01, 0x00, 0xA0, 0x00]),
            (8, &[0x10, 0x00]),
            (10, &[0x20, 0x00]),
            (12, &[0xE0, 0x01]), // 480
            (14, &[0x1A, 0x01]), // 282
            (16, &[0x00, 0x00]),
        ],
    );
    let got = decode_event(&e).expect("解码");
    assert_eq!(
        got,
        X11Event::Expose {
            window: 0x00A0_0001,
            x: 0x10,
            y: 0x20,
            width: 0x1E0,
            height: 0x11A,
            count: 0,
        }
    );
}

#[test]
fn decode_configure_notify() {
    // ConfigureNotify：0=22, 4-7=event, 8-11=window, 12-15=above-sibling,
    // 16-17=x, 18-19=y, 20-21=w, 22-23=h, 24-25=border, 26=override-redirect
    let e = event32(
        22,
        0,
        &[
            (4, &[0x01, 0x00, 0xA0, 0x00]),
            (8, &[0x01, 0x00, 0xA0, 0x00]),
            (12, &[0x00, 0x00, 0x00, 0x00]),
            (16, &[0x0A, 0x00]),
            (18, &[0x14, 0x00]),
            (20, &[0x20, 0x03]), // 800
            (22, &[0x58, 0x02]), // 600
            (24, &[0x00, 0x00]),
            (26, &[0x01]),
        ],
    );
    let got = decode_event(&e).expect("解码");
    assert_eq!(
        got,
        X11Event::ConfigureNotify {
            sequence: 0,
            event: 0x00A0_0001,
            window: 0x00A0_0001,
            above_sibling: 0,
            x: 10,
            y: 20,
            width: 800,
            height: 600,
            border_width: 0,
            override_redirect: true,
        }
    );
}

#[test]
fn decode_key_press_and_release() {
    // KeyPress：0=2, 1=keycode, 2-3=seq, 4-7=time, 8-11=root, 12-15=event,
    // 16-19=child, 20-21=root-x, 22-23=root-y, 24-25=event-x, 26-27=event-y,
    // 28-29=state, 30=same-screen。
    let fields: &[(usize, &[u8])] = &[
        (12, &[0x01, 0x00, 0xA0, 0x00]),
        (24, &[0x64, 0x00]), // 100
        (26, &[0xC8, 0x00]), // 200
        (28, &[0x04, 0x00]), // Ctrl 位
    ];
    let press = event32(2, 0x26, fields); // keycode 0x26 = 't'
    assert_eq!(
        decode_event(&press).unwrap(),
        X11Event::Key {
            pressed: true,
            keycode: 0x26,
            event: 0x00A0_0001,
            state: 4,
            event_x: 100,
            event_y: 200,
        }
    );
    let release = event32(3, 0x26, fields);
    assert!(matches!(
        decode_event(&release).unwrap(),
        X11Event::Key { pressed: false, .. }
    ));
}

#[test]
fn decode_button_press() {
    let fields: &[(usize, &[u8])] = &[
        (2, &[0x34, 0x12]),
        (12, &[0x01, 0x00, 0xA0, 0x00]),
        (20, &[0x03, 0x00]),
        (22, &[0x04, 0x00]),
        (24, &[0x0A, 0x00]),
        (26, &[0x14, 0x00]),
        (28, &[0x00, 0x00]),
    ];
    let e = event32(4, 1, fields); // button 1 = 左键
    assert_eq!(
        decode_event(&e).unwrap(),
        X11Event::Button {
            pressed: true,
            button: 1,
            event: 0x00A0_0001,
            state: 0,
            event_x: 10,
            event_y: 20,
            root_x: 3,
            root_y: 4,
            sequence: 0x1234,
            synthetic: false,
        }
    );
}

#[test]
fn decode_client_message_delete_window() {
    // ClientMessage：0=33, 1=format, 4-7=window, 8-11=type, 12-31=data[5]
    let e = event32(
        33,
        32,
        &[
            (4, &[0x01, 0x00, 0xA0, 0x00]),
            (8, &[0xAB, 0x02, 0x00, 0x00]),  // WM_PROTOCOLS
            (12, &[0xAC, 0x02, 0x00, 0x00]), // WM_DELETE_WINDOW
            (16, &[0x00, 0x00, 0x00, 0x00]),
        ],
    );
    assert_eq!(
        decode_event(&e).unwrap(),
        X11Event::ClientMessage {
            window: 0x00A0_0001,
            message_type: 0x2AB,
            format: 32,
            data: [0x2AC, 0, 0, 0, 0],
        }
    );
}

#[test]
fn decode_motion_notify() {
    let fields: &[(usize, &[u8])] = &[
        (2, &[0x78, 0x56]),
        (12, &[0x01, 0x00, 0xA0, 0x00]),
        (20, &[0x07, 0x00]),
        (22, &[0x08, 0x00]),
        (24, &[0x05, 0x00]),
        (26, &[0x06, 0x00]),
        (28, &[0x00, 0x00]),
    ];
    let e = event32(6, 0, fields);
    assert_eq!(
        decode_event(&e).unwrap(),
        X11Event::Motion {
            event: 0x00A0_0001,
            state: 0,
            event_x: 5,
            event_y: 6,
            root_x: 7,
            root_y: 8,
            sequence: 0x5678,
            synthetic: false,
        }
    );
}

#[test]
fn decode_masks_synthetic_bit() {
    // 事件字节 0 的最高位是 "send_event" 标志；不屏蔽就会把 KeyPress 认成未知事件
    let mut e = event32(2, 0x26, &[(12, &[0x01, 0x00, 0xA0, 0x00])]);
    e[0] |= 0x80;
    assert!(matches!(
        decode_event(&e).unwrap(),
        X11Event::Key { pressed: true, .. }
    ));
}

#[test]
fn decode_short_buffer_is_an_error_not_a_panic() {
    assert_eq!(
        decode_event(&[0u8; 31]),
        Err(DecodeError::TooShort { got: 31 })
    );
}

#[test]
fn decode_unknown_event_is_preserved() {
    let e = event32(99, 0, &[]);
    assert_eq!(decode_event(&e).unwrap(), X11Event::Unknown { code: 99 });
}

// ---------------------------------------------------------------- 键盘映射（纯逻辑）

#[test]
fn keysym_ascii_maps_to_char() {
    // Latin-1 可打印区：keysym 值 == ASCII 码点
    for cp in 0x20u32..=0x7E {
        let k = keysym_to_key(cp).unwrap_or_else(|| panic!("keysym {cp:#x} 应是字符键"));
        match k {
            Key::Char(c) => assert_eq!(c as u32, cp),
            other => panic!("keysym {cp:#x} 应为 Char，实际 {other:?}"),
        }
        assert_eq!(keysym_to_char(cp).map(|c| c as u32), Some(cp));
    }
}

#[test]
fn special_keysyms_map_to_function_keys() {
    let cases = [
        (0xFF0Du32, Key::Enter), // Return
        (0xFF8Du32, Key::Enter), // KP_Enter
        (0xFF08u32, Key::Backspace),
        (0xFF09u32, Key::Tab),
        (0xFF1Bu32, Key::Escape),
        (0xFFFFu32, Key::Delete),
        (0xFF51u32, Key::Left),
        (0xFF52u32, Key::Up),
        (0xFF53u32, Key::Right),
        (0xFF54u32, Key::Down),
        (0xFF50u32, Key::Home),
        (0xFF57u32, Key::End),
        (0xFF55u32, Key::PageUp),
        (0xFF56u32, Key::PageDown),
    ];
    for (ks, want) in cases {
        assert_eq!(keysym_to_key(ks), Some(want), "keysym {ks:#x}");
    }
    assert_eq!(keysym_to_key(0xFFBE), Some(Key::Function(1)), "F1");
    assert_eq!(keysym_to_key(0xFFC9), Some(Key::Function(12)), "F12");
}

#[test]
fn modifier_keysyms_are_not_characters() {
    // Shift_L/R, Control_L/R, Alt_L/R, Super —— 不应产生字符事件
    for ks in [0xFFE1u32, 0xFFE2, 0xFFE3, 0xFFE4, 0xFFE9, 0xFFEA] {
        assert_eq!(keysym_to_key(ks), None, "keysym {ks:#x} 不应映射");
    }
}

#[test]
fn x11_state_bits_map_to_modifiers() {
    // Shift=1<<0, Lock=1<<1, Control=1<<2, Mod1(Alt)=1<<3
    let m = modifiers_from_state(0b1101);
    assert!(m.shift, "bit0 应为 Shift");
    assert!(m.ctrl, "bit2 应为 Ctrl");
    assert!(m.alt, "bit3 应为 Alt");
    assert!(!modifiers_from_state(0).shift);
}

#[test]
fn keymap_lookup_respects_first_keycode_and_columns() {
    // first=8, per=2：keycode 8 -> cols [0x61('a'), 0x41('A')]，keycode 9 -> [0x62('b'), 0x42('B')]
    let km = Keymap {
        first_keycode: 8,
        keysyms_per_keycode: 2,
        keysyms: vec![0x61, 0x41, 0x62, 0x42],
    };
    assert_eq!(km.plain_and_shift(8), (Some(0x61), Some(0x41)));
    assert_eq!(km.plain_and_shift(9), (Some(0x62), Some(0x42)));
    assert_eq!(
        km.plain_and_shift(7),
        (None, None),
        "低于 first_keycode 应为 None"
    );
    assert_eq!(km.keysym(8, 2), None, "列越界应为 None");
    // 表里只有 2 个 keycode（8/9），各一个可打印字符 → 2
    assert_eq!(km.ascii_coverage(), 2);
}

// ---------------------------------------------------------------- 光标

#[test]
fn create_glyph_cursor_is_32_bytes() {
    // 字段：cid(4) source font(4) mask font(4) source char(2) mask char(2)
    //       fore(6) back(6) → 28 字节 + 4 字节头 = 32
    let got = y901_backend_x11::encode::encode_create_glyph_cursor(
        0x300001,
        0x300002,
        152, // XC_xterm
        0x300002,
        152,
        (0, 0, 0),
        (0xFFFF, 0xFFFF, 0xFFFF),
    );
    assert_eq!(got.len(), 32, "CreateGlyphCursor 应为 32 字节");
    assert_eq!(got[0], 94, "opcode 94");
    assert_eq!(&got[2..4], &[0x08, 0x00], "length = 8 单位");
    assert_eq!(
        &got[8..12],
        &[0x02, 0x00, 0x30, 0x00],
        "source font 是 4 字节"
    );
    assert_eq!(
        &got[12..16],
        &[0x02, 0x00, 0x30, 0x00],
        "mask font 位于 source font 之后"
    );
    assert_eq!(&got[16..18], &[152, 0], "source char = XC_xterm(152)");
    assert_eq!(&got[18..20], &[152, 0], "mask char = XC_xterm(152)");
    assert_eq!(&got[30..32], &[0xFF, 0xFF], "back blue 在最后");
}

#[test]
fn open_font_pads_name() {
    let got = y901_backend_x11::encode::encode_open_font(0x400001, b"cursor");
    // "cursor" = 6 字节 → 补 2 → 2 个单位；length = 3 + 2 = 5
    assert_eq!(got.len(), 12 + 8);
    assert_eq!(got[0], 45, "opcode 45");
    assert_eq!(&got[2..4], &[0x05, 0x00], "length = 5");
    assert_eq!(&got[8..10], &[6, 0], "name length = 6");
    assert_eq!(&got[12..18], b"cursor");
    assert_eq!(&got[18..20], &[0, 0], "补齐");
}
