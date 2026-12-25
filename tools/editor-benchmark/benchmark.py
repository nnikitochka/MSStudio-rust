#!/usr/bin/env python3
"""Изолированное сравнение редакторов, Linux/KWin/XWayland, без pip."""
import argparse
import ctypes as C
import hashlib
import json
import os
from pathlib import Path
import re
import select
import signal as signals
import shlex
import shutil
import subprocess as sp
import sys
import tempfile
import time

# Одна редактируемая вкладка. 24 000 строк с хвостом проходят предел редактора в 25 000.
CASES = (("yaml-small", "yml", 100), ("yaml-rich", "yml", 4_000),
         ("yaml-large", "yml", 24_000),
         ("json-small", "json", 100), ("json-large", "json", 22_000))

def make_source(name, ext, count):
    if name == "yaml-rich":
        return "".join(f"name{i:05}: worker{i:05} # zone label; " + "x" * 75 + "\n"
                       for i in range(count))
    if ext == "yml":
        return "".join(f"name{i:05}: worker{i:05} # worker label\n" for i in range(count))
    return "{\n" + ",\n".join(f'  "name{i:05}": "worker{i:05}"' for i in range(count)) + "\n}\n"

def seed(work, name, ext, count):
    server = work / "server"
    catalog = work / "data/msstudio/projects"
    config = work / "config/msstudio"
    for folder in (server, catalog, config):
        folder.mkdir(parents=True)
    file = server / ("bench." + ext)
    source = make_source(name, ext, count).encode()
    assert len(source) <= 1024**2 and source.count(b"\n") + 1 <= 25_000
    file.write_bytes(source)
    (catalog / "catalog.lock").touch()
    (config / "session.lock").touch()
    (catalog / "projects.json").write_text(json.dumps({"version": 1, "projects": [
        {"id": 1, "name": "Editor benchmark", "roots": [
            {"id": 1, "name": "Synthetic", "path": str(server), "core": {"status": "unknown"}}]}
    ]}))
    panels = {"visible": [True, False, False], "project_size": 2500, "terminal_size": 2900,
              "details_size": 2500, "maximized": None, "focus": None, "restore": None}
    (config / "session.json").write_text(json.dumps({"version": 1, "state": {
        "last_project": 1, "projects": [{"project_id": 1, "active_root": 1,
            "project_root_expanded": True, "expanded": [], "selected": None, "tabs": [],
            "active": None, "tree_scroll_by_root": {"1": [0.0, 0.0]}, "panels": panels}],
        "panels": panels, "window": {"inner_size": [1180, 760], "outer_position": [160.0, 170.0],
                                    "maximized": False}}}))
    return file, source

def until(func, desc, timeout=5.0, interval=.002):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        found = func()
        if found:
            return found
        time.sleep(interval)
    raise RuntimeError(f"таймаут: {desc}")

class XImage(C.Structure):
    _fields_ = [(name, C.c_int) for name in ("width", "height", "xoffset", "format")] + [
        ("data", C.c_void_p)] + [(name, C.c_int) for name in ("byte_order", "bitmap_unit",
        "bitmap_bit_order", "bitmap_pad", "depth", "bytes_per_line", "bits_per_pixel")]

