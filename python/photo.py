"""아이폰 사진 정리기: 타일 썸네일, 위치별 그룹, 그룹명 = 백업 폴더명.

폴더 구조 자체가 상태다. 가져오기 폴더의 파일을 백업폴더/장소명/ 으로 '이동'한다. 촬영 시기가 달라도 같은 장소는 한 폴더다.
"""
import hashlib, json, math, os, queue, re, shutil, subprocess, sys, threading, time, traceback
from datetime import datetime
from pathlib import Path

import urllib.request

import imageio_ffmpeg
import pythoncom, win32com.client
from win32com.shell import shell
from PySide6.QtCore import QObject, QPoint, QRect, QRectF, QRunnable, QSettings, QSize, Qt, QThreadPool, QTimer, QUrl, Signal
from PySide6.QtGui import (QColor, QDesktopServices, QIcon, QImage, QKeySequence, QLinearGradient, QPainter,
                           QPainterPath, QPen, QPixmap, QShortcut)
from PySide6.QtWidgets import (QApplication, QComboBox, QFileDialog, QHBoxLayout, QInputDialog, QLabel, QListView, QListWidget,
                               QListWidgetItem, QMainWindow, QMessageBox, QProgressBar, QPushButton, QRadioButton, QSplitter,
                               QStyle, QStyledItemDelegate,
                               QVBoxLayout, QWidget)
from PIL import Image, ImageOps
from pillow_heif import register_heif_opener

register_heif_opener()
FFMPEG = imageio_ffmpeg.get_ffmpeg_exe()
PHOTO = {".heic", ".heif", ".jpg", ".jpeg", ".png", ".gif", ".webp", ".dng"}
VIDEO = {".mov", ".mp4", ".m4v"}
NOWHERE = "위치없음"
RADIUS_KM = 1.0  # 이 거리 안이면 같은 장소
NOWINDOW = subprocess.CREATE_NO_WINDOW
STALL = 60  # 아이폰 작업 프로세스가 이 시간(초) 동안 아무 소식이 없으면 끊는다
PROGRESS = lambda: None  # 복사가 진행되는 동안 작업 프로세스가 호출한다
STATUS = {"busy": False, "text": "", "error": "", "cancel": False, "result": None, "step": 0, "total": 0}

PICTURES = Path.home() / "Pictures"
INBOX = PICTURES / "iPhone_가져오기"
BACKUP = PICTURES / "iPhone_백업"
LOCK = threading.Lock()
ITEMS = {}  # key -> dict
if sys.stdout is None:  # 창 전용 exe 에는 콘솔이 없다
    sys.stdout = sys.stderr = open(os.devnull, "w")


def km(a, b):
    lat1, lon1, lat2, lon2 = map(math.radians, (*a, *b))
    h = math.sin((lat2 - lat1) / 2) ** 2 + math.cos(lat1) * math.cos(lat2) * math.sin((lon2 - lon1) / 2) ** 2
    return 12742 * math.asin(math.sqrt(h))


def safe_name(name):
    name = re.sub(r'[<>:"/\\|?*\x00-\x1f]', "_", name).strip(" .")[:60].rstrip(" .")
    if re.fullmatch(r"(?i)(con|prn|aux|nul|com\d|lpt\d)(\..*)?", name):
        name = "_" + name
    return name


def read_meta(path):
    """(촬영시각 ISO, (위도, 경도) 또는 None)"""
    date = gps = None
    try:
        if path.suffix.lower() in VIDEO:
            out = subprocess.run([FFMPEG, "-hide_banner", "-i", str(path)], capture_output=True,
                                 encoding="utf-8", errors="replace", timeout=60,
                                 creationflags=NOWINDOW).stderr
            m = (re.search(r"quicktime\.creationdate\s*:\s*([\d\-T:]{19})", out)
                 or re.search(r"creation_time\s*:\s*([\d\-T:]{19})", out))  # 후자는 UTC
            date = m and m[1]
            m = re.search(r"(?:ISO6709|location)\s*:\s*([+-][\d.]+)([+-][\d.]+)", out)
            gps = m and (float(m[1]), float(m[2]))
        else:
            with Image.open(path) as im:
                exif = im.getexif()
                raw = exif.get_ifd(0x8769).get(36867) or exif.get(306)
                if raw:
                    date = datetime.strptime(raw[:19], "%Y:%m:%d %H:%M:%S").isoformat()
                g = exif.get_ifd(0x8825)
                if 2 in g and 4 in g:
                    def deg(v, ref):
                        d = float(v[0]) + float(v[1]) / 60 + float(v[2]) / 3600
                        return -d if ref in ("S", "W") else d
                    gps = (deg(g[2], g.get(1)), deg(g[4], g.get(3)))
    except Exception as e:
        print("메타데이터 읽기 실패:", path.name, e)
    if gps and (gps == (0, 0) or any(math.isnan(x) for x in gps)):
        gps = None
    return date or datetime.fromtimestamp(path.stat().st_mtime).isoformat(timespec="seconds"), gps


def media_files(root):
    """root 아래의 사진/동영상. 점(.)으로 시작하는 작업 폴더(썸네일, 복사 중)는 뺀다."""
    return [p for p in root.rglob("*")
            if p.suffix.lower() in PHOTO | VIDEO
            and not any(part.startswith(".") for part in p.relative_to(root).parts[:-1]) and p.is_file()]


def library_files():
    return list(dict.fromkeys(media_files(BACKUP) + media_files(INBOX)))  # 가져오기가 안쪽이면 중복 제거


def set_library(folder):
    """folder 를 라이브러리로 쓴다. 남의 사진을 옮기지 않도록 빈 폴더나 기존 라이브러리만 받는다."""
    global BACKUP, INBOX
    folder = Path(folder).resolve()
    if folder.exists() and any(folder.iterdir()) and not (folder / "cache.json").exists():
        raise ValueError("비어 있는 폴더나 이전에 쓰던 라이브러리 폴더를 선택하세요.")
    folder.mkdir(parents=True, exist_ok=True)
    BACKUP, INBOX = folder, folder / "_가져오기"
    if not (folder / "cache.json").exists():
        save_json("cache.json", {})


def load_json(name, default):
    try:
        return json.loads((BACKUP / name).read_text("utf-8"))
    except FileNotFoundError:
        return default


def save_json(name, data):
    tmp = BACKUP / (name + ".tmp")
    tmp.write_text(json.dumps(data, ensure_ascii=False, indent=1), "utf-8")
    tmp.replace(BACKUP / name)


def place_for(gps, places):
    """가까운 장소를 찾고, 없으면 좌표 이름으로 새로 만든다."""
    near = min(places, key=lambda p: km(gps, p["gps"]), default=None)
    if near and km(gps, near["gps"]) <= RADIUS_KM:
        return near
    places.append({"name": f"장소_{gps[0]:.3f}_{gps[1]:.3f}", "gps": list(gps)})
    return places[-1]


