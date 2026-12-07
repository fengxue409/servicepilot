"""启动 burst 连拍 v3：亮度直接从内存 RGB buffer 采样（无 PNG 解码），
PNG 仅存档（zlib level 1）。逐帧输出 (t, vis, w, h, luma, delta, 耗时)。"""
import ctypes, ctypes.wintypes as wt, sys, time, os, zlib, struct
OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "burst")
os.makedirs(OUT, exist_ok=True)
for f in os.listdir(OUT):
    os.remove(os.path.join(OUT, f))

user32 = ctypes.windll.user32
gdi32 = ctypes.windll.gdi32
user32.SetProcessDPIAware()
TITLE = "ServicePilot 管理台"

class BMIH(ctypes.Structure):
    _fields_ = [("biSize", ctypes.c_uint32), ("biWidth", ctypes.c_int32),
                ("biHeight", ctypes.c_int32), ("biPlanes", ctypes.c_uint16),
                ("biBitCount", ctypes.c_uint16), ("biCompression", ctypes.c_uint32),
                ("biSizeImage", ctypes.c_uint32), ("biXPelsPerMeter", ctypes.c_int32),
                ("biYPelsPerMeter", ctypes.c_int32), ("biClrUsed", ctypes.c_uint32),
                ("biClrImportant", ctypes.c_uint32)]

def find_main():
    res = []
    @ctypes.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)
    def cb(h, _):
        n = user32.GetWindowTextLengthW(h)
        buf = ctypes.create_unicode_buffer(n + 1)
        user32.GetWindowTextW(h, buf, n + 1)
        if TITLE in buf.value:
            pid = wt.DWORD(0)
            user32.GetWindowThreadProcessId(h, ctypes.byref(pid))
            hp = ctypes.windll.kernel32.OpenProcess(0x1000, False, pid.value)
            if hp:
                ctypes.windll.kernel32.CloseHandle(hp)
                res.append(h)
        return True
    user32.EnumWindows(cb, 0)
    return res[0] if res else None

def shot(hwnd, path):
    """返回 (w, h, 平均亮度)；失败返回 None"""
    r = wt.RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(r))
    w, h = r.right - r.left, r.bottom - r.top
    if w <= 0 or h <= 0:
        return None
    hdc = user32.GetWindowDC(hwnd)
    mdc = gdi32.CreateCompatibleDC(hdc)
    bmp = gdi32.CreateCompatibleBitmap(hdc, w, h)
    gdi32.SelectObject(mdc, bmp)
    ok = user32.PrintWindow(hwnd, mdc, 2)
    bmi = BMIH(); bmi.biSize = ctypes.sizeof(BMIH); bmi.biWidth = w; bmi.biHeight = -h
    bmi.biPlanes = 1; bmi.biBitCount = 24
    buf = ctypes.create_string_buffer(w * h * 3)
    gdi32.GetDIBits(mdc, bmp, 0, h, buf, ctypes.byref(bmi), 0)
    raw = buf.raw
    gdi32.DeleteObject(bmp); gdi32.DeleteDC(mdc); user32.ReleaseDC(hwnd, hdc)
    if not ok:
        return None
    # 亮度采样（每 12 像素一步），BGR 顺序；分三区：左(侧栏)/中/右
    step = 12 * 3
    rowbytes = w * 3
    def region_luma(x0, x1):
        tot = n = 0
        for y in range(0, h, 6):
            base = y * rowbytes
            for o in range(base + x0 * 3, base + x1 * 3, step):
                tot += 0.299 * raw[o+2] + 0.587 * raw[o+1] + 0.114 * raw[o]
                n += 1
        return tot / n
    luma = region_luma(0, w)
    lside = region_luma(0, w // 5)
    lmid = region_luma(w // 3, 2 * w // 3)
    lright = region_luma(4 * w // 5, w)
    # 密集采样模式不存档（存档拖慢到 2s/帧）；需要看帧时设 SP_SAVE_PNG=1
    if os.environ.get("SP_SAVE_PNG"):
        ba = bytearray(raw)
        ba[0::3], ba[2::3] = raw[2::3], raw[0::3]
        def chunk(typ, data):
            c = struct.pack(">I", len(data)) + typ + data
            return c + struct.pack(">I", zlib.crc32(typ + data) & 0xffffffff)
        ihdr = struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)
        full = bytes(ba)
        rawp = b"".join(b"\x00" + full[y*w*3:(y+1)*w*3] for y in range(h))
        open(path, "wb").write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(rawp, 1)) + chunk(b"IEND", b""))
    return (w, h, luma, lside, lmid, lright)

# 等待窗口
hwnd = None
t0 = time.time()
while time.time() - t0 < 20:
    hwnd = find_main()
    if hwnd:
        break
    time.sleep(0.06)
if not hwnd:
    print("NO_WINDOW")
    sys.exit(1)
print(f"window found at {(time.time()-t0)*1000:.0f}ms hwnd={hex(hwnd)}")

rows = []
prev = None
t0 = time.time()
while time.time() - t0 < 9.0:
    ts = time.time() - t0
    vis = bool(user32.IsWindowVisible(hwnd))
    res = shot(hwnd, os.path.join(OUT, f"f_{len(rows):03d}.png"))
    if res is None:
        rows.append((ts, vis, 0, 0, -1, 0, 0))
        continue
    w, h, luma, lside, lmid, lright = res
    d = abs(luma - prev) if prev is not None else 0
    prev = luma
    rows.append((ts, vis, w, h, luma, d, time.time() - t0 - ts, lside, lmid, lright))
    time.sleep(0.12)

print(f"\n{'t':>6} {'vis':>3} {'size':>10} {'luma':>7} {'d':>6} {'cost':>6}  {'side':>6} {'mid':>6} {'right':>6}")
jumps = 0
for ts, vis, w, h, luma, d, cost, lside, lmid, lright in rows:
    mark = ""
    if d > 10:
        mark = " <<<JUMP"
        jumps += 1
    print(f"{ts:6.2f} {int(vis):3d} {w:4d}x{h:4d} {luma:7.1f} {d:6.1f} {cost:6.2f}  {lside:6.1f} {lmid:6.1f} {lright:6.1f}{mark}")
print(f"\nframes={len(rows)} jumps={jumps}")
