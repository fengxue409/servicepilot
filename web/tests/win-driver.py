"""ServicePilot 窗口驱动：找窗口 / 截图 / 真实鼠标点击
用法:
  python win-driver.py list                 # 列出 ServicePilot 相关可见窗口
  python win-driver.py shot <out.png>       # 截图应用窗口
  python win-driver.py click <x> <y>        # 窗口客户区坐标真实点击
  python win-driver.py focus                # 置前
坐标均为窗口左上角(含阴影外的边框原点 GetWindowRect)相对坐标。"""
import ctypes, ctypes.wintypes as wt, sys, time

user32 = ctypes.windll.user32
gdi32 = ctypes.windll.gdi32
user32.SetProcessDPIAware()  # 统一物理像素：GetWindowRect / SetCursorPos / 截图同一坐标系
TITLE = "ServicePilot 管理台"

def find_windows():
    out = []
    @ctypes.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)
    def cb(h, _):
        n = user32.GetWindowTextLengthW(h)
        buf = ctypes.create_unicode_buffer(n + 1)
        user32.GetWindowTextW(h, buf, n + 1)
        if buf.value and ("ServicePilot" in buf.value or TITLE in buf.value):
            r = wt.RECT()
            user32.GetWindowRect(h, ctypes.byref(r))
            out.append({"hwnd": h, "title": buf.value,
                        "visible": bool(user32.IsWindowVisible(h)),
                        "rect": (r.left, r.top, r.right, r.bottom)})
        return True
    user32.EnumWindows(cb, 0)
    return out

def main_win():
    wins = [w for w in find_windows() if w["visible"] and TITLE in w["title"]]
    # 过滤僵尸窗口：属主进程已死（打不开活进程句柄）的 Ghost 窗口
    live = []
    for w in wins:
        pid = wt.DWORD(0)
        user32.GetWindowThreadProcessId(w["hwnd"], ctypes.byref(pid))
        p = ctypes.windll.kernel32.OpenProcess(0x1000, False, pid.value)  # PROCESS_QUERY_LIMITED_INFORMATION
        if p:
            ctypes.windll.kernel32.CloseHandle(p)
            live.append(w)
    if not live:
        print("NO_MAIN_WINDOW"); print(wins); sys.exit(1)
    return live[0]

def focus(hwnd):
    user32.ShowWindow(hwnd, 9)
    user32.SetForegroundWindow(hwnd)
    time.sleep(0.3)

def click(hwnd, x, y):
    r = wt.RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(r))
    ax, ay = r.left + x, r.top + y
    user32.SetCursorPos(ax, ay)
    time.sleep(0.15)
    user32.mouse_event(2, 0, 0, 0, 0)  # LEFTDOWN
    user32.mouse_event(4, 0, 0, 0, 0)  # LEFTUP
    print(f"clicked abs=({ax},{ay})")

def shot(hwnd, path):
    r = wt.RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(r))
    w, h = r.right - r.left, r.bottom - r.top
    hdc = user32.GetWindowDC(hwnd)
    mdc = gdi32.CreateCompatibleDC(hdc)
    bmp = gdi32.CreateCompatibleBitmap(hdc, w, h)
    gdi32.SelectObject(mdc, bmp)
    # PW_RENDERFULLCONTENT(2)：WebView2/DWM 合成内容也能取到，无视遮挡与前台状态
    ok = user32.PrintWindow(hwnd, mdc, 2)
    class BMIH(ctypes.Structure):
        _fields_ = [("biSize", ctypes.c_uint32), ("biWidth", ctypes.c_int32), ("biHeight", ctypes.c_int32),
                    ("biPlanes", ctypes.c_uint16), ("biBitCount", ctypes.c_uint16), ("biCompression", ctypes.c_uint32),
                    ("biSizeImage", ctypes.c_uint32), ("biXPelsPerMeter", ctypes.c_int32), ("biYPelsPerMeter", ctypes.c_int32),
                    ("biClrUsed", ctypes.c_uint32), ("biClrImportant", ctypes.c_uint32)]
    bmi = BMIH()
    bmi.biSize = ctypes.sizeof(BMIH)
    bmi.biWidth = w
    bmi.biHeight = -h
    bmi.biPlanes = 1
    bmi.biBitCount = 32
    bmi.biCompression = 0
    data = ctypes.create_string_buffer(w * h * 4)
    gdi32.GetDIBits(mdc, bmp, 0, h, data, ctypes.byref(bmi), 0)
    from PIL import Image
    img = Image.frombuffer("RGB", (w, h), data, "raw", "BGRX", 0, 1)
    img.save(path)
    gdi32.DeleteObject(bmp); gdi32.DeleteDC(mdc); user32.ReleaseDC(hwnd, hdc)
    print(f"saved {path} ({w}x{h}) printwindow_ok={bool(ok)}")

def type_text(hwnd, text):
    """SendInput KEYEVENTF_UNICODE 逐字符键入（支持任意可见字符）；\n 映射为 Enter (VK_RETURN)"""
    focus(hwnd)
    user32.SetCursorPos(0, 0)
    time.sleep(0.2)
    class KEYBDINPUT(ctypes.Structure):
        _fields_ = [("wVk", wt.WORD), ("wScan", wt.WORD), ("dwFlags", wt.DWORD),
                    ("time", wt.DWORD), ("dwExtraInfo", ctypes.POINTER(wt.ULONG))]
    class INPUT(ctypes.Structure):
        class _U(ctypes.Union): _fields_ = [("ki", KEYBDINPUT)]
        _anonymous_ = ("u",)
        _fields_ = [("type", wt.DWORD), ("u", _U)]
    def key(scan_or_vk, flags, is_vk=False):
        inp = INPUT(type=1)
        if is_vk:
            inp.ki.wVk = scan_or_vk
        else:
            inp.ki.wScan = scan_or_vk
        inp.ki.dwFlags = flags
        user32.SendInput(1, ctypes.byref(inp), ctypes.sizeof(INPUT))
    for ch in text:
        if ch == "\n":
            key(0x0D, 0, is_vk=True)          # KEYEVENTF_=0 down
            time.sleep(0.03)
            key(0x0D, 2, is_vk=True)          # KEYEVENTF_KEYUP=2
            time.sleep(0.15)
            continue
        code = ord(ch)
        key(code, 4)                          # KEYEVENTF_UNICODE=4 down
        time.sleep(0.02)
        key(code, 4 | 2)                      # UNICODE | KEYUP
        time.sleep(0.02)
    print(f"typed {len(text)} chars")

if __name__ == "__main__":
    cmd = sys.argv[1] if len(sys.argv) > 1 else "list"
    if cmd == "list":
        for w in find_windows():
            print(w)
    elif cmd == "focus":
        w = main_win(); focus(w["hwnd"]); print("focused", w["rect"])
    elif cmd == "shot":
        w = main_win(); focus(w["hwnd"]); shot(w["hwnd"], sys.argv[2])
    elif cmd == "click":
        w = main_win(); focus(w["hwnd"]); click(w["hwnd"], int(sys.argv[2]), int(sys.argv[3]))
    elif cmd == "type":
        w = main_win(); type_text(w["hwnd"], sys.argv[2])