def place_name(gps):
    """좌표 -> '시 구 동' 지명 (OpenStreetMap). 실패하면 None. 좌표가 외부 서버로 전송된다."""
    url = ("https://nominatim.openstreetmap.org/reverse?format=jsonv2&zoom=16&accept-language=ko"
           f"&lat={gps[0]:.5f}&lon={gps[1]:.5f}")
    try:
        req = urllib.request.Request(url, headers={"User-Agent": "photo-organizer/1.0"})
        with urllib.request.urlopen(req, timeout=10) as r:
            a = json.load(r).get("address", {})
    except Exception as e:
        print("지명 조회 실패:", e)
        return None
    finally:
        time.sleep(1)  # 서비스 이용 규칙: 초당 1회
    parts = []
    for keys in (("city", "province", "state", "country"), ("borough", "city_district", "county", "town"),
                 ("suburb", "quarter", "neighbourhood", "village", "road")):
        value = next((a[k] for k in keys if a.get(k)), None)
        if value and value not in parts:
            parts.append(value)
    return safe_name(" ".join(parts)) or None


def name_places(places):
    """좌표 이름(장소_...)을 지명으로 바꾸고, 이미 백업한 폴더도 함께 옮긴다."""
    todo = [p for p in places if p["name"].startswith("장소_")]
    for n, place in enumerate(todo, 1):
        if STATUS["cancel"]:
            return
        STATUS["text"] = f"지명 확인 중 {n}/{len(todo)}"
        old, new = place["name"], place_name(place["gps"])
        if not new:
            continue
        place["name"] = new
        for item in ITEMS.values():
            if item["group"] == old:
                if item["done"]:
                    move(item, new)
                else:
                    item["group"] = new


def scan():
    INBOX.mkdir(parents=True, exist_ok=True)
    BACKUP.mkdir(parents=True, exist_ok=True)
    cache, places = load_json("cache.json", {}), load_json("places.json", [])
    ITEMS.clear()
    files = library_files()
    for n, p in enumerate(files, 1):
        st = p.stat()
        key = hashlib.sha1(f"{p.name}|{st.st_size}|{st.st_mtime_ns}".encode()).hexdigest()
        while key in ITEMS:  # 똑같은 파일이 두 곳에 있어도 둘 다 표시
            key += "x"
        if key.rstrip("x") not in cache:
            cache[key.rstrip("x")] = read_meta(p)
        date, gps = cache[key.rstrip("x")]
        parts = p.relative_to(BACKUP).parts if p.is_relative_to(BACKUP) and not p.is_relative_to(INBOX) else ()
        old_layout = len(parts) == 3 and re.fullmatch(r"\d{4}-\d{2}", parts[0])
        done = len(parts) == 2 or bool(old_layout)
        group = p.parent.name if done else (place_for(gps, places)["name"] if gps else NOWHERE)
        ITEMS[key] = dict(path=p, date=date, gps=gps, group=group, month=date[:7], done=done)
        if old_layout:
            move(ITEMS[key], group)
        if n % 200 == 0:
            save_json("cache.json", cache)
        STATUS["text"] = f"사진 분석 중 {n}/{len(files)}"
        if n % 200 == 0:
            save_json("cache.json", cache)
    save_json("cache.json", cache)
    name_places(places)
    save_json("places.json", places)


def move(item, group):
    """백업폴더/그룹 으로 이동. 같은 이름이 있으면 번호를 붙이고 절대 덮어쓰지 않는다."""
    src = item["path"]
    folder = BACKUP / group
    folder.mkdir(parents=True, exist_ok=True)
    dst, n = folder / src.name, 1
    if dst != src:
        while dst.exists():
            dst, n = folder / f"{src.stem}_{n}{src.suffix}", n + 1
        shutil.move(src, dst)
        if src.is_relative_to(BACKUP):
            d = src.parent
            while d != BACKUP and not any(d.iterdir()):  # 비게 된 폴더 정리
                d.rmdir()
                d = d.parent
    item.update(path=dst, group=group, done=True)


def assign(keys, name):
    """선택 항목을 그룹으로 보낸다. 좌표가 있으면 그 장소의 이름으로 기억한다."""
    name = safe_name(name)
    if not name:
        raise ValueError("사용할 수 없는 이름입니다")
    places = load_json("places.json", [])
    for k in keys:
        item = ITEMS[k]
        if item["gps"] and name != NOWHERE:
            place = place_for(item["gps"], places)
            if place["name"] == item["group"] or place["name"].startswith("장소_"):
                place["name"] = name
        move(item, name)
    save_json("places.json", places)


def rename_group(old, new):
    """장소 이름 변경: 전 기간의 사진을 새 이름 폴더로 옮긴다. 이미 있는 이름이면 합쳐진다."""
    name = safe_name(new)
    if not name or name in (NOWHERE, "전체"):
        raise ValueError("사용할 수 없는 이름입니다")
    places = load_json("places.json", [])
    for place in places:
        if place["name"] == old:
            place["name"] = name
    save_json("places.json", places)
    for item in ITEMS.values():
        if item["group"] == old:
            if item["done"]:
                move(item, name)
            else:
                item["group"] = name  # 아직 백업 전: 폴더는 백업할 때 만들어진다
    return name


def iphone_storage():
    shell = win32com.client.Dispatch("Shell.Application")
    for device in shell.NameSpace(17).Items():  # 17 = 내 PC
        if "iPhone" in device.Name:
            for storage in device.GetFolder.Items():
                return storage.GetFolder
    raise RuntimeError("아이폰을 찾을 수 없습니다. USB 연결, 잠금 해제, '이 컴퓨터 신뢰'를 확인하세요.")


def copy_file(shell, item, name, size, stage):
    """아이폰 파일 1개를 stage 로 복사하고 크기가 맞을 때까지 기다린다."""
    target = stage / name
    target.unlink(missing_ok=True)
    shell.NameSpace(str(stage)).CopyHere(item, 0x414)  # 진행창, 확인창, 오류창 없음
    last, since = -1, time.time()
    text = STATUS["text"]
    first = 5 + size / 10_000_000  # 0바이트인 채 기다릴 시간: 작은 파일은 보통 1초 안에 온다
    while True:
        pythoncom.PumpWaitingMessages()
        now = target.stat().st_size if target.exists() else 0
        if now == size:
            return target
        if now != last:
            last, since = now, time.time()
            PROGRESS()
        elif time.time() - since > (60 if now else first):
            raise RuntimeError(f"{name} 복사가 멈췄습니다 ({now}/{size} 바이트). 아이폰 연결과 "
                               "'설정 > 앱 > 사진 > 원본 유지'를 확인하세요.")
        if (waited := time.time() - since) > 3:
            STATUS["text"] = f"{text} - 아이폰 응답 대기 {waited:.0f}초"
        time.sleep(0.1)


