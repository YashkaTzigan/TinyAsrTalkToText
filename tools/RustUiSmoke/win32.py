"""Small Win32 driver. Never switch the input desktop or synthesize user input."""
import ctypes as C
from ctypes import wintypes as W
from contextlib import contextmanager
import os
from pathlib import Path
import struct
import subprocess
import sys
import time
import uuid

BRAND = 'TinyAsrTalkToText'
MAIN_CLASS = BRAND + '.Main'
SETTINGS_CLASS = BRAND + '.Settings'
OVERLAY_CLASS = BRAND + '.RecognitionOverlay'

U = C.WinDLL('user32', use_last_error=True)
K = C.WinDLL('kernel32', use_last_error=True)
G = C.WinDLL('gdi32', use_last_error=True)
H, P, D, B, I = W.HANDLE, C.c_void_p, W.DWORD, W.BOOL, C.c_int
S, Z, T = C.c_ssize_t, C.c_size_t, W.LPCWSTR


def bind(dll, name, result, *args):
    fn = getattr(dll, name)
    fn.restype, fn.argtypes = result, args
    return fn


def ok(value):
    if not value:
        raise C.WinError(C.get_last_error())
    return value


create_desktop = bind(U, 'CreateDesktopW', H, T, T, P, D, D, P)
open_desktop = bind(U, 'OpenDesktopW', H, T, D, B, D)
close_desktop = bind(U, 'CloseDesktop', B, H)
set_desktop = bind(U, 'SetThreadDesktop', B, H)
thread_desktop = bind(U, 'GetThreadDesktop', H, D)
thread_id = bind(K, 'GetCurrentThreadId', D)
callback = C.WINFUNCTYPE(B, H, S)
enum = bind(U, 'EnumDesktopWindows', B, H, callback, S)
get_pid = bind(U, 'GetWindowThreadProcessId', D, H, C.POINTER(D))
get_class = bind(U, 'GetClassNameW', I, H, W.LPWSTR, I)
get_item = bind(U, 'GetDlgItem', H, H, I)
owner = bind(U, 'GetWindow', H, H, W.UINT)
visible = bind(U, 'IsWindowVisible', B, H)
enabled = bind(U, 'IsWindowEnabled', B, H)
send = bind(U, 'SendMessageTimeoutW', S, H, W.UINT, Z, S, W.UINT, W.UINT, C.POINTER(Z))
wait_handle = bind(K, 'WaitForSingleObject', D, H, D)
exit_code = bind(K, 'GetExitCodeProcess', B, H, C.POINTER(D))
terminate = bind(K, 'TerminateProcess', B, H, W.UINT)
close = bind(K, 'CloseHandle', B, H)


@contextmanager
def desktop(name=None):
    previous = ok(thread_desktop(thread_id()))
    # No DESKTOP_SWITCHDESKTOP; nothing here can make this desktop the input desktop.
    access = 0x00CF  # read/create window/create menu/hook control/enumerate/write objects
    if name is None:
        name = BRAND + 'Smoke_' + uuid.uuid4().hex
        desk = ok(create_desktop(name, None, None, 0, access, None))
    else:
        desk = ok(open_desktop(name, 0, False, access))
    try:
        ok(set_desktop(desk))
        try:
            yield name, desk
        finally:
            ok(set_desktop(previous))
    finally:
        ok(close_desktop(desk))


class Startup(C.Structure):
    _fields_ = [('cb', D), ('lpReserved', T), ('lpDesktop', T), ('lpTitle', T),
                *[(key, D) for key in ('x', 'y', 'dx', 'dy', 'cx', 'cy', 'fill', 'flags')],
                ('show', W.WORD), ('reserved', W.WORD), ('bytes', P),
                ('stdin', H), ('stdout', H), ('stderr', H)]


class ProcessInfo(C.Structure):
    _fields_ = [('process', H), ('thread', H), ('pid', D), ('tid', D)]


create_process = bind(K, 'CreateProcessW', B, T, W.LPWSTR, P, P, B, D, P, T,
                      C.POINTER(Startup), C.POINTER(ProcessInfo))


def belongs(h, pid):
    actual = D()
    return bool(h and get_pid(h, C.byref(actual)) and actual.value == pid)


def class_name(h):
    buf = C.create_unicode_buffer(128)
    ok(get_class(h, buf, len(buf)))
    return buf.value


