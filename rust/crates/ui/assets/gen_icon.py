"""生成 FTP Studio 图标：渐变圆角底 + 上传箭头 + 服务器容器。

纯标准库实现（zlib 手写 PNG），4x 超采样抗锯齿。
输出：icon_512.png、icon.ico（多尺寸）
"""

import os
import struct
import zlib

SIZE = 512
SS = 4  # 超采样倍数
N = SIZE * SS

# 品牌色
C1 = (0x4D, 0xD4, 0xC8)  # 青绿
C2 = (0x3B, 0x9D, 0xFF)  # 蓝


def lerp(a, b, t):
    return a + (b - a) * t


def rounded_rect_sdf(px, py, cx, cy, hw, hh, r):
    """圆角矩形有向距离场，<=0 表示在内部。"""
    qx = abs(px - cx) - hw + r
    qy = abs(py - cy) - hh + r
    ox = max(qx, 0.0)
    oy = max(qy, 0.0)
    return (ox * ox + oy * oy) ** 0.5 + min(max(qx, qy), 0.0) - r


def triangle_sdf(px, py, p0, p1, p2):
    """三角形内部判定（重心坐标法）。"""
    def sign(ax, ay, bx, by, cx, cy):
        return (ax - cx) * (by - cy) - (bx - cx) * (ay - cy)

    d1 = sign(px, py, p0[0], p0[1], p1[0], p1[1])
    d2 = sign(px, py, p1[0], p1[1], p2[0], p2[1])
    d3 = sign(px, py, p2[0], p2[1], p0[0], p0[1])
    has_neg = d1 < 0 or d2 < 0 or d3 < 0
    has_pos = d1 > 0 or d2 > 0 or d3 > 0
    return 0.0 if not (has_neg and has_pos) else 1.0


def build():
    # 形状定义（512 坐标系）
    bg_c, bg_hw, bg_hh, bg_r = 256.0, 240.0, 240.0, 108.0

    # 箭头（向上）
    shaft = (256.0, 196.0, 13.0, 52.0, 6.0)   # cx, cy, hw, hh, r
    head = ((256.0, 118.0), (196.0, 196.0), (316.0, 196.0))

    # 服务器容器
    box = (256.0, 344.0, 112.0, 44.0, 18.0)   # cx, cy, hw, hh, r
    # 容器上的两条指示灯
    led1 = (214.0, 344.0, 10.0, 10.0, 5.0)
    led2 = (252.0, 344.0, 10.0, 10.0, 5.0)
    led3 = (290.0, 344.0, 10.0, 10.0, 5.0)

    rows = []
    for y in range(N):
        row = bytearray()
        row.append(0)  # filter type 0
        py = y / SS
        for x in range(N):
            px = x / SS

            # 背景圆角矩形
            d = rounded_rect_sdf(px, py, bg_c, bg_c, bg_hw, bg_hh, bg_r)
            if d > 0:
                row.extend((0, 0, 0, 0))
                continue

            # 背景渐变：左上 → 右下
            t = (px + py) / (2.0 * SIZE)
            t = max(0.0, min(1.0, t))
            r = lerp(C1[0], C2[0], t)
            g = lerp(C1[1], C2[1], t)
            b = lerp(C1[2], C2[2], t)

            # 前景：箭头
            a_shaft = rounded_rect_sdf(px, py, *shaft) <= 0
            a_head = triangle_sdf(px, py, *head) < 0.5
            # 前景：容器
            in_box = rounded_rect_sdf(px, py, *box) <= 0
            in_led = any(
                rounded_rect_sdf(px, py, *led) <= 0 for led in (led1, led2, led3)
            )

            if a_shaft or a_head:
                # 白色箭头
                r, g, b = 255, 255, 255
            elif in_box and not in_led:
                r, g, b = 255, 255, 255
            elif in_led:
                # 指示灯用品牌色，制造层次
                r, g, b = C2[0], C2[1], C2[2]

            row.extend((int(r), int(g), int(b), 255))
        rows.append(bytes(row))

    return rows


def downsample(rows):
    """SS 倍超采样 → 目标尺寸（盒式滤波）。"""
    out = []
    for oy in range(SIZE):
        row = bytearray()
        row.append(0)
        for ox in range(SIZE):
            rs = gs = bs = a_s = 0
            for dy in range(SS):
                base = rows[oy * SS + dy]
                for dx in range(SS):
                    off = 1 + (ox * SS + dx) * 4
                    rs += base[off]
                    gs += base[off + 1]
                    bs += base[off + 2]
                    a_s += base[off + 3]
            n = SS * SS
            row.extend((rs // n, gs // n, bs // n, a_s // n))
        out.append(bytes(row))
    return out


def write_png(path, rows, size):
    raw = b"".join(rows)

    def chunk(tag, data):
        c = tag + data
        return struct.pack(">I", len(data)) + c + struct.pack(">I", zlib.crc32(c) & 0xFFFFFFFF)

    png = b"\x89PNG\r\n\x1a\n"
    png += chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0))
    png += chunk(b"IDAT", zlib.compress(raw, 9))
    png += chunk(b"IEND", b"")
    with open(path, "wb") as f:
        f.write(png)
    return png


def resize_nearest(rows, size, target):
    step = size / target
    out = []
    for oy in range(target):
        row = bytearray()
        row.append(0)
        for ox in range(target):
            sx = int(ox * step)
            sy = int(oy * step)
            base = rows[sy]
            off = 1 + sx * 4
            row.extend(base[off:off + 4])
        out.append(bytes(row))
    return out


def write_ico(path, png_by_size):
    """多尺寸 ICO，每帧用 PNG 压缩（Vista+ 支持）。"""
    sizes = sorted(png_by_size.keys())
    header = struct.pack("<HHH", 0, 1, len(sizes))
    entries = b""
    data = b""
    offset = 6 + 16 * len(sizes)
    for s in sizes:
        png = png_by_size[s]
        w = 0 if s >= 256 else s
        entries += struct.pack("<BBBBHHII", w, w, 0, 0, 1, 32, len(png), offset)
        data += png
        offset += len(png)
    with open(path, "wb") as f:
        f.write(header + entries + data)


def main():
    here = os.path.dirname(os.path.abspath(__file__))
    print("rendering", N, "x", N, "...")
    rows_hi = build()
    print("downsampling...")
    rows = downsample(rows_hi)

    png512 = write_png(os.path.join(here, "icon_512.png"), rows, SIZE)
    print("wrote icon_512.png")

    png_by_size = {512: png512}
    for s in (256, 128, 64, 48, 32, 16):
        small = resize_nearest(rows, SIZE, s)
        png_by_size[s] = write_png(os.path.join(here, f"icon_{s}.png"), small, s)
    print("wrote", len(png_by_size), "sizes")

    write_ico(os.path.join(here, "icon.ico"), {k: v for k, v in png_by_size.items() if k <= 256})
    print("wrote icon.ico")


if __name__ == "__main__":
    main()