def shift_month(month, delta):
    y, m = divmod(int(month[:4]) * 12 + int(month[5:7]) - 1 + delta, 12)
    return f"{y}-{m + 1:02}"


def phone_files(storage, start="", end="", kinds=PHOTO | VIDEO):
    """기간(YYYY-MM) 안의 아이폰 사진/동영상: (폴더명, 파일명, 항목).
    폴더 이름의 월은 촬영월과 다를 수 있어, 앞뒤 한 달의 폴더까지 보고 파일 날짜로 거른다."""
    lo = shift_month(start, -1) if start else ""
    hi = shift_month(end, 1) if end else ""
    for folder in storage.Items():
        label = folder.Name
        m = re.match(r"(\d{4})(\d{2})", label)
        folder_month = f"{m[1]}-{m[2]}" if m else ""
        if (lo and folder_month < lo) or (hi and (not folder_month or folder_month > hi)):
            continue
        for item in folder.GetFolder.Items():
            name = item.ExtendedProperty("System.FileName") or item.Name
            if Path(name).suffix.lower() not in kinds:
                continue
            if start or end:
                try:
                    month = item.ExtendedProperty("System.DateModified").astimezone().strftime("%Y-%m")
                except Exception:
                    month = folder_month
                if (start and month < start) or (end and month > end):
                    continue
            yield label, name, item


def photo_key(label, name):
    """IMG_1673.JPG, IMG_E1673.JPG, IMG_O1673.AAE 는 같은 사진이다."""
    stem = Path(name).stem
    m = re.match(r"([A-Za-z]+)_[EO]?(\d+)$", stem)
    return (label, m[1].upper(), m[2]) if m else (label, stem.upper())


def find_deletable(storage, start="", end="", only=None):
    """PC 에 이름과 크기가 같은 파일이 있는 아이폰 파일만 고른다. (삭제대상, PC에 없는 수)"""
    have = {}
    for p in library_files():
        size = p.stat().st_size
        # 가져올 때 이름이 겹치면 _1 을 붙였으므로 원래 이름으로도 등록
        for name in {p.name, re.sub(r"_\d+(?=\.\w+$)", "", p.name)}:
            have.setdefault((name.lower(), size), set()).add(p)
    groups = {}  # 사진 한 장 = 원본, 편집본(IMG_E), 라이브 포토 동영상, 편집정보(.AAE)
    for label, name, item in phone_files(storage, start, end, PHOTO | VIDEO | {".aae"}):
        if STATUS["cancel"]:
            return [], 0
        STATUS["text"] = f"삭제할 수 있는 파일 확인 중: {label}/{name}"
        size = int(item.ExtendedProperty("System.Size"))
        groups.setdefault(photo_key(label, name), []).append((label, name, size, item))
    targets, missing, used = [], 0, set()
    for files in groups.values():
        media = [f for f in files if Path(f[1]).suffix.lower() in PHOTO | VIDEO]
        if not media or (only is not None and not any((n.lower(), size) in only for _, n, size, _ in media)):
            continue
        matched = set()
        for _, name, size, _ in media:
            free = have.get((name.lower(), size), set()) - used - matched  # PC 파일 하나는 한 번만 인정
            if free:
                matched.add(free.pop())
        if len(matched) < len(media):  # 묶음 중 하나라도 PC 에 없으면 그 사진은 통째로 남긴다
            missing += len(media)
            continue
        used |= matched
        targets += [(label, name, size, shell.SHGetIDListFromObject(item._oleobj_))
                    for label, name, size, item in files]
    return targets, missing


def delete_from_phone(targets):
    """아이폰에서 삭제한다. 되돌릴 수 없다."""
    op = pythoncom.CoCreateInstance(shell.CLSID_FileOperation, None, pythoncom.CLSCTX_ALL,
                                    shell.IID_IFileOperation)
    op.SetOperationFlags(0x4 | 0x10 | 0x400)  # 진행창, 확인창, 오류창 없음
    for *_, pidl in targets:
        op.DeleteItem(shell.SHCreateShellItem(None, None, pidl))
    STATUS["text"] = f"아이폰에서 {len(targets)}개 삭제 중"
    op.PerformOperations()


def close_own_dialogs():
    """Windows 복사 오류창(아이폰 복사에서는 끄기 옵션이 무시된다)을 0.5초마다 찾아 닫는다.
    이 프로세스가 띄운 대화상자만 닫으므로 별도 작업 프로세스에서만 쓴다."""
    import ctypes
    from ctypes import wintypes
    user32, mine = ctypes.windll.user32, os.getpid()

    @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    def close(window, _):
        pid = wintypes.DWORD()
        user32.GetWindowThreadProcessId(window, ctypes.byref(pid))
        if pid.value == mine and user32.IsWindowVisible(window):
            kind = ctypes.create_unicode_buffer(16)
            user32.GetClassNameW(window, kind, 16)
            if kind.value == "#32770":  # Windows 표준 대화상자
                user32.PostMessageW(window, 0x0010, 0, 0)  # WM_CLOSE
        return True

    def watch():
        while True:
            user32.EnumWindows(close, 0)
            time.sleep(0.5)

    threading.Thread(target=watch, daemon=True).start()


WORKERS = set()  # 실행 중인 작업 프로세스


def kill_tree(proc):
    """작업 프로세스를 자식까지 끝낸다. onefile exe 는 껍데기와 실제 프로세스 둘로 떠서,
    proc.kill() 만으로는 실제 프로세스가 남아 아이폰을 계속 붙잡는다."""
    if proc.poll() is None:
        subprocess.run(["taskkill", "/T", "/F", "/PID", str(proc.pid)], capture_output=True, creationflags=NOWINDOW)
    proc.kill()
    WORKERS.discard(proc)


def exit_with_parent():
    """작업 프로세스용: 부모가 사라지면(표준입력이 닫히면) 따라서 끝난다."""
    def watch():
        try:
            while os.read(0, 4096):
                pass
        except OSError:
            return
        os._exit(0)

    threading.Thread(target=watch, daemon=True).start()