class App:
    def __init__(self, exe, profile, tmp, desk):
        self.name, self.desktop = desk
        si, pi = Startup(), ProcessInfo()
        si.cb, si.lpDesktop = C.sizeof(si), self.name
        env = dict(os.environ, LOCALAPPDATA=str(profile), APPDATA=str(profile),
                   TINYASRTALKTOTEXT_PROFILE_DIR=str(profile), TEMP=str(tmp), TMP=str(tmp))
        env.pop('RECH_PROFILE_DIR', None)  # Never inherit an old profile override.
        block = C.create_unicode_buffer('\0'.join(f'{k}={v}' for k, v in sorted(env.items(), key=lambda kv: kv[0].upper())) + '\0')
        cmd = C.create_unicode_buffer(subprocess.list2cmdline([str(exe)]))
        ok(create_process(str(exe), cmd, None, None, False, 0x400, block, str(tmp), C.byref(si), C.byref(pi)))
        self.handle, self.pid = pi.process, pi.pid
        close(pi.thread)

    def poll(self):
        code = wait_handle(self.handle, 0)
        if code == 258:
            return None
        if code != 0:
            raise C.WinError(C.get_last_error())
        value = D()
        ok(exit_code(self.handle, C.byref(value)))
        return value.value

    def wait(self, description, test, seconds=15):
        until = time.monotonic() + seconds
        while time.monotonic() < until:
            rc = self.poll()
            if rc is not None:
                raise RuntimeError(f'{description}: процесс {self.pid} завершился с кодом {rc}')
            result = test()
            if result:
                return result
            time.sleep(.1)
        raise TimeoutError(description)

    def window(self, cls):
        matches = []
        @callback
        def visit(h, _):
            if belongs(h, self.pid) and visible(h) and class_name(h) == cls:
                matches.append(h)
            return True
        # On an empty desktop the API returns FALSE without setting last error.
        C.set_last_error(0)
        if not enum(self.desktop, visit, 0) and C.get_last_error():
            raise C.WinError(C.get_last_error())
        if len(matches) > 1:
            raise RuntimeError(f'Неоднозначное окно {cls}')
        return next(iter(matches), None)

    def control(self, parent, number):
        if not belongs(parent, self.pid):
            raise RuntimeError('Окно не принадлежит тестовому процессу')
        h = get_item(parent, number)
        if not belongs(h, self.pid):
            raise RuntimeError(f'Не найден контрол {number} в {class_name(parent)}')
        return h

    def msg(self, h, message, w=0, l=0):
        if self.poll() is not None or not belongs(h, self.pid):
            raise RuntimeError('Отказ: HWND больше не принадлежит тестовому процессу')
        result = Z()
        # BLOCK | ABORTIFHUNG. ERRORONEXIT would also reject successful WM_CLOSE.
        ok(send(h, message, w, l, 3, 4000, C.byref(result)))
        return result.value

    def text(self, parent, number=None):
        h = parent if number is None else self.control(parent, number)
        n = self.msg(h, 0x000E)  # WM_GETTEXTLENGTH
        if n > 131072:
            raise ValueError('Неожиданно длинный текст контрола')
        buf = C.create_unicode_buffer(n + 1)
        self.msg(h, 0x000D, len(buf), C.addressof(buf))
        return buf.value

    def click(self, parent, number):
        # Strict allowlist: never invoke capture, mic test, copy, paste, or a file dialog.
        safe = {MAIN_CLASS: {100, 101, 103, 109, 111, 112, 113}, SETTINGS_CLASS: {211, 212}}
        if number not in safe.get(class_name(parent), set()):
            raise ValueError(f'Недопустимая кнопка {number}')
        h = self.control(parent, number)
        if not visible(h) or not enabled(h) or not enabled(parent):
            raise RuntimeError(f'Кнопка {number} недоступна')
        if number == 211:
            # Save may open a modal MessageBox: do not block its message pump.
            ok(bind(U, 'PostMessageW', B, H, W.UINT, Z, S)(h, 0x00F5, 0, 0))
        else:
            self.msg(h, 0x00F5)  # BM_CLICK

    def finish(self, main):
        self.msg(main, 0x0010)  # WM_CLOSE
        if wait_handle(self.handle, 10000) != 0 or self.poll() != 0:
            raise RuntimeError('Нет штатного выхода из приложения')

    def dispose(self):
        try:
            if self.poll() is None:
                ok(terminate(self.handle, 1))
                if wait_handle(self.handle, 5000) != 0:
                    raise RuntimeError('Не удалось дождаться остановки тестового процесса')
        finally:
            close(self.handle)


def capture(name, pid, h, path):
    # A separate helper bounds synchronous PrintWindow even for a hung app.
    subprocess.run([sys.executable, '-I', '-B', __file__, name, str(pid), str(h), str(path)],
                   check=True, timeout=8)


def print_window(h, path):
    rect = W.RECT()
    ok(bind(U, 'GetWindowRect', B, H, C.POINTER(W.RECT))(h, C.byref(rect)))
    w, height = rect.right - rect.left, rect.bottom - rect.top
    if not (1 <= w <= 8192 and 1 <= height <= 8192):
        raise ValueError('Недопустимый размер окна')
    size = w * height * 4
    hdr = struct.pack('<IiiHHIIiiII', 40, w, height, 1, 32, 0, size, 0, 0, 0, 0)
    dc = ok(bind(G, 'CreateCompatibleDC', H, H)(None))
    try:
        bits = P()
        bitmap = ok(bind(G, 'CreateDIBSection', H, H, P, W.UINT, C.POINTER(P), H, D)(
            dc, C.create_string_buffer(hdr), 0, C.byref(bits), None, 0))
        try:
            select = bind(G, 'SelectObject', H, H, H)
            old = ok(select(dc, bitmap))
            try:
                ok(bind(U, 'PrintWindow', B, H, H, W.UINT)(h, dc, 2))
                bind(G, 'GdiFlush', B)()
                pixels = C.string_at(bits, size)
                if pixels.count(pixels[:4]) == w * height:
                    raise ValueError('Одноцветный снимок')
                path.write_bytes(struct.pack('<2sIHHI', b'BM', size + 54, 0, 0, 54) + hdr + pixels)
            finally:
                select(dc, old)
        finally:
            bind(G, 'DeleteObject', B, H)(bitmap)
    finally:
        bind(G, 'DeleteDC', B, H)(dc)


if __name__ == '__main__':
    _, name, pid, hwnd, out = sys.argv
    with desktop(name):
        h = int(hwnd)
        if not belongs(h, int(pid)) or class_name(h) not in (MAIN_CLASS, SETTINGS_CLASS):
            raise RuntimeError('Отказ от захвата чужого окна')
        bind(U, 'SetProcessDPIAware', B)()
        print_window(h, Path(out))
