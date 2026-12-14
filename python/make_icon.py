"""icon.ico 생성: 사진 타일 + 백업(아래 화살표) 배지."""
from PIL import Image, ImageDraw

S = 1024
img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
d = ImageDraw.Draw(img)
d.rounded_rectangle((32, 32, 992, 992), 220, fill="#1e2330")
d.rounded_rectangle((160, 200, 864, 760), 70, fill="#f4f6fb")  # 사진 테두리
d.rounded_rectangle((208, 248, 816, 712), 40, fill="#7cc0ff")  # 하늘
d.ellipse((620, 300, 730, 410), fill="#ffd45e")  # 해
d.polygon([(208, 712), (420, 420), (640, 712)], fill="#2f9e6f")  # 산
d.polygon([(450, 712), (630, 500), (816, 712)], fill="#46bd88")
d.ellipse((560, 560, 960, 960), fill="#3d8bfd", outline="#1e2330", width=28)  # 배지
d.rounded_rectangle((728, 650, 792, 800), 24, fill="white")
d.polygon([(668, 764), (852, 764), (760, 872)], fill="white")
root = __import__("pathlib").Path(__file__).resolve().parent.parent
(root / "build").mkdir(exist_ok=True)
img.save(root / "icon.ico", sizes=[(n, n) for n in (16, 24, 32, 48, 64, 128, 256)])
img.resize((256, 256), Image.LANCZOS).save(root / "build" / "icon_preview.png")