def phone_worker(cfg):
    """별도 프로세스에서 아이폰 파일을 stage 로 복사한다. 진행 상황을 JSON 한 줄씩 출력한다.
    Windows 가 아이폰 응답을 못 받아 굳어도 부모가 이 프로세스만 끊으면 된다."""
    sys.stdout.reconfigure(encoding="utf-8")
    if sys.stderr:
        sys.stderr.reconfigure(encoding="utf-8")  # 부모가 utf-8 로 읽는다
    shell = win32com.client.Dispatch("Shell.Application")
    for attempt_no in range(4):  # 연결이 잠깐 끊겨 보이는 경우가 있어 다시 찾는다
        try:
            storage = shell.NameSpace(cfg["root"]) if cfg["root"] else iphone_storage()
            break
        except RuntimeError:
            if attempt_no == 3:
                raise
            time.sleep(3)

    def say(**message):
        try:
            print(json.dumps(message, ensure_ascii=False), flush=True)
        except OSError:  # 받는 쪽(부모)이 사라졌다
            os._exit(0)

    global PROGRESS
    last_beat = [0.0]

    def beat():
        if time.time() - last_beat[0] > 2:
            last_beat[0] = time.time()
            say(t="beat")

    PROGRESS = beat
    stage, inbox = Path(cfg["stage"]), Path(cfg["inbox"])
    done, skip, bad = set(cfg["done"]), set(cfg["skip"]), set(cfg["bad"])
    files = sorted(phone_files(storage, cfg["start"], cfg["end"]), key=lambda f: f"{f[0]}/{f[1]}" in bad)
    say(t="list", n=len(files))
    def attempt(label, name, item, size):
        say(t="file", label=label, name=name, size=size)
        if os.environ.get("PHOTO_TEST_HANG") == name:  # 시험용: 응답 없는 아이폰 흉내
            time.sleep(3600)
        try:
            copied = copy_file(shell, item, name, size, stage)
        except RuntimeError:
            say(t="fail")
            return False
        say(t="ok", path=str(copied))
        return True

    again = []
    for label, name, item in files:
        if f"{label}/{name}" in skip:
            continue
        size = int(item.ExtendedProperty("System.Size"))
        dst = inbox / safe_name(label) / name
        if f"{label}/{name}|{size}" in done or (dst.exists() and dst.stat().st_size == size):
            say(t="skip")
            continue
        if not attempt(label, name, item, size):
            again.append((label, name, item, size))
    for failed_file in again:  # 일시적인 실패는 끝에서 한 번 더 받으면 대개 된다
        attempt(*failed_file)
    say(t="end")


def import_files(start="", end="", root=None):
    """start~end(YYYY-MM) 폴더의 새 파일만 가져온다. 아이폰의 파일은 지우지 않는다.
    아이폰과의 통신은 별도 프로세스가 맡고, 응답이 멈추면 그 프로세스를 끊고 다음 파일로 넘어간다."""
    stage = INBOX.parent / ".iphone_staging"
    for d in (stage, INBOX, BACKUP):
        d.mkdir(parents=True, exist_ok=True)
    done = set(load_json("imported.json", []))
    bad = set(load_json("failed.json", []))  # 지난번에 안 온 파일은 맨 뒤에서 다시 시도
    give_up, failed = set(), []
    count = skipped = streak = 0
    STATUS["text"] = "아이폰 파일 목록을 읽는 중"
    while True:
        cfg = dict(start=start, end=end, root=root, stage=str(stage), inbox=str(INBOX),
                   done=sorted(done), skip=sorted(give_up), bad=sorted(bad))
        cmd = [sys.executable] if getattr(sys, "frozen", False) else [sys.executable, os.path.abspath(__file__)]
        env = dict(os.environ)
        env["PYINSTALLER_RESET_ENVIRONMENT"] = "1"  # exe 가 자기 자신을 실행할 때 부모의 임시 폴더를 물려받지 않게
        proc = subprocess.Popen(cmd + ["--phone-worker", json.dumps(cfg)], stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, stdin=subprocess.PIPE, env=env,
                                creationflags=NOWINDOW)
        WORKERS.add(proc)
        lines = queue.Queue()
        threading.Thread(target=lambda: ([lines.put(l) for l in proc.stdout], lines.put(None)), daemon=True).start()
        current, last, ended, noise = None, time.time(), False, []
        try:
            while True:
                try:
                    line = lines.get(timeout=1)
                except queue.Empty:
                    if STATUS["cancel"]:
                        return count, skipped, failed
                    idle = time.time() - last
                    listing = current is None and not STATUS["total"]
                    if listing and idle > 3:
                        STATUS["text"] = f"아이폰 파일 목록을 읽는 중 {idle:.0f}초 (처음에는 1분 가까이 걸릴 수 있습니다)"
                    if idle > (STALL * 3 if listing else STALL):  # 목록 읽기는 더 오래 기다린다
                        break  # 응답 없음: 프로세스를 끊는다
                    continue
                if line is None:
                    break
                last = time.time()
                try:
                    msg = json.loads(line)
                except ValueError:
                    noise.append(line.decode("utf-8", "replace").strip())
                    continue
                kind = msg["t"]
                if kind == "list":
                    STATUS["total"] = msg["n"]
                elif kind == "skip":
                    skipped += 1
                    STATUS["step"] += 1
                elif kind == "file":
                    current = (msg["label"], msg["name"], msg["size"])
                    STATUS["text"] = f"{current[0]} 가져오는 중: {current[1]} (완료 {count}, 건너뜀 {skipped})"
                elif kind == "ok":
                    label, name, size = current
                    dst = INBOX / safe_name(label) / name
                    dst.parent.mkdir(exist_ok=True)
                    n = 1
                    while dst.exists():
                        dst, n = dst.parent / f"{Path(name).stem}_{n}{Path(name).suffix}", n + 1
                    shutil.move(msg["path"], dst)
                    count += 1
                    streak = 0
                    give_up.add(f"{label}/{name}")  # 프로세스를 다시 띄워도 다시 세지 않는다
                    if f"{label}/{name}" in failed:  # 재시도에서 성공
                        failed.remove(f"{label}/{name}")
                    STATUS["step"] += 1
                    done.add(f"{label}/{name}|{size}")
                    save_json("imported.json", sorted(done))
                    if f"{label}/{name}" in bad:
                        bad.remove(f"{label}/{name}")
                        save_json("failed.json", sorted(bad))
                    current = None
                elif kind == "fail":
                    label, name, size = current
                    if f"{label}/{name}" not in failed:
                        failed.append(f"{label}/{name}")
                        STATUS["step"] += 1
                    bad.add(f"{label}/{name}")
                    save_json("failed.json", sorted(bad))
                    streak += 1
                    current = None
                elif kind == "end":
                    ended = True
        finally:
            kill_tree(proc)
        if ended:
            return count, skipped, failed
        if current is None:  # 파일 하나도 시작하기 전: 연결 문제
            raise RuntimeError("아이폰 파일 목록을 읽지 못했습니다. USB를 다시 연결하고 아이폰을 재시작해 보세요. "
                               + " ".join(noise[-3:]))
        label, name, _ = current  # 이 파일에서 멈췄다: 포기하고 나머지를 이어서 가져온다
        if f"{label}/{name}" not in failed:
            failed.append(f"{label}/{name}")
        give_up.add(f"{label}/{name}")
        bad.add(f"{label}/{name}")
        save_json("failed.json", sorted(bad))
        STATUS["step"] += 1
        streak += 1
        if streak >= 5:
            raise RuntimeError(f"{streak}개 연속으로 아이폰이 응답하지 않아 중단했습니다. "
                               "USB를 다시 연결하고 아이폰을 재시작해 보세요.")
        STATUS["text"] = f"{name} 응답 없음 - 건너뛰고 계속합니다"


