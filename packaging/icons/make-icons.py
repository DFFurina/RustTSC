# 生成 RustTSC 的占位图标：PNG（Linux / macOS 源图）与 ICO（Windows 安装包）。
# 怎么用：python packaging/icons/make-icons.py
# 产物：  packaging/icons/rusttsc-1024.png、rusttsc-256.png、rusttsc.ico
# 说明：  这是占位美术（深色圆角底 + 屏幕块），换正式设计稿时保持文件名不变，
#         各打包脚本（Inno / WiX / .deb / AppImage / .app）都不用改。

from pathlib import Path

from PIL import Image, ImageDraw

OUT = Path(__file__).resolve().parent
SIZE = 1024

BG = (31, 36, 48, 255)
BORDER = (58, 65, 82, 255)
SCREEN = (79, 195, 247, 255)
SCREEN_EDGE = (41, 121, 158, 255)
STAND = (138, 180, 248, 255)


def draw_master() -> Image.Image:
    """画 1024x1024 的主图：圆角底 + 屏幕 + 底座。"""
    img = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)

    d.rounded_rectangle([8, 8, SIZE - 8, SIZE - 8], radius=176, fill=BG, outline=BORDER, width=12)
    # 屏幕
    d.rounded_rectangle([176, 256, 848, 656], radius=24, fill=SCREEN_EDGE)
    d.rounded_rectangle([192, 272, 832, 640], radius=16, fill=SCREEN)
    # 底座
    d.rounded_rectangle([420, 700, 604, 740], radius=12, fill=STAND)
    d.rounded_rectangle([320, 740, 704, 776], radius=18, fill=STAND)
    return img


def main() -> None:
    master = draw_master()
    master.save(OUT / "rusttsc-1024.png")

    master.resize((256, 256), Image.LANCZOS).save(OUT / "rusttsc-256.png")

    # ICO 里塞多个尺寸，Windows 会按需要挑。
    sizes = [(16, 16), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)]
    master.save(OUT / "rusttsc.ico", format="ICO", sizes=sizes)

    for name in ("rusttsc-1024.png", "rusttsc-256.png", "rusttsc.ico"):
        p = OUT / name
        print(f"{name} {p.stat().st_size} bytes")


if __name__ == "__main__":
    main()
