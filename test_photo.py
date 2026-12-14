import os, shutil, tempfile
from pathlib import Path
from PIL import Image
import photo
lookup = photo.place_name
photo.place_name = lambda gps: None  # 테스트는 네트워크를 쓰지 않는다

with tempfile.TemporaryDirectory() as d:
    photo.INBOX, photo.BACKUP = Path(d, "in"), Path(d, "out")
    photo.INBOX.mkdir()

    def make(name, gps=True, color="red", when="2026:05:03 10:00:00"):
        exif = Image.Exif()
        exif.get_ifd(0x8769)[36867] = when
        if gps:
            g = exif.get_ifd(0x8825)
            g[1], g[2], g[3], g[4] = "N", (37.0, 33.0, 59.0), "E", (126.0, 58.0, 41.0)
        Image.new("RGB", (400, 300), color).save(photo.INBOX / name, exif=exif)

    make("a.jpg")
    make("b.heic")
    make("c.jpg", gps=False)
    photo.scan()
    by = {i["path"].name: (k, i) for k, i in photo.ITEMS.items()}
    assert by["a.jpg"][1]["month"] == "2026-05"
    assert abs(by["a.jpg"][1]["gps"][0] - 37.5664) < 0.001
    assert by["a.jpg"][1]["group"] == by["b.heic"][1]["group"].replace("", "")
    assert by["c.jpg"][1]["group"] == photo.NOWHERE
    assert photo.thumb(by["b.heic"][1], by["b.heic"][0])

    photo.assign([by["a.jpg"][0]], "서울시청")
    photo.assign([by["c.jpg"][0]], "집/..")
    assert (photo.BACKUP / "서울시청/a.jpg").exists()
    assert (photo.BACKUP / "집_/c.jpg").exists()
    photo.scan()  # 같은 장소의 남은 사진은 새 이름을 따라간다
    assert {i["group"] for i in photo.ITEMS.values() if i["path"].name == "b.heic"} == {"서울시청"}

    make("a.jpg", color="blue")  # 이름이 같아도 덮어쓰지 않는다
    photo.scan()
    new = [k for k, i in photo.ITEMS.items() if not i["done"] and i["path"].name == "a.jpg"]
    photo.assign(new, "서울시청")
    assert (photo.BACKUP / "서울시청/a_1.jpg").exists()

    app = photo.dark_app()
    w = photo.Window()
    w.refresh()
    assert w.month.currentData() == ""  # 전체 기간
    assert w.groups.count() == 3 and w.thumbs.count() == 4  # 전체, 서울시청, 집_
    # 타일을 누를 때마다 선택이 켜지고 꺼진다
    from PySide6.QtCore import Qt
    from PySide6.QtTest import QTest
    w.show()
    app.processEvents()
    spot = lambda n: w.thumbs.visualItemRect(w.thumbs.item(n)).center()
    def click(n):
        QTest.mouseClick(w.thumbs.viewport(), Qt.LeftButton, pos=spot(n))
        QTest.qWait(500)  # 더블클릭으로 묶이지 않게
    click(0), click(1)
    assert len(w.thumbs.selectedItems()) == 2 and w.selection.text() == "2개 선택"
    click(0)
    assert [w.thumbs.item(n).isSelected() for n in (0, 1)] == [False, True]
    QTest.mouseDClick(w.thumbs.viewport(), Qt.LeftButton, pos=spot(2))
    if os.environ.get("SHOT"):
        for _ in range(20):
            w.pool.waitForDone()
            app.processEvents()
        w.grab().save(os.environ["SHOT"])
    w.thumbs.selectAll()
    w.name.setCurrentText("여행")
    w.assign_selected()  # 썸네일 로딩 중에 옮겨도 안전해야 한다
    assert len(list((photo.BACKUP / "여행").iterdir())) == 4
    w.pool.waitForDone()
    app.processEvents()
    assert w.thumbs.count() == 4
    w.timer.stop()

    # 가져오기: 일반 폴더를 아이폰 저장소처럼 사용
    import win32com.client
    phone = Path(d, "phone")
    for m in ("202401_a", "202605_a"):
        (phone / m).mkdir(parents=True)
        Image.new("RGB", (50, 50)).save(phone / m / "IMG_1.jpg")
    (phone / "202605_a" / "IMG_1.AAE").write_text("x")
    import time as _t
    def stamp(path, ymd):  # 아이폰 파일의 날짜 = 수정일
        ts = _t.mktime(_t.strptime(ymd, "%Y-%m-%d"))
        os.utime(path, (ts, ts))
    stamp(phone / "202401_a" / "IMG_1.jpg", "2024-01-15")
    stamp(phone / "202605_a" / "IMG_1.jpg", "2026-05-15")
    storage = win32com.client.Dispatch("Shell.Application").NameSpace(str(phone))
    assert photo.import_files("2026-01", "2026-12", root=str(phone)) == (1, 0, [])
    assert (photo.INBOX / "202605_a/IMG_1.jpg").exists()
    photo.scan()
    photo.move(next(i for i in photo.ITEMS.values() if i["path"].parent.name == "202605_a"), "x")
    assert photo.import_files(root=str(phone)) == (1, 1, [])  # 이미 백업한 파일은 다시 안 가져온다

    # 삭제: PC에 같은 파일이 있는 것만
    Image.new("RGB", (70, 70)).save(phone / "202605_a" / "IMG_2.jpg")
    stamp(phone / "202605_a" / "IMG_2.jpg", "2026-05-15")
    # 폴더 이름이 아니라 파일 날짜로 기간을 거른다: 폴더는 6월인데 파일이 5월인 경우
    (phone / "202606_a").mkdir()
    Image.new("RGB", (33, 33)).save(phone / "202606_a" / "IMG_9.jpg")
    stamp(phone / "202606_a" / "IMG_9.jpg", "2026-05-31")
    assert [n for _, n, _ in photo.phone_files(storage, "2026-05", "2026-05")].count("IMG_9.jpg") == 1
    assert "IMG_9.jpg" not in [n for _, n, _ in photo.phone_files(storage, "2026-06", "2026-06")]
    photo.import_files("2026-05", "2026-05", root=str(phone))  # IMG_9 도 PC 에 있어야 삭제 대상이 된다
    photo.scan()
    Image.new("RGB", (44, 44)).save(phone / "202605_a" / "IMG_5.jpg")  # PC 에 없는 파일
    stamp(phone / "202605_a" / "IMG_5.jpg", "2026-05-17")
    targets, missing = photo.find_deletable(storage)
    names = {(t[0], t[1]) for t in targets}
    assert {("202401_a", "IMG_1.jpg"), ("202605_a", "IMG_1.jpg"), ("202606_a", "IMG_9.jpg")} <= names
    only, _ = photo.find_deletable(storage, only={("img_9.jpg", 33 + 0)})  # 크기가 다르면 대상이 아니다
    assert only == []
    nine = next(i["path"] for i in photo.ITEMS.values() if i["path"].name == "IMG_9.jpg")
    only, _ = photo.find_deletable(storage, only={("img_9.jpg", nine.stat().st_size)})
    assert [(t[0], t[1]) for t in only] == [("202606_a", "IMG_9.jpg")]
    photo.delete_from_phone(targets)
    assert not (phone / "202605_a/IMG_1.jpg").exists() and not (phone / "202401_a/IMG_1.jpg").exists()
    assert (phone / "202605_a/IMG_5.jpg").exists() and not (phone / "202605_a/IMG_1.AAE").exists()

    # 아이폰이 한 파일에서 응답하지 않아도 그 파일만 건너뛰고 나머지를 가져온다
    for n, side in (("IMG_3.jpg", 81), ("IMG_4.jpg", 92)):
        Image.new("RGB", (side, side)).save(phone / "202605_a" / n)
        stamp(phone / "202605_a" / n, "2026-05-16")
    os.environ["PHOTO_TEST_HANG"] = "IMG_3.jpg"
    photo.STALL = 4
    count, _, failed = photo.import_files("2026-05", "2026-05", root=str(phone))
    assert failed == ["202605_a/IMG_3.jpg"] and (photo.INBOX / "202605_a/IMG_4.jpg").exists()
    assert photo.load_json("failed.json", []) == ["202605_a/IMG_3.jpg"]
    del os.environ["PHOTO_TEST_HANG"]
    assert photo.import_files("2026-05", "2026-05", root=str(phone))[0] == 1  # 다시 시도하면 성공
    assert photo.load_json("failed.json", []) == []

    # 좌표 이름 폴더는 지명으로 바뀐다
    photo.INBOX, photo.BACKUP = Path(d, "in2"), Path(d, "out2")
    photo.INBOX.mkdir()
    make("g.jpg")
    photo.scan()
    photo.move(next(iter(photo.ITEMS.values())), next(iter(photo.ITEMS.values()))["group"])
    photo.place_name = lambda gps: "서울 중구 태평로"
    photo.scan()
    assert (photo.BACKUP / "서울 중구 태평로/g.jpg").exists()
    assert [p.name for p in photo.BACKUP.iterdir() if p.is_dir() and p.name != ".thumbs"] == ["서울 중구 태평로"]

    # 기간이 달라도 같은 장소는 한 폴더, 예전 월\장소 구조는 합친다
    photo.place_name = lambda gps: None
    photo.INBOX, photo.BACKUP = Path(d, "in3"), Path(d, "out3")
    photo.INBOX.mkdir()
    make("may.jpg")
    make("jan.jpg", when="2025:01:10 09:00:00")
    for month, name in (("2026-05", "may.jpg"), ("2025-01", "jan.jpg")):
        old = photo.BACKUP / month / "우리집"
        old.mkdir(parents=True)
        (photo.INBOX / name).replace(old / name)
    photo.scan()
    assert sorted(p.name for p in (photo.BACKUP / "우리집").iterdir()) == ["jan.jpg", "may.jpg"]
    assert not (photo.BACKUP / "2026-05").exists() and not (photo.BACKUP / "2025-01").exists()
    assert {i["month"] for i in photo.ITEMS.values()} == {"2025-01", "2026-05"}

    # 장소 이름 변경: 전 기간 사진이 옮겨지고, 다음 사진도 새 이름을 따른다
    from PySide6.QtWidgets import QInputDialog
    photo.save_json("places.json", [{"name": "우리집", "gps": list(next(iter(photo.ITEMS.values()))["gps"])}])
    w.refresh()
    w.groups.setCurrentRow(1)
    assert w.group() == "우리집"
    QInputDialog.getText = lambda *a, **k: ("본가", True)
    w.rename_selected()
    assert w.group() == "본가" and w.thumbs.count() == 2
    assert sorted(p.name for p in (photo.BACKUP / "본가").iterdir()) == ["jan.jpg", "may.jpg"]
    assert not (photo.BACKUP / "우리집").exists()
    make("new.jpg", color="green")
    photo.scan()
    assert {i["group"] for i in photo.ITEMS.values()} == {"본가"}

    # 선택한 사진만 백업된다
    from PySide6.QtWidgets import QMessageBox
    QMessageBox.question = lambda *a, **k: QMessageBox.Yes
    photo.INBOX, photo.BACKUP = Path(d, "in4"), Path(d, "out4")
    photo.INBOX.mkdir()
    make("keep.jpg")
    make("skip.jpg", color="green")
    photo.scan()
    w.refresh()
    w.thumbs.selectAll()
    next(c for c in (w.thumbs.item(n) for n in range(w.thumbs.count()))
         if photo.ITEMS[c.data(Qt.UserRole)]["path"].name == "skip.jpg").setSelected(False)
    w.backup_selected()
    assert [p.name for p in photo.INBOX.iterdir()] == ["skip.jpg"]
    assert [p.name for p in photo.BACKUP.rglob("*.jpg") if ".thumbs" not in p.parts] == ["keep.jpg"]
    w.pool.waitForDone()

    # 라이브러리 지정: 남의 사진이 있는 폴더는 거절, 빈 폴더는 안에 가져오기 폴더를 둔다
    other = Path(d, "other")
    other.mkdir()
    (other / "mine.jpg").write_bytes(b"x")
    try:
        photo.set_library(other)
        raise AssertionError("거절해야 함")
    except ValueError:
        pass
    photo.set_library(Path(d, "lib"))
    assert photo.INBOX == photo.BACKUP / "_가져오기"
    photo.INBOX.mkdir()
    make("n.jpg", gps=False)  # 가져오기 바로 아래 파일도 미백업
    (photo.BACKUP / ".iphone_staging").mkdir()
    (photo.BACKUP / ".iphone_staging" / "half.jpg").write_bytes(b"x")
    photo.scan()
    assert [(i["path"].name, i["done"]) for i in photo.ITEMS.values()] == [("n.jpg", False)]
    photo.set_library(photo.BACKUP)  # 다시 선택 가능

    # 백업 전 그룹의 이름 변경: 폴더는 만들지 않고, 같은 좌표의 사진은 새 이름으로 합쳐진다
    photo.INBOX, photo.BACKUP = Path(d, "in5"), Path(d, "out5")
    photo.INBOX.mkdir()
    make("p1.jpg")
    photo.scan()
    old = next(iter(photo.ITEMS.values()))["group"]
    photo.rename_group(old, "회사")
    assert next(iter(photo.ITEMS.values()))["group"] == "회사" and not (photo.BACKUP / "회사").exists()
    make("p2.jpg", color="blue")  # 같은 좌표의 새 사진
    photo.scan()
    assert {i["group"] for i in photo.ITEMS.values()} == {"회사"}

    # 선택한 사진만 아이폰에서 삭제한다
    photo.INBOX, photo.BACKUP = Path(d, "in6"), Path(d, "out6")
    photo.INBOX.mkdir()
    phone6 = Path(d, "phone6")
    (phone6 / "202605_a").mkdir(parents=True)
    make("sel.jpg")
    make("other.jpg", color="green")
    for name in ("sel.jpg", "other.jpg"):
        shutil.copy2(photo.INBOX / name, phone6 / "202605_a" / name)
        stamp(phone6 / "202605_a" / name, "2026-05-03")
    photo.iphone_storage = lambda: win32com.client.Dispatch("Shell.Application").NameSpace(str(phone6))
    QMessageBox.warning = lambda *a, **k: QMessageBox.Yes
    QMessageBox.information = lambda *a, **k: None
    photo.scan()
    w.refresh()
    w.thumbs.clearSelection()
    next(c for c in (w.thumbs.item(n) for n in range(w.thumbs.count()))
         if photo.ITEMS[c.data(Qt.UserRole)]["path"].name == "sel.jpg").setSelected(True)
    w.delete_selected()
    end = _t.time() + 60
    while (photo.STATUS["busy"] or w.was_busy or w.after) and _t.time() < end:
        app.processEvents()
        w.poll()
        _t.sleep(0.05)
    assert [p.name for p in (phone6 / "202605_a").iterdir()] == ["other.jpg"]
    assert (photo.INBOX / "sel.jpg").exists()  # PC 의 사진은 남는다
    w.pool.waitForDone()

    # 한 번 실패한 파일은 끝에서 다시 시도한다
    phone7 = Path(d, "phone7")
    (phone7 / "202605_a").mkdir(parents=True)
    Image.new("RGB", (40, 40)).save(phone7 / "202605_a" / "IMG_7.jpg")
    calls, real = [], photo.copy_file
    def flaky(*args):
        calls.append(args[2])
        if len(calls) == 1:
            raise RuntimeError("일시 실패")
        return real(*args)
    photo.copy_file = flaky
    import contextlib, io, json as _json
    class Out(io.StringIO):
        def reconfigure(self, **k):
            pass
    out = Out()
    stage = Path(d, "stage7")
    stage.mkdir()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(None):
        photo.phone_worker(dict(start="", end="", root=str(phone7), stage=str(stage), inbox=str(Path(d, "in7")),
                                done=[], skip=[], bad=[]))
    photo.copy_file = real
    kinds = [_json.loads(line)["t"] for line in out.getvalue().splitlines()]
    assert [k for k in kinds if k != "beat"] == ["list", "file", "fail", "file", "ok", "end"], kinds

    # 작업 프로세스의 Windows 오류창은 스스로 닫힌다
    import ctypes, threading
    photo.close_own_dialogs()
    box = threading.Thread(target=ctypes.windll.user32.MessageBoxW, args=(None, "test", "test", 0), daemon=True)
    box.start()
    box.join(10)
    assert not box.is_alive()

    # 작업 프로세스를 끝낼 때 자식 프로세스까지 끝난다
    import subprocess, sys as _sys
    child = "import subprocess,sys,time;p=subprocess.Popen([sys._base_executable,'-c','import time;time.sleep(60)']);print(p.pid,flush=True);time.sleep(60)"
    proc = subprocess.Popen([_sys._base_executable, "-c", child], stdout=subprocess.PIPE, text=True)
    grandchild = proc.stdout.readline().strip()
    photo.kill_tree(proc)
    _t.sleep(1)
    listed = subprocess.run(["tasklist", "/FI", f"PID eq {grandchild}"], capture_output=True, text=True,
                            errors="replace").stdout
    assert "python" not in listed.lower()

    # 사진 한 장의 파일은 함께 묶인다
    assert len({photo.photo_key("a", n) for n in ("IMG_1673.JPG", "IMG_E1673.JPG", "IMG_O1673.AAE", "IMG_1673.MOV")}) == 1
    assert photo.photo_key("a", "IMG_1673.JPG") != photo.photo_key("a", "IMG_1674.JPG")
print("OK")
