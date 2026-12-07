"""屏幕级连拍：把窗口挪到主屏后，直接 BitBlt 屏幕上窗口所在区域
（= 用户真正看到的 DWM 合成输出，无 PrintWindow 强制重绘伪影）。"""
import ctypes, ctypes.wintypes as wt, time, os, sys, subprocess
user32 = ctypes.windll.user32
gdi32 = ctypes.windll.gdi32
user32.SetProcessDPIAware()
TITLE = "ServicePilot 管理台"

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

# 全流程：杀旧实例 → explorer 启动 → 轮询窗口 → 挪主屏 → 连拍
subprocess.run(["taskkill", "/F", "/IM", "ServicePilot.exe"], capture_output=True)
time.sleep(1.0)
print("old instance killed, launching...")
subprocess.Popen(["explorer.exe", r"F:\mytools\ServicePilot\ServicePilot.exe"])

hwnd = None
t0 = time.time()
while not hwnd and time.time() - t0 < 20:
    time.sleep(0.03)
    hwnd = find_main()
if not hwnd:
    print("NO_WINDOW"); sys.exit(1)
print(f"window appeared at {time.time()-t0:.2f}s")

# 立即还原并挪到主屏（40,40），保证 BitBlt 可用；越早挪越能覆盖启动期
user32.ShowWindow(hwnd, 9)  # SW_RESTORE
time.sleep(0.3)
r = wt.RECT(); user32.GetWindowRect(hwnd, ctypes.byref(r))
w, h = max(r.right - r.left, 900), max(r.bottom - r.top, 600)
user32.SetWindowPos(hwnd, 0, 40, 40, w, h, 0x0004)  # SWP_NOZORDER
time.sleep(1.0)
user32.SetForegroundWindow(hwnd)
time.sleep(0.3)
user32.GetWindowRect(hwnd, ctypes.byref(r))
L, T, W, H = r.left, r.top, r.right - r.left, r.bottom - r.top
print(f"window at primary ({L},{T}) {W}x{H}")

def luma_at(x, y):
    """从屏幕 DC 读单点亮度太慢——整窗一次 BitBlt 后采样"""
    return None

hdc = user32.GetDC(None)
class BMIH(ctypes.Structure):
    _fields_ = [("biSize", ctypes.c_uint32), ("biWidth", ctypes.c_int32),
                ("biHeight", ctypes.c_int32), ("biPlanes", ctypes.c_uint16),
                ("biBitCount", ctypes.c_uint16), ("biCompression", ctypes.c_uint32),
                ("biSizeImage", ctypes.c_uint32), ("biXPelsPerMeter", ctypes.c_int32),
                ("biYPelsPerMeter", ctypes.c_int32), ("biClrUsed", ctypes.c_uint32),
                ("biClrImportant", ctypes.c_uint32)]

def grab():
    mdc = gdi32.CreateCompatibleDC(hdc)
    bmp = gdi32.CreateCompatibleBitmap(hdc, W, H)
    gdi32.SelectObject(mdc, bmp)
    ok = gdi32.BitBlt(mdc, 0, 0, W, H, hdc, L, T, 0x00CC0020)
    bmi = BMIH(); bmi.biSize = ctypes.sizeof(BMIH); bmi.biWidth = W; bmi.biHeight = -H
    bmi.biPlanes = 1; bmi.biBitCount = 24
    buf = ctypes.create_string_buffer(W * H * 3)
    gdi32.GetDIBits(mdc, bmp, 0, H, buf, ctypes.byref(bmi), 0)
    gdi32.DeleteObject(bmp); gdi32.DeleteDC(mdc)
    raw = buf.raw
    if not ok:
        return None
    step = 12 * 3
    rowbytes = W * 3
    def region(x0, x1):
        tot = n = 0
        for y in range(0, H, 6):
            base = y * rowbytes
            for o in range(base + x0 * 3, base + x1 * 3, step):
                tot += 0.299 * raw[o+2] + 0.587 * raw[o+1] + 0.114 * raw[o]
                n += 1
        return tot / n
    return region(0, W), region(0, W // 5), region(W // 3, 2 * W // 3), region(4 * W // 5, W)

rows = []
prev = None
t0 = time.time()
while time.time() - t0 < 8.0:
    ts = time.time() - t0
    res = grab()
    if res is None:
        rows.append((ts, -1, 0, 0, 0, 0))
        continue
    l, ls, lm, lr = res
    d = abs(l - prev) if prev is not None else 0
    prev = l
    rows.append((ts, l, ls, lm, lr, d))
    time.sleep(0.10)

print(f"\n{'t':>6} {'luma':>7} {'d':>6} {'side':>7} {'mid':>7} {'right':>7}")
jumps = 0
for ts, l, ls, lm, lr, d in rows:
    mark = " <<<JUMP" if d > 10 else ""
    if d > 10: jumps += 1
    print(f"{ts:6.2f} {l:7.1f} {d:6.1f} {ls:7.1f} {lm:7.1f} {lr:7.1f}{mark}")
print(f"\nframes={len(rows)} jumps={jumps}")