def log_error():
    """오류의 전체 내용을 라이브러리의 log.txt 에 남기고 경로를 돌려준다."""
    path = BACKUP / "log.txt"
    try:
        with open(path, "a", encoding="utf-8") as f:
            f.write(time.strftime("[%Y-%m-%d %H:%M:%S] ") + traceback.format_exc() + chr(10))
    except OSError:
        pass
    return str(path)


def run_job(fn):
    """오래 걸리는 작업을 뒤에서 돌린다. 화면은 STATUS 를 보여준다."""
    if STATUS["busy"]:
        return
    STATUS.update(busy=True, text="준비 중", error="", cancel=False, result=None, step=0, total=0)

    def work():
        pythoncom.CoInitialize()
        try:
            with LOCK:
                try:
                    STATUS["result"] = fn()
                finally:
                    scan()
        except Exception as e:
            STATUS["error"] = f"{e}\n\n자세한 내용: {log_error()}"
        finally:
            STATUS["busy"] = False
            pythoncom.CoUninitialize()

    threading.Thread(target=work, daemon=True).start()


def thumb(item, key):
    cache = BACKUP / ".thumbs" / f"{key.rstrip('x')}.jpg"
    if not cache.exists():
        cache.parent.mkdir(parents=True, exist_ok=True)
        path = item["path"]
        tmp = cache.with_name(f"{cache.stem}.{threading.get_ident()}.tmp.jpg")
        if path.suffix.lower() in VIDEO:
            subprocess.run([FFMPEG, "-v", "error", "-y", "-i", str(path), "-frames:v", "1",
                            "-vf", "scale=240:-2", str(tmp)], timeout=60, check=True, creationflags=NOWINDOW)
        else:
            with Image.open(path) as im:
                im = ImageOps.exif_transpose(im)
                im.thumbnail((240, 240))
                im.convert("RGB").save(tmp, "JPEG", quality=75)
        try:
            tmp.replace(cache)
        except PermissionError:  # 다른 작업이 먼저 만들어 읽는 중
            tmp.unlink()
    for attempt in range(5):  # 다른 스레드가 같은 썸네일을 교체하는 순간에는 잠시 읽을 수 없다
        try:
            return cache.read_bytes()
        except PermissionError:
            time.sleep(0.05 * (attempt + 1))
    return cache.read_bytes()


ALL = "전체"
SIZE = 170
GAP = 5  # 타일 사이 여백의 절반
ACCENT = QColor("#3d8bfd")
DONE, MOVIE = Qt.UserRole + 1, Qt.UserRole + 2


def tile_rect(cell):
    return cell.adjusted(GAP, GAP, -GAP, -GAP)


def check_rect(cell):
    t = tile_rect(cell)
    return QRect(t.right() - 32, t.top() + 6, 26, 26)


