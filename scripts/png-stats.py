"""统计截图里的非背景像素，判断 wasm 页面是否真的画了东西。

只用标准库解析 PNG（zlib + 手工解 filter），避免引入依赖。
"""
import sys
import zlib
import struct


def load_png(path):
    data = open(path, 'rb').read()
    assert data[:8] == b'\x89PNG\r\n\x1a\n', 'not a png'
    pos = 8
    idat = b''
    w = h = bitdepth = colortype = None
    while pos < len(data):
        (ln,) = struct.unpack('>I', data[pos:pos + 4])
        typ = data[pos + 4:pos + 8]
        payload = data[pos + 8:pos + 8 + ln]
        pos += 12 + ln
        if typ == b'IHDR':
            w, h, bitdepth, colortype = struct.unpack('>IIBB', payload[:10])
        elif typ == b'IDAT':
            idat += payload
        elif typ == b'IEND':
            break
    raw = zlib.decompress(idat)
    assert bitdepth == 8 and colortype in (2, 6), f'unsupported png {bitdepth}/{colortype}'
    bpp = 3 if colortype == 2 else 4
    stride = w * bpp
    out = bytearray(w * h * bpp)
    prev = bytearray(stride)
    p = 0
    for y in range(h):
        f = raw[p]
        p += 1
        line = bytearray(raw[p:p + stride])
        p += stride
        if f == 1:      # Sub
            for i in range(bpp, len(line)):
                line[i] = (line[i] + line[i - bpp]) & 0xFF
        elif f == 2:    # Up
            for i in range(len(line)):
                line[i] = (line[i] + prev[i]) & 0xFF
        elif f == 3:    # Average
            for i in range(len(line)):
                a = line[i - bpp] if i >= bpp else 0
                line[i] = (line[i] + ((a + prev[i]) >> 1)) & 0xFF
        elif f == 4:    # Paeth
            for i in range(len(line)):
                a = line[i - bpp] if i >= bpp else 0
                b = prev[i]
                c = prev[i - bpp] if i >= bpp else 0
                pp = a + b - c
                pa, pb, pc = abs(pp - a), abs(pp - b), abs(pp - c)
                pr = a if (pa <= pb and pa <= pc) else (b if pb <= pc else c)
                line[i] = (line[i] + pr) & 0xFF
        out[y * stride:(y + 1) * stride] = line
        prev = line
    return w, h, bpp, bytes(out)


def compare(path, baseline, max_diff_percent, channel_tolerance=0):
    w, h, bpp, px = load_png(path)
    bw, bh, bbpp, bpx = load_png(baseline)
    if (w, h) != (bw, bh):
        print(f'baseline size mismatch: {bw}x{bh} vs {w}x{h}')
        print('VERDICT: DIFFERENT')
        return 2
    if bpp != bbpp:
        print(f'baseline channel count mismatch: {bbpp} vs {bpp}')
        print('VERDICT: DIFFERENT')
        return 2
    diff_pixels = 0
    significant_pixels = 0
    max_channel = 0
    total_abs = 0
    for i in range(0, len(px), bpp):
        a = px[i:i + bpp]
        b = bpx[i:i + bpp]
        if a != b:
            diff_pixels += 1
            significant = False
            for x, y in zip(a, b):
                d = abs(x - y)
                total_abs += d
                if d > max_channel:
                    max_channel = d
                if d > channel_tolerance:
                    significant = True
            if significant:
                significant_pixels += 1
    total = w * h
    diff_percent = diff_pixels * 100.0 / total
    significant_percent = significant_pixels * 100.0 / total
    mean_abs = total_abs / (total * bpp)
    print(
        f'compare size={w}x{h} diff_pixels={diff_pixels} '
        f'({diff_percent:.4f}%) significant_pixels={significant_pixels} '
        f'({significant_percent:.4f}%, channel_tol={channel_tolerance}) '
        f'max_channel={max_channel} '
        f'mean_abs={mean_abs:.6f}'
    )
    if significant_percent <= max_diff_percent:
        print(
            f'VERDICT: MATCHES (允许 <= {max_diff_percent:.4f}% 显著差异像素，'
            f'单通道容差 {channel_tolerance})'
        )
        return 0
    print(
        f'VERDICT: DIFFERENT (> {max_diff_percent:.4f}% 显著差异像素，'
        f'单通道容差 {channel_tolerance})'
    )
    return 3


def main(argv):
    if len(argv) >= 2:
        allowed = float(argv[2]) if len(argv) >= 3 else 0.0
        tolerance = int(argv[3]) if len(argv) >= 4 else 0
        return compare(argv[0], argv[1], allowed, tolerance)
    path = argv[0]
    w, h, bpp, px = load_png(path)
    counts = {}
    non_bg = 0
    for i in range(0, len(px), bpp):
        rgb = px[i:i + 3]
        counts[rgb] = counts.get(rgb, 0) + 1
        if rgb != b'\x11\x11\x11':
            non_bg += 1
    top = sorted(counts.items(), key=lambda kv: -kv[1])[:5]
    print(f'size={w}x{h} pixels={w*h} non_background={non_bg} ({non_bg*100.0/(w*h):.2f}%)')
    print('top colors:', [(c.hex(), n) for c, n in top])
    # 判据：至少 1% 像素不是 #111 背景 => 画了东西
    if non_bg * 1.0 / (w * h) < 0.01:
        print('VERDICT: BLANK (canvas 没画出来)')
        return 2
    print('VERDICT: PAINTED')
    return 0


if __name__ == '__main__':
    if len(sys.argv) < 2:
        print(
            'usage: png-stats.py <png> [baseline.png] '
            '[max_diff_percent] [channel_tolerance]'
        )
        sys.exit(2)
    sys.exit(main(sys.argv[1:]))