class Window:
    def __init__(self, process):
        self.lib = C.CDLL("libX11.so.6")
        self.lib.XOpenDisplay.argtypes = [C.c_char_p]
        self.lib.XOpenDisplay.restype = C.c_void_p
        self.display = self.lib.XOpenDisplay(None)
        assert self.display, "Изолированный XWayland недоступен"
        self.lib.XCloseDisplay.argtypes = [C.c_void_p]
        self.lib.XGetGeometry.argtypes = [C.c_void_p, C.c_ulong, C.POINTER(C.c_ulong),
            C.POINTER(C.c_int), C.POINTER(C.c_int), *[C.POINTER(C.c_uint)] * 4]
        self.lib.XDefaultRootWindow.argtypes = [C.c_void_p]
        self.lib.XDefaultRootWindow.restype = C.c_ulong
        self.lib.XTranslateCoordinates.argtypes = [C.c_void_p, C.c_ulong, C.c_ulong,
            C.c_int, C.c_int, C.POINTER(C.c_int), C.POINTER(C.c_int), C.POINTER(C.c_ulong)]
        self.lib.XGetImage.argtypes = [C.c_void_p, C.c_ulong, C.c_int, C.c_int, C.c_uint,
                                     C.c_uint, C.c_ulong, C.c_int]
        self.lib.XGetImage.restype = C.POINTER(XImage)
        self.lib.XDestroyImage.argtypes = [C.POINTER(XImage)]
        def identify():
            ids = sp.check_output(["xprop", "-root", "_NET_CLIENT_LIST"], text=True)
            for item in re.findall(r"0x[0-9a-f]+", ids):
                value = sp.check_output(["xprop", "-id", item, "_NET_WM_PID"], text=True)
                if value.strip().endswith(f" = {process.pid}"):
                    return int(item, 16)
        self.id = until(identify, "окно MS Studio", timeout=10)
        root, x, y = C.c_ulong(), C.c_int(), C.c_int()
        width, height, border, depth = (C.c_uint() for _ in range(4))
        assert self.lib.XGetGeometry(self.display, self.id, C.byref(root), C.byref(x), C.byref(y),
                                     C.byref(width), C.byref(height), C.byref(border), C.byref(depth))
        if (width.value, height.value) != (1180, 760):
            raise RuntimeError(f"неподдерживаемая геометрия окна: {width.value}×{height.value}")
        x, y, child = C.c_int(), C.c_int(), C.c_ulong()
        assert self.lib.XTranslateCoordinates(self.display, self.id,
            self.lib.XDefaultRootWindow(self.display), 0, 0, C.byref(x), C.byref(y), C.byref(child))
        self.x, self.y = x.value, y.value

    def pixels(self, x, y, w, h):
        image = self.lib.XGetImage(self.display, self.id, x, y, w, h, C.c_ulong(-1).value, 2)
        assert image, "XGetImage"
        try:
            meta = image.contents
            assert meta.byte_order == 0 and meta.bits_per_pixel == 32 and meta.bytes_per_line == w * 4
            return C.string_at(meta.data, meta.bytes_per_line * h)
        finally:
            self.lib.XDestroyImage(image)

    def close(self):
        self.lib.XCloseDisplay(self.display)

def memory(pid):
    path = Path(f"/proc/{pid}/smaps_rollup")
    data = dict(re.findall(r"^(Pss|Rss|Private_Dirty):\s+(\d+) kB$", path.read_text(), re.M))
    return {key: round(int(value) / 1024, 2) for key, value in data.items()}

def memory_breakdown(pid):
    """Агрегаты /proc только тестового процесса; не сохраняем имена файлов и адреса."""
    groups = {}
    kind = "other"
    for line in Path(f"/proc/{pid}/smaps").read_text().splitlines():
        if re.match(r"^[0-9a-f]+-[0-9a-f]+ ", line):
            parts = line.split(None, 5)
            path = parts[5] if len(parts) == 6 else ""
            if path == "[heap]":
                kind = "heap"
            elif not path or path.startswith("[anon"):
                kind = "anonymous"
            elif path.startswith("/dev/"):
                kind = "device"
            elif path.startswith("/"):
                kind = "file"
            else:
                kind = "other"
        elif match := re.match(r"^(Pss|Rss|Private_Dirty):\s+(\d+) kB$", line):
            bucket = groups.setdefault(kind, {})
            bucket[match[1]] = bucket.get(match[1], 0) + int(match[2])
    return groups


def cpu_ticks(pid):
    fields = Path(f"/proc/{pid}/stat").read_text().split(") ", 1)[1].split()
    return int(fields[11]) + int(fields[12])

