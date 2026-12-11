import os, tempfile
from pathlib import Path
from PIL import Image
import photo
lookup = photo.place_name
photo.place_name = lambda gps: None  # 테스트는 네트워크를 쓰지 않는다

with tempfile.TemporaryDirectory() as d:
    photo.INBOX, photo.BACKUP = Path(d, "in"), Path(d, "out")
    photo.INBOX.mkdir()

    def make(name, gps=True, color="red"):
        exif = Image.Exif()
        exif.get_ifd(0x8769)[36867] = "2026:05:03 10:00:00"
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
    assert (photo.BACKUP / "2026-05/서울시청/a.jpg").exists()
    assert (photo.BACKUP / "2026-05/집_/c.jpg").exists()
    photo.scan()  # 같은 장소의 남은 사진은 새 이름을 따라간다
    assert {i["group"] for i in photo.ITEMS.values() if i["path"].name == "b.heic"} == {"서울시청"}

    make("a.jpg", color="blue")  # 이름이 같아도 덮어쓰지 않는다
    photo.scan()
    new = [k for k, i in photo.ITEMS.items() if not i["done"] and i["path"].name == "a.jpg"]
    photo.assign(new, "서울시청")
    assert (photo.BACKUP / "2026-05/서울시청/a_1.jpg").exists()

    app = photo.dark_app()
    w = photo.Window()
    w.refresh()
    assert w.month.currentData() == "2026-05"
    assert w.groups.count() == 3 and w.thumbs.count() == 4  # 전체, 서울시청, 집_
    w.thumbs.selectAll()
    w.name.setCurrentText("여행")
    w.assign_selected()  # 썸네일 로딩 중에 옮겨도 안전해야 한다
    assert len(list((photo.BACKUP / "2026-05/여행").iterdir())) == 4
    w.pool.waitForDone()
    app.processEvents()
    assert w.thumbs.count() == 4
    if os.environ.get("SHOT"):
        w.show()
        for _ in range(20):
            app.processEvents()
            w.pool.waitForDone()
        w.grab().save(os.environ["SHOT"])
    w.timer.stop()

    # 가져오기: 일반 폴더를 아이폰 저장소처럼 사용
    import win32com.client
    phone = Path(d, "phone")
    for m in ("202401_a", "202605_a"):
        (phone / m).mkdir(parents=True)
        Image.new("RGB", (50, 50)).save(phone / m / "IMG_1.jpg")
    (phone / "202605_a" / "IMG_1.AAE").write_text("x")
    storage = win32com.client.Dispatch("Shell.Application").NameSpace(str(phone))
    assert photo.import_files(storage, "2026-01", "2026-12") == (1, 0, [])
    assert (photo.INBOX / "202605_a/IMG_1.jpg").exists()
    photo.scan()
    photo.move(next(i for i in photo.ITEMS.values() if i["path"].parent.name == "202605_a"), "x")
    assert photo.import_files(storage) == (1, 1, [])  # 이미 백업한 파일은 다시 안 가져온다

    # 삭제: PC에 같은 파일이 있는 것만
    Image.new("RGB", (70, 70)).save(phone / "202605_a" / "IMG_2.jpg")
    targets, missing = photo.find_deletable(storage)
    assert {(t[0], t[1]) for t in targets} == {("202401_a", "IMG_1.jpg"), ("202605_a", "IMG_1.jpg")}
    assert missing == 1
    photo.delete_from_phone(targets)
    assert not (phone / "202605_a/IMG_1.jpg").exists() and not (phone / "202401_a/IMG_1.jpg").exists()
    assert (phone / "202605_a/IMG_2.jpg").exists() and (phone / "202605_a/IMG_1.AAE").exists()
    assert len(list(photo.BACKUP.rglob("IMG_1*.jpg"))) + len(list(photo.INBOX.rglob("IMG_1*.jpg"))) == 2

    # 파일 하나가 실패해도 나머지는 계속 가져온다
    real = photo.copy_file
    def flaky(shell, item, name, size, stage):
        if name == "IMG_3.jpg":
            raise RuntimeError("멈춤")
        return real(shell, item, name, size, stage)
    photo.copy_file = flaky
    for n, side in (("IMG_3.jpg", 81), ("IMG_4.jpg", 92)):
        Image.new("RGB", (side, side)).save(phone / "202605_a" / n)
    count, _, failed = photo.import_files(storage, "2026-05", "2026-05")
    assert failed == ["202605_a/IMG_3.jpg"] and (photo.INBOX / "202605_a/IMG_4.jpg").exists()
    photo.copy_file = real

    # 좌표 이름 폴더는 지명으로 바뀐다
    photo.INBOX, photo.BACKUP = Path(d, "in2"), Path(d, "out2")
    photo.INBOX.mkdir()
    make("g.jpg")
    photo.scan()
    photo.move(next(iter(photo.ITEMS.values())), next(iter(photo.ITEMS.values()))["group"])
    photo.place_name = lambda gps: "서울 중구 태평로"
    photo.scan()
    assert (photo.BACKUP / "2026-05/서울 중구 태평로/g.jpg").exists()
    assert [p.name for p in (photo.BACKUP / "2026-05").iterdir()] == ["서울 중구 태평로"]
print("OK")