class Tile(QStyledItemDelegate):
    """정사각 타일: 사진을 꽉 채우고 선택 원, 백업/동영상 표시, 촬영일을 얹는다."""

    def sizeHint(self, option, index):
        return QSize(SIZE + 2 * GAP, SIZE + 2 * GAP)

    def paint(self, painter, option, index):
        selected = bool(option.state & QStyle.State_Selected)
        hover = bool(option.state & QStyle.State_MouseOver)
        rect = QRectF(tile_rect(option.rect))
        painter.save()
        painter.setRenderHints(QPainter.Antialiasing | QPainter.SmoothPixmapTransform)
        shape = QPainterPath()
        shape.addRoundedRect(rect, 10, 10)
        painter.setClipPath(shape)
        painter.fillRect(rect, QColor("#333"))
        icon = index.data(Qt.DecorationRole)
        if icon and not icon.isNull():
            pix = icon.pixmap(icon.availableSizes()[0])
            side = min(pix.width(), pix.height())
            crop = QRect((pix.width() - side) // 2, (pix.height() - side) // 2, side, side)
            painter.drawPixmap(rect.toRect(), pix, crop)
        if selected:
            painter.fillRect(rect, QColor(61, 139, 253, 70))
        elif hover:
            painter.fillRect(rect, QColor(255, 255, 255, 30))

        bar = QRectF(rect.left(), rect.bottom() - 34, rect.width(), 34)
        shade = QLinearGradient(bar.topLeft(), bar.bottomLeft())
        shade.setColorAt(0, QColor(0, 0, 0, 0))
        shade.setColorAt(1, QColor(0, 0, 0, 190))
        painter.fillRect(bar, shade)
        painter.setPen(Qt.white)
        text = bar.adjusted(8, 10, -8, -3)
        painter.drawText(text, Qt.AlignLeft | Qt.AlignVCenter, index.data(Qt.DisplayRole))
        if index.data(DONE):
            painter.setPen(QColor("#6fdc8c"))
            painter.drawText(text, Qt.AlignRight | Qt.AlignVCenter, "✔ 백업")
        if index.data(MOVIE):
            badge = QRectF(rect.left() + 6, rect.top() + 6, 28, 22)
            painter.setPen(Qt.NoPen)
            painter.setBrush(QColor(0, 0, 0, 160))
            painter.drawRoundedRect(badge, 6, 6)
            painter.setPen(Qt.white)
            painter.drawText(badge, Qt.AlignCenter, "▶")

        circle = QRectF(check_rect(option.rect))
        painter.setPen(QPen(Qt.white, 2))
        painter.setBrush(ACCENT if selected else QColor(0, 0, 0, 90))
        painter.drawEllipse(circle)
        if selected:
            painter.setPen(QPen(Qt.white, 3, Qt.SolidLine, Qt.RoundCap, Qt.RoundJoin))
            o = circle.topLeft().toPoint()
            painter.drawPolyline([o + QPoint(7, 13), o + QPoint(11, 18), o + QPoint(19, 9)])
        painter.setClipping(False)
        if selected:
            painter.setPen(QPen(ACCENT, 4))
            painter.setBrush(Qt.NoBrush)
            painter.drawRoundedRect(rect, 10, 10)
        painter.restore()


class Tiles(QListWidget):
    """누를 때마다 선택이 켜지고 꺼진다(Ctrl+A: 전체). 오른쪽 클릭은 원본 열기."""

    def __init__(self):
        super().__init__()
        self.setViewMode(QListView.IconMode)
        self.setResizeMode(QListView.Adjust)
        self.setMovement(QListView.Static)
        self.setSelectionMode(QListWidget.MultiSelection)
        self.setUniformItemSizes(True)
        self.setIconSize(QSize(SIZE, SIZE))
        self.setItemDelegate(Tile(self))
        self.setVerticalScrollMode(QListView.ScrollPerPixel)
        self.setMouseTracking(True)

    def mousePressEvent(self, event):
        if event.button() == Qt.LeftButton:
            super().mousePressEvent(event)
        elif event.button() == Qt.RightButton and (cell := self.itemAt(event.position().toPoint())):
            os.startfile(ITEMS[cell.data(Qt.UserRole)]["path"])


class Signals(QObject):
    ready = Signal(int, str, QImage)


class ThumbTask(QRunnable):
    def __init__(self, signals, generation, key, item):
        super().__init__()
        self.args = signals, generation, key, item

    def run(self):
        signals, generation, key, item = self.args
        try:
            image = QImage.fromData(thumb(item, key))
        except Exception as e:
            print("썸네일 실패:", item["path"].name, e)
            return
        signals.ready.emit(generation, key, image)


def button(text, slot, layout):
    b = QPushButton(text)
    b.clicked.connect(slot)
    layout.addWidget(b)
    return b


class Window(QMainWindow):
    def __init__(self):
        super().__init__()
        self.setWindowTitle("Photo Backup Organizer")
        self.resize(1200, 800)
        self.pool = QThreadPool()
        self.pool.setMaxThreadCount(4)
        self.signals = Signals()
        self.signals.ready.connect(self.set_icon)
        self.generation, self.cells, self.was_busy, self.after = 0, {}, False, None
        self.del_period = ('', '')

        root = QWidget()
        self.setCentralWidget(root)
        outer = QVBoxLayout(root)

        # 가져오기 줄
        self.import_bar = QWidget()
        row = QHBoxLayout(self.import_bar)
        row.setContentsMargins(0, 0, 0, 0)
        now = time.localtime()
        months = [f"{y}-{m:02}" for y in range(now.tm_year, 2006, -1) for m in range(12, 0, -1)
                  if (y, m) <= (now.tm_year, now.tm_mon)]
        self.start, self.end = QComboBox(), QComboBox()
        row.addWidget(QLabel("아이폰에서 가져오기"))
        for combo, first, w in ((self.start, "처음부터", None), (self.end, "끝까지", None)):
            combo.addItem(first, "")
            for m in months:
                combo.addItem(m, m)
            row.addWidget(combo)
        self.start.setCurrentIndex(1)
        self.end.setCurrentIndex(1)
        button("가져오기", self.import_phone, row)
        button("가져온 파일 아이폰에서 삭제", self.find_on_phone, row)
        row.addStretch()
        self.library = QLabel(f"라이브러리: {BACKUP}")
        row.addWidget(self.library)
        button("폴더 변경", self.choose_library, row)
        outer.addWidget(self.import_bar)

        # 정리 줄
        self.edit_bar = QWidget()
        row = QHBoxLayout(self.edit_bar)
        row.setContentsMargins(0, 0, 0, 0)
        self.month = QComboBox()
        self.month.setMinimumWidth(220)
        self.month.currentIndexChanged.connect(self.show_groups)
        row.addWidget(self.month)
        self.name = QComboBox()
        self.name.setEditable(True)
        self.name.setInsertPolicy(QComboBox.NoInsert)
        self.name.setMinimumWidth(220)
        self.name.lineEdit().setPlaceholderText("그룹 이름")
        row.addWidget(self.name)
        button("선택 항목을 이 그룹으로", self.assign_selected, row)
        button("전체 선택", lambda: self.thumbs.selectAll(), row)
        button("선택 해제", lambda: self.thumbs.clearSelection(), row)
        button("선택한 사진 백업", self.backup_selected, row)
        button("이 목록 전체 백업", self.backup_all, row)
        button("장소 이름 변경", self.rename_selected, row)
        button("지도", self.open_map, row)
        button("새로고침", lambda: run_job(lambda: None), row)
        row.addStretch()
        outer.addWidget(self.edit_bar)

        self.after_bar = QWidget()
        row = QHBoxLayout(self.after_bar)
        row.setContentsMargins(0, 0, 0, 0)
        row.addWidget(QLabel("백업 후:"))
        self.keep = QRadioButton("아이폰에 그대로 두기")
        self.erase = QRadioButton("아이폰에서 삭제 (삭제 전 한 번 더 확인)")
        self.keep.setChecked(True)
        row.addWidget(self.keep)
        row.addWidget(self.erase)
        row.addSpacing(30)
        button("선택한 사진 아이폰에서 삭제", self.delete_selected, row)
        row.addStretch()
        outer.addWidget(self.after_bar)

        self.progress = QProgressBar()
        self.progress.setMinimumHeight(28)
        self.progress.setAlignment(Qt.AlignCenter)
        self.progress.hide()
        outer.addWidget(self.progress)

        split = QSplitter()
        self.groups = QListWidget()
        self.groups.currentItemChanged.connect(self.show_thumbs)
        self.thumbs = Tiles()
        self.thumbs.itemSelectionChanged.connect(self.show_selection)
        self.groups.itemDoubleClicked.connect(self.rename_selected)
        QShortcut(QKeySequence(Qt.Key_F2), self.groups, self.rename_selected, context=Qt.WidgetShortcut)
        split.addWidget(self.groups)
        split.addWidget(self.thumbs)
        split.setSizes([260, 940])
        outer.addWidget(split, 1)

        bottom = QHBoxLayout()
        self.status = QLabel()
        bottom.addWidget(self.status, 1)
        self.selection = QLabel()
        bottom.addWidget(self.selection)
        bottom.addWidget(QLabel("지명 © OpenStreetMap"))
        self.stop = button("중지", lambda: STATUS.update(cancel=True), bottom)
        self.stop.hide()
        outer.addLayout(bottom)

        self.timer = QTimer(self)
        self.timer.timeout.connect(self.poll)
        self.timer.start(200)

    def halt_thumbs(self):
        """파일을 옮기기 전에 썸네일 작업을 끝낸다 (열린 파일은 이동할 수 없다)."""
        self.generation += 1
        self.pool.clear()
        self.pool.waitForDone()

    def poll(self):
        busy = STATUS["busy"]
        if busy:
            self.status.setText(STATUS["text"])
            total = STATUS["total"]
            self.progress.setRange(0, total or 1)
            self.progress.setValue(STATUS["step"])
            self.progress.setFormat(f"{STATUS['step']}/{total}  {STATUS['text']}" if total else STATUS["text"])
        self.progress.setVisible(busy)
        if busy != self.was_busy:
            self.was_busy = busy
            self.import_bar.setEnabled(not busy)
            self.edit_bar.setEnabled(not busy)
            self.after_bar.setEnabled(not busy)
            self.stop.setVisible(busy)
            if busy:
                self.halt_thumbs()
                self.month.clear()
            else:
                self.refresh()
                after, self.after = self.after, None
                if STATUS["error"]:
                    QMessageBox.warning(self, "사진 정리", STATUS["error"])
                elif after and not STATUS["cancel"]:
                    after(STATUS["result"])

    def start_job(self, fn):
        self.halt_thumbs()
        run_job(fn)
        self.poll()

    def refresh(self):
        month, group = self.month.currentData(), self.group()
        self.month.blockSignals(True)
        self.month.clear()
        if ITEMS:
            self.month.addItem(f"전체 기간  ({len(ITEMS)}개)", "")
        for m in sorted({i["month"] for i in ITEMS.values()}, reverse=True):
            rows = [i for i in ITEMS.values() if i["month"] == m]
            left = sum(not i["done"] for i in rows)
            self.month.addItem(f"{m}  ({len(rows)}개, 미백업 {left})", m)
        self.month.setCurrentIndex(max(self.month.findData(month), 0))
        self.month.blockSignals(False)
        typed = self.name.currentText()
        self.name.clear()
        self.name.addItems(sorted({i["group"] for i in ITEMS.values()}))
        self.name.setCurrentText(typed)
        self.status.setText(f"사진 {len(ITEMS)}개" if ITEMS else "사진이 없습니다. 위에서 아이폰 사진을 가져오세요.")
        self.show_groups(keep=group)

    def group(self):
        cell = self.groups.currentItem()
        return cell.data(Qt.UserRole) if cell else None

    def month_rows(self):
        month = self.month.currentData()
        return sorted(((k, i) for k, i in ITEMS.items() if not month or i["month"] == month),
                      key=lambda r: (r[1]["date"], r[0]))

    def show_groups(self, _=None, keep=None):
        counts = {}
        for _key, item in self.month_rows():
            counts[item["group"]] = counts.get(item["group"], 0) + 1
        self.groups.blockSignals(True)
        self.groups.clear()
        rows = [(ALL, sum(counts.values()))] + sorted(counts.items()) if counts else []
        for group, n in rows:
            cell = QListWidgetItem(f"{group}  ({n})")
            cell.setData(Qt.UserRole, group)
            self.groups.addItem(cell)
            if group == keep:
                self.groups.setCurrentItem(cell)
        if rows and not self.groups.currentItem():
            self.groups.setCurrentRow(0)
        self.groups.blockSignals(False)
        self.show_thumbs()

    def show_thumbs(self, *_):
        self.generation += 1
        self.pool.clear()
        self.thumbs.clear()
        self.cells = {}
        group = self.group()
        blank = QPixmap(SIZE, SIZE)
        blank.fill(QColor("#333"))
        for key, item in self.month_rows():
            if group not in (ALL, item["group"]):
                continue
            when = item["date"][:10] if not self.month.currentData() else item["date"][5:16].replace("T", " ")
            cell = QListWidgetItem(QIcon(blank), when)
            cell.setData(DONE, item["done"])
            cell.setData(MOVIE, item["path"].suffix.lower() in VIDEO)
            cell.setData(Qt.UserRole, key)
            cell.setToolTip(f"{item['path']}\n{item['group']}")
            self.thumbs.addItem(cell)
            self.cells[key] = cell
            self.pool.start(ThumbTask(self.signals, self.generation, key, item))
        self.show_selection()

    def show_selection(self):
        n = len(self.thumbs.selectedItems())
        self.selection.setText(f"{n}개 선택" if n else "")

    def set_icon(self, generation, key, image):
        if generation == self.generation and key in self.cells:
            self.cells[key].setIcon(QIcon(QPixmap.fromImage(image)))

    def import_phone(self):
        start, end = self.period()
        if not (start or end) and QMessageBox.question(self, "사진 정리", "전체를 가져올까요?") != QMessageBox.Yes:
            return
        self.after = self.report_import
        self.start_job(lambda: import_files(start, end))

    def period(self):
        start, end = self.start.currentData(), self.end.currentData()
        return (end, start) if start and end and start > end else (start, end)

    def find_on_phone(self):
        start, end = self.period()
        self.del_period = (start, end)
        self.after = self.confirm_delete
        self.start_job(lambda: find_deletable(iphone_storage(), start, end))

    def confirm_delete(self, found):
        targets, missing = found
        start, end = self.del_period
        if not targets:
            return QMessageBox.information(
                self, "사진 정리", f"삭제할 파일이 없습니다. (PC에 없는 아이폰 파일 {missing}개)")
        text = (f"기간: {start or '처음부터'} ~ {end or '끝까지'}\n"
                f"PC에 있는 것이 확인된 사진의 파일 {len(targets)}개(편집정보 .AAE 포함)를 아이폰에서 삭제합니다.\n"
                f"일부가 PC에 없는 사진의 파일 {missing}개는 남깁니다.\n\n"
                "먼저 아이폰의 '설정 > 앱 > 사진 > Mac 또는 PC로 전송'이 '원본 유지'인지 확인하세요.\n"
                "되돌릴 수 없습니다. '최근 삭제된 항목'에도 남지 않을 수 있습니다.\n"
                "iCloud 사진을 쓰면 iCloud 에서도 사라질 수 있습니다.")
        if QMessageBox.warning(self, "아이폰에서 삭제", text, QMessageBox.Yes | QMessageBox.No,
                               QMessageBox.No) != QMessageBox.Yes:
            return

        def delete():
            delete_from_phone(targets)
            wanted = {(label, name) for label, name, *_ in targets}
            left = sum((label, name) in wanted for label, name, _
                       in phone_files(iphone_storage(), start, end, PHOTO | VIDEO | {".aae"}))
            return len(targets) - left, left

        self.after = self.report_delete
        self.start_job(delete)

    def report_delete(self, result):
        deleted, left = result
        text = (f"아이폰 저장소(USB)에서 {deleted}개가 없어진 것을 확인했습니다."
                " 사진 앱에도 사라졌는지 아이폰에서 확인하세요. 남아 있으면 사진 앱에서 직접 삭제해야 합니다.")
        if left:
            text += (f"\n{left}개는 삭제되지 않았습니다. 아이폰이 PC에서의 삭제를 거부하면"
                     " (iCloud 사진 사용 중 등) 사진 앱에서 직접 삭제하세요.")
        QMessageBox.information(self, "사진 정리", text)

    def report_import(self, result):
        count, skipped, failed = result
        text = f"가져옴 {count}개, 이미 있음 {skipped}개, 실패 {len(failed)}개"
        if failed:
            text += "\n\n아이폰이 아래 파일의 데이터를 보내지 않았습니다.\n" + chr(10).join(failed[:15])
            text += ("\n\niCloud 사진의 '저장 공간 최적화'를 쓰면 원본이 폰에 없을 수 있습니다. "
                     "'원본 다운로드 및 유지'와 '설정 > 앱 > 사진 > 원본 유지'를 확인하고, "
                     "아이폰 잠금을 푼 채 다시 가져오세요.")
        QMessageBox.information(self, "사진 정리", text)

    def apply(self, action):
        self.halt_thumbs()
        try:
            action()
        except Exception as e:
            QMessageBox.warning(self, "사진 정리", f"실패: {e}")
            run_job(lambda: None)
        self.refresh()

    def assign_selected(self):
        keys = [c.data(Qt.UserRole) for c in self.thumbs.selectedItems()]
        name = self.name.currentText().strip()
        if not keys or not name:
            return QMessageBox.information(
                self, "사진 정리", "사진을 눌러 선택하고 그룹 이름을 입력하세요.")
        self.apply(lambda: assign(keys, name))

    def choose_library(self):
        folder = QFileDialog.getExistingDirectory(self, "라이브러리 폴더 선택", str(BACKUP))
        if not folder or Path(folder).resolve() == BACKUP:
            return
        self.halt_thumbs()
        try:
            set_library(folder)
        except (OSError, ValueError) as e:
            QMessageBox.warning(self, "사진 정리", str(e))
            return self.refresh()
        QSettings("photo-organizer", "photo-organizer").setValue("library", str(BACKUP))
        self.library.setText(f"라이브러리: {BACKUP}")
        self.start_job(lambda: None)

    def rename_selected(self, *_):
        old = self.group()
        if old in (None, ALL):
            return QMessageBox.information(self, "사진 정리", "왼쪽 목록에서 바꿀 장소를 선택하세요.")
        new, ok = QInputDialog.getText(
            self, "장소 이름 변경", f"'{old}'의 모든 기간 사진을 옮길 새 이름", text=old)
        if not ok or new.strip() in ("", old):
            return

        def rename():
            name = rename_group(old, new)
            self.groups.blockSignals(True)
            for n in range(self.groups.count()):  # 새 이름이 선택된 채로 남게 한다
                cell = self.groups.item(n)
                if cell.data(Qt.UserRole) == old:
                    cell.setData(Qt.UserRole, name)
            self.groups.blockSignals(False)

        self.apply(rename)

    def backup_selected(self):
        picked = [ITEMS[c.data(Qt.UserRole)] for c in self.thumbs.selectedItems()]
        if not picked:
            return QMessageBox.information(
                self, "사진 정리", "백업할 사진을 눌러 선택하세요. '전체 선택' 후 뺄 사진만 다시 눌러도 됩니다.")
        self.backup_rows(picked)

    def backup_all(self):
        self.backup_rows([ITEMS[self.thumbs.item(n).data(Qt.UserRole)] for n in range(self.thumbs.count())])

    def backup_rows(self, picked):
        rows = [i for i in picked if not i["done"]]
        erase = self.erase.isChecked()
        if not rows and not erase:
            return
        text = f"{len(rows)}개를 장소 폴더로 옮길까요?" + ("\n백업 후 아이폰에서 삭제할 파일을 확인합니다." if erase else "")
        if QMessageBox.question(self, "사진 정리", text) != QMessageBox.Yes:
            return
        self.apply(lambda: [move(i, i["group"]) for i in rows])
        if erase:
            self.erase_from_phone(picked)

    def delete_selected(self):
        picked = [ITEMS[c.data(Qt.UserRole)] for c in self.thumbs.selectedItems()]
        if not picked:
            return QMessageBox.information(self, "사진 정리", "아이폰에서 삭제할 사진을 눌러 선택하세요.")
        self.erase_from_phone(picked)

    def erase_from_phone(self, picked):
        """고른 사진과 이름/크기가 같은 아이폰 파일만 삭제 대상으로 찾는다."""
        only = set()
        for item in picked:
            if item["path"].exists():
                size = item["path"].stat().st_size
                name = item["path"].name.lower()
                only |= {(name, size), (re.sub(r"_\d+(?=\.\w+$)", "", name), size)}
        months = sorted(i["month"] for i in picked)
        start, end = shift_month(months[0], -1), shift_month(months[-1], 1)
        self.del_period = (start, end)
        self.after = self.confirm_delete
        self.start_job(lambda: find_deletable(iphone_storage(), start, end, only))

    def open_map(self):
        cells = self.thumbs.selectedItems() or [self.thumbs.item(n) for n in range(self.thumbs.count())]
        gps = next((g for c in cells if (g := ITEMS[c.data(Qt.UserRole)]["gps"])), None)
        if not gps:
            return QMessageBox.information(self, "사진 정리", "위치정보가 없습니다.")
        QDesktopServices.openUrl(QUrl(f"https://www.google.com/maps?q={gps[0]},{gps[1]}"))

    def closeEvent(self, event):
        STATUS["cancel"] = True
        for proc in list(WORKERS):
            kill_tree(proc)
        self.halt_thumbs()
        super().closeEvent(event)


def dark_app():
    app = QApplication.instance() or QApplication(sys.argv[:1])
    app.setStyle("Fusion")
    app.styleHints().setColorScheme(Qt.ColorScheme.Dark)
    # exe 안에서는 아이콘이 임시 폴더(_MEIPASS)에 풀린다
    app.setWindowIcon(QIcon(str(Path(getattr(sys, "_MEIPASS", Path(__file__).resolve().parent.parent)) / "icon.ico")))
    return app


if __name__ == "__main__":
    if len(sys.argv) > 2 and sys.argv[1] == "--phone-worker":
        pythoncom.CoInitialize()
        close_own_dialogs()
        exit_with_parent()
        phone_worker(json.loads(sys.argv[2]))
        sys.exit(0)
    if len(sys.argv) > 4 and sys.argv[1] == "--import-test":  # 점검용: 창 없이 가져오기만 실행
        set_library(sys.argv[4])
        try:
            result = import_files(sys.argv[2], sys.argv[3])
            report = f"성공 {result[0]} 건너뜀 {result[1]} 실패 {result[2]}"
        except Exception:
            report = traceback.format_exc()
        (BACKUP / "import_test.txt").write_text(report, "utf-8")
        sys.exit(0)
    if len(sys.argv) > 2:
        INBOX, BACKUP = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve()
    app = dark_app()
    saved = QSettings("photo-organizer", "photo-organizer").value("library")
    if saved and len(sys.argv) <= 2:
        if Path(saved).is_dir():
            set_library(saved)
        else:
            QMessageBox.warning(None, "사진 정리", f"라이브러리 폴더가 없습니다: {saved}\n기본 폴더를 사용합니다.")
    window = Window()
    window.show()
    run_job(lambda: None)
    sys.exit(app.exec())