def measure(args, case, run):
    name, ext, count = case
    work = args.work / f"{name}-{run}"
    file, source = seed(work, name, ext, count)
    env = os.environ.copy()
    env.pop("WAYLAND_DISPLAY", None)
    env.update({f"XDG_{key}_HOME": str(work / key.lower()) for key in
                ("DATA", "CONFIG", "CACHE", "STATE")})
    with (work / "app.log").open("w") as log:
        clock = time.perf_counter
        started = clock()
        app = sp.Popen([str(args.binary), "--gpu-info", *args.editor_arg], env=env,
                       stdout=log, stderr=log)
        kbd = None
        window = None
        try:
            window = Window(app)
            # Отсчитываем появление рабочей сцены отдельно от открытия файла.
            def rendered():
                pixels = window.pixels(30, 65, 260, 100)
                return pixels.count(b"\x1c\x1a\x19") > 1000
            until(rendered, "основная сцена")
            startup = (clock() - started) * 1000
            time.sleep(.65)

            kbd = sp.Popen([str(args.input)], stdin=sp.PIPE, stdout=sp.PIPE, text=True)
            def signal(*parts):
                kbd.stdin.write(" ".join(map(str, parts)) + "\n")
                kbd.stdin.flush()
                if not select.select([kbd.stdout], [], [], 3)[0]:
                    raise RuntimeError(f"таймаут ввода: {parts}")
                assert kbd.stdout.readline().strip() == "OK", parts
            def point(x, y):
                signal("m", window.x + x, window.y + y)
                time.sleep(.05)
            def button():
                signal("b", 272, 1)
                time.sleep(.025)
                released = clock()
                signal("b", 272, 0)
                return released
            def key(code, ctrl=False):
                if ctrl:
                    signal("k", 29, 1)
                signal("k", code, 1)
                signal("k", code, 0)
                if ctrl:
                    signal("k", 29, 0)

            area = (360, 85, 555, 250)
            key_color = b"\x6d\x8e\xcf" if ext == "yml" else b"\xbb\x7d\xc7"
            text_color = b"\xc4\xbe\xbc"
            def contains_text():
                pixels = window.pixels(*area)
                return pixels.count(key_color) + pixels.count(text_color) > 40
            assert not contains_text(), "Документ открылся до клика"
            unopened_mem = memory(app.pid)
            point(120, 115)
            button()
            time.sleep(.06)
            t0 = button()
            until(contains_text, "текст редактора", timeout=10)
            opening = (clock() - t0) * 1000
            time.sleep(1.2)
            signal("m", window.x + 660, window.y + 175)
            time.sleep(.15)
            ticks_before = cpu_ticks(app.pid)
            idle0 = clock()
            time.sleep(args.idle)
            quiet = clock() - idle0
            ticks = cpu_ticks(app.pid) - ticks_before
            idle_mem = memory(app.pid)

            # Цветные пиксели определяют область первой строки, исключая номера и каретку.
            x, y, w, h = area
            pixels = window.pixels(*area)
            highlighted = pixels.count(key_color) > 40
            # При отключённой из-за лимита подсветке не путать одиночную
            # открывающую скобку JSON с первой строкой ключа.
            if args.require_stable_highlight and name in ("yaml-small", "yaml-rich", "json-small"):
                assert highlighted, "Нет ожидаемой подсветки ключей в исходном кадре"
            ink = key_color if highlighted else text_color
            spotted = [(x + i % w, y + i // w) for i in range(w * h)
                       if pixels[4*i:4*i+3] == ink]
            if ext == "json" and not highlighted:
                second_line = min(y for _, y in spotted) + 18
                spotted = [(px, py) for px, py in spotted if py >= second_line]
            first_y = min(y for _, y in spotted)
            first_x = min(x for x, y in spotted if y < first_y + 12)
            point(first_x + 25, first_y + 4)
            button()
            key(102, ctrl=True)  # к началу документа
            time.sleep(.06)
            if ext == "json":
                key(108)  # первый ключ на второй строке
                time.sleep(.06)
                for _ in range(3):  # два пробела и кавычка, без контекстного Smart Home
                    key(106)
                    time.sleep(.03)
            time.sleep(.15)
            roi = (first_x + 18, first_y, 95, 10)
            delays = []
            edits = []
            diagnostic_captured = False
            changes = source.replace(b'name00000', b'zname00000', 1)
            highlight_after_insert = []
            for _ in range(args.edits):
                before = window.pixels(*roi)
                t0 = clock()
                key(44)  # evdev KEY_Z; раскладка изолированного KWin
                def changed_row():
                    frame = window.pixels(*roi)
                    return frame if frame != before else None
                frame = until(changed_row, "знак виден в кадре")
                delays.append((clock() - t0) * 1000)
                if highlighted:
                    visible = key_color in frame
                    highlight_after_insert.append(visible)
                    if args.require_stable_highlight:
                        assert key_color in before and visible, "Подсветка ключа исчезла при вводе"
                sample = memory(app.pid)
                edits.append(sample)
                if (args.memory_alert is not None
                    and sample["Pss"] >= args.memory_alert and not diagnostic_captured):
                    (work / "memory-at-threshold.json").write_text(json.dumps({
                        "sample_mib": sample, "insert": len(edits),
                        "groups_kib": memory_breakdown(app.pid),
                    }, indent=2))
                    diagnostic_captured = True
                until(lambda: file.read_bytes() == changes, "введённый знак сохранён")
                edited = window.pixels(*roi)
                key(14)
                until(lambda: window.pixels(*roi) != edited, "Backspace виден в кадре")
                until(lambda: file.read_bytes() == source, "исходные байты восстановлены")
            scroll = []
            scroll_roi = (first_x + 10, first_y, 95, 120)
            point(first_x + 120, first_y + 100)
            for direction in (120, -120) * (args.edits // 2):
                previous = window.pixels(*scroll_roi)
                t0 = clock()
                signal("a", 0, direction)
                until(lambda: window.pixels(*scroll_roi) != previous, "прокрутка изменила кадр")
                scroll.append((clock() - t0) * 1000)
                time.sleep(.25)
            assert file.read_bytes() == source
            final_memory = None
            if args.post_idle:
                time.sleep(args.post_idle)
                final_memory = memory(app.pid)
                assert file.read_bytes() == source
            text = (work / "app.log").read_text()
            assert "WGPU_BACKEND=Vulkan" in text and "1180x760 scale=1" in text, text
            match = re.search(r"^EDITOR_BACKEND=(.*)$", text, re.M)
            backend = match[1] if match else None
            if args.expect_editor_backend:
                assert backend == args.expect_editor_backend, f"Неверный backend: {backend!r}"
            return dict(case=name, run=run, bytes=len(source), lines=source.count(b"\n")+1,
                        ready_ms=startup, open_ms=opening, highlighted=highlighted,
                        editor_backend=backend, highlight_after_insert=highlight_after_insert,
                        input_ms=delays, scroll_ms=scroll,
                        idle_sec=quiet, idle_cpu_ticks=ticks, ticks_per_sec=os.sysconf("SC_CLK_TCK"),
                        unopened_mib=unopened_mem,
                        idle_mib=idle_mem, input_pss_mib=[sample["Pss"] for sample in edits],
                        input_mib=edits, post_idle_mib=final_memory)
        finally:
            try:
                if kbd is not None:
                    kbd.stdin.close()
                    try:
                        kbd.wait(timeout=3)
                    except sp.TimeoutExpired:
                        kbd.kill()
                        kbd.wait()
            finally:
                if window:
                    window.close()
                app.terminate()
                try:
                    app.wait(timeout=5)
                except sp.TimeoutExpired:
                    app.kill()
                    app.wait()

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path("target/release/msstudio"))
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--input", type=Path, required=True, help="Изолированный KWin fake_input helper")
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--edits", type=int, default=6)
    parser.add_argument("--idle", type=float, default=3.)
    parser.add_argument("--editor-arg", action="append", default=[], help="Аргумент сравниваемой сборки")
    parser.add_argument("--expect-editor-backend", choices=("custom", "experimental", "textedit"),
                        help="custom — текущая сборка; experimental/textedit — исторические сборки")
    parser.add_argument("--require-stable-highlight", action="store_true",
                        help="Проверить цвет ключа в первом изменившемся кадре")
    parser.add_argument("--post-idle", type=float, default=0,
                        help="Дополнительный замер памяти после правок в покое (сек.)")
    parser.add_argument("--memory-alert", type=float,
                        help="При первом PSS >= порога (МиБ) собрать агрегат smaps")
    parser.add_argument("--cases", nargs="+", choices=[case[0] for case in CASES])
    parser.add_argument("--inside", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if not (1 <= args.runs <= 8 and 2 <= args.edits <= 30 and 0.1 <= args.idle <= 30):
        parser.error("Допустимы 1–8 запусков, 2–30 правок, 0.1–30 с простоя")
    for executable in (args.binary, args.input):
        if not executable.is_file() or not os.access(executable, os.X_OK):
            parser.error(f"не найден исполняемый файл: {executable}")
    if not 0 <= args.post_idle <= 30 or (
        args.memory_alert is not None and not 0 < args.memory_alert <= 16_384
    ):
        parser.error("Допустимы 0–30 с дополнительного простоя и порог 0–16384 МиБ")
    args.binary = args.binary.resolve()
    args.input = args.input.resolve()
    args.work = args.work.resolve()
    if args.inside:
        if (os.environ.get("WAYLAND_DISPLAY") != "msstudio-bench"
            or os.environ.get("MSSTUDIO_BENCH_ROOT") != str(args.work)):
            parser.error("Нужен изолированный compositor из этого скрипта")
        output = args.work / "results.jsonl"
        with output.open("x") as stream:
            for run in range(1, args.runs + 1):
                for case in CASES:
                    if args.cases and case[0] not in args.cases:
                        continue
                    result = measure(args, case, run)
                    line = json.dumps(result, ensure_ascii=False)
                    print(line, flush=True)
                    stream.write(line + "\n")
                    stream.flush()
        return
    for name in ("dbus-run-session", "kwin_wayland", "xprop"):
        if shutil.which(name) is None:
            parser.error(f"нужен {name}; графический бенчмарк здесь недоступен")
    uid_runtime = Path(f"/run/user/{os.getuid()}")
    if not uid_runtime.is_dir():
        parser.error(f"нет {uid_runtime}; нужен локальный сеанс пользователя")
    try:
        args.work.mkdir(mode=0o700, parents=True, exist_ok=False)
    except FileExistsError:
        parser.error(f"--work должен быть новым каталогом: {args.work}")
    with args.binary.open("rb") as binary:
        print("BINARY_SHA256=" + hashlib.file_digest(binary, "sha256").hexdigest(), flush=True)
    env = os.environ.copy()
    for key in ("DISPLAY", "WAYLAND_DISPLAY", "DBUS_SESSION_BUS_ADDRESS", "SESSION_MANAGER", "XAUTHORITY"):
        env.pop(key, None)
    for key in ("CONFIG", "CACHE", "DATA", "STATE"):
        path = args.work / ("kwin-" + key.lower())
        path.mkdir()
        env[f"XDG_{key}_HOME"] = str(path)
    env["WGPU_BACKEND"] = "vulkan"
    env["MSSTUDIO_BENCH_ROOT"] = str(args.work)
    env["TMPDIR"] = str(args.work)
    with tempfile.TemporaryDirectory(prefix="ms-bench-", dir=uid_runtime) as runtime:
        env["XDG_RUNTIME_DIR"] = runtime
        cmd = ["dbus-run-session", "--", "kwin_wayland", "--no-lockscreen", "--xwayland",
               "--virtual", "--width", "1500", "--height", "1100", "--socket", "msstudio-bench",
               "--exit-with-session", " ".join(shlex.quote(str(a)) for a in
                 [sys.executable, Path(__file__).resolve(), *sys.argv[1:], "--inside"])]
        session = sp.Popen(cmd, env=env, start_new_session=True)
        try:
            code = session.wait(timeout=max(90, len(args.cases or CASES) * args.runs *
                                           (12 + args.idle + args.edits * 2 + args.post_idle)))
            if code:
                parser.exit(code, "Нативный прогон не завершён; проверь лог выше и app.log в --work.\n")
        except sp.TimeoutExpired:
            parser.exit(2, "Истёк лимит изолированного прогона.\n")
        finally:
            if session.poll() is None:
                # Только специально созданная процесс-группа KWin.
                os.killpg(session.pid, signals.SIGTERM)
                try:
                    session.wait(timeout=5)
                except sp.TimeoutExpired:
                    os.killpg(session.pid, signals.SIGKILL)
                    session.wait()

if __name__ == "__main__":
    main()
