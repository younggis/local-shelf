"""Generate the synthetic acceptance fixtures.

Everything is reproducible from this script: DOCX/XLSX/PPTX with Chinese text,
a scanned PDF and a PNG that both contain "报价单", duplicate content across
directories, same-name-different-content pairs, and deliberately broken inputs.

Usage:
    python scripts/make-fixtures.py                 # into tests/fixtures/generated
    python scripts/make-fixtures.py --smoke-copy    # also copy a few files into the
                                                    # real 文档/下载/图片 folders so the
                                                    # installed app discovers them
"""

from __future__ import annotations

import argparse
import os
import shutil
import sys
import zipfile

from docx import Document
from openpyxl import Workbook
from PIL import Image, ImageDraw, ImageFont
from pptx import Presentation
from pptx.util import Inches, Pt

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "tests", "fixtures", "generated")
HOME = os.path.join(OUT, "home")

FONT_CANDIDATES = [
    r"C:\Windows\Fonts\simhei.ttf",
    r"C:\Windows\Fonts\Deng.ttf",
    r"C:\Windows\Fonts\msyh.ttc",
]


def font(size: int) -> ImageFont.FreeTypeFont:
    for path in FONT_CANDIDATES:
        if os.path.exists(path):
            return ImageFont.truetype(path, size)
    return ImageFont.load_default()


def ensure(path: str) -> str:
    os.makedirs(os.path.dirname(path), exist_ok=True)
    return path


def make_docx(path: str) -> None:
    document = Document()
    document.add_heading("报价单", level=1)
    document.add_paragraph("客户：示例科技有限公司")
    document.add_paragraph("项目：知识库检索系统部署")
    document.add_paragraph("含税总价：12,000 元")
    table = document.add_table(rows=3, cols=2)
    table.style = "Table Grid"
    rows = [("项目", "金额"), ("软件许可", "8,000"), ("实施服务", "4,000")]
    for row, (left, right) in zip(table.rows, rows):
        row.cells[0].text = left
        row.cells[1].text = right
    document.save(path)


def make_xlsx(path: str) -> None:
    workbook = Workbook()
    sheet = workbook.active
    sheet.title = "报价明细"
    sheet.append(["项目", "数量", "单价", "金额"])
    sheet.append(["知识库许可", 1, 8000, 8000])
    sheet.append(["实施服务", 1, 4000, 4000])
    sheet.append(["培训", 2, 1500, 3000])
    sheet.append(["合计", "", "", 15000])
    workbook.save(path)


def make_pptx(path: str) -> None:
    presentation = Presentation()
    slide = presentation.slides.add_slide(presentation.slide_layouts[1])
    slide.shapes.title.text = "第三季度报价"
    body = slide.placeholders[1]
    body.text = "含税总价 12,000 元"
    frame = body.text_frame
    paragraph = frame.add_paragraph()
    paragraph.text = "交付周期：两周"
    paragraph.font.size = Pt(20)
    presentation.save(path)


def make_scanned_pdf(path: str) -> None:
    image = Image.new("RGB", (1240, 1754), "white")
    draw = ImageDraw.Draw(image)
    title_font = font(72)
    body_font = font(44)
    draw.text((120, 180), "报价单", font=title_font, fill=(20, 20, 30))
    draw.text((120, 320), "客户：示例科技有限公司", font=body_font, fill=(30, 30, 40))
    draw.text((120, 400), "含税总价：12,000 元", font=body_font, fill=(30, 30, 40))
    draw.text((120, 480), "交付周期：两周", font=body_font, fill=(30, 30, 40))
    draw.rectangle([120, 580, 1120, 640], outline=(60, 60, 80), width=3)
    draw.text((140, 592), "备注：此文件为扫描件，用于验证图片文字识别。", font=font(34), fill=(60, 60, 80))
    image.save(path, "PDF", resolution=150.0)


def make_png(path: str) -> None:
    image = Image.new("RGB", (1000, 420), "white")
    draw = ImageDraw.Draw(image)
    draw.text((40, 40), "报价单", font=font(96), fill=(20, 20, 40))
    draw.text((40, 190), "含税总价 12,000 元", font=font(52), fill=(40, 40, 60))
    draw.text((40, 280), "报价日期 2026-11-30", font=font(40), fill=(70, 70, 90))
    draw.rectangle([36, 30, 964, 390], outline=(50, 60, 120), width=4)
    image.save(path)


def write_text(path: str, text: str, encoding: str = "utf-8") -> None:
    with open(path, "wb") as handle:
        handle.write(text.encode(encoding))


def build_home() -> None:
    wechat = os.path.join(
        HOME, "Documents", "xwechat_files", "wxid_demo", "msg", "file"
    )
    qq_pics = os.path.join(HOME, "Pictures", "QQ")
    downloads = os.path.join(HOME, "Downloads")
    documents = os.path.join(HOME, "Documents")
    for folder in (wechat, qq_pics, downloads, documents):
        os.makedirs(folder, exist_ok=True)

    make_xlsx(ensure(os.path.join(wechat, "报价单.xlsx")))
    make_docx(ensure(os.path.join(documents, "本地搜索验收-报价单.docx")))
    make_pptx(ensure(os.path.join(documents, "第三季度报价.pptx")))
    make_scanned_pdf(ensure(os.path.join(downloads, "飞书报价单.pdf")))
    make_png(ensure(os.path.join(qq_pics, "报价单截图.png")))
    shutil.copyfile(
        os.path.join(qq_pics, "报价单截图.png"),
        ensure(os.path.join(documents, "报价单截图-副本.png")),
    )

    write_text(
        ensure(os.path.join(documents, "合同-UTF8.txt")),
        "甲方与乙方签订采购合同，报价单见附件。\n合同金额以最终报价为准。\n",
    )
    write_text(
        ensure(os.path.join(documents, "合同-GB18030.txt")),
        "本文件使用 GB18030 编码，内容同样提到报价单与合同。\n",
        encoding="gb18030",
    )
    duplicate = "这份材料在两个目录各有一份，内容完全一致，用于验证内容去重。\n"
    write_text(ensure(os.path.join(documents, "重复内容A.txt")), duplicate)
    write_text(ensure(os.path.join(downloads, "重复内容B.txt")), duplicate)

    write_text(ensure(os.path.join(documents, "说明.txt")), "这是文档目录里的说明文件。\n")
    write_text(ensure(os.path.join(downloads, "说明.txt")), "这是下载目录里的说明文件，内容不同。\n")

    open(ensure(os.path.join(documents, "空文件.txt")), "wb").close()

    with open(ensure(os.path.join(documents, "损坏文档.docx")), "wb") as handle:
        handle.write(b"this is definitely not a zip archive")
    with zipfile.ZipFile(ensure(os.path.join(documents, "缺正文文档.docx")), "w") as archive:
        archive.writestr("docProps/app.xml", "<Properties/>")

    with open(ensure(os.path.join(documents, "未知格式.xyz")), "wb") as handle:
        handle.write(bytes(range(64)) * 4)


def copy_smoke() -> None:
    """Copy a small subset into the real known folders for a GUI smoke test."""
    user = os.path.expanduser("~")
    mappings = [
        (os.path.join(HOME, "Documents", "本地搜索验收-报价单.docx"), os.path.join(user, "Documents")),
        (os.path.join(HOME, "Downloads", "飞书报价单.pdf"), os.path.join(user, "Downloads")),
        (os.path.join(HOME, "Pictures", "QQ", "报价单截图.png"), os.path.join(user, "Pictures")),
        (os.path.join(HOME, "Documents", "合同-UTF8.txt"), os.path.join(user, "Documents")),
    ]
    for source, target_dir in mappings:
        if not os.path.isdir(target_dir):
            print(f"skip (missing target): {target_dir}")
            continue
        target = os.path.join(target_dir, os.path.basename(source))
        shutil.copyfile(source, target)
        print(f"copied -> {target}")


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--smoke-copy", action="store_true")
    args = parser.parse_args()

    if os.path.isdir(OUT):
        shutil.rmtree(OUT)
    os.makedirs(HOME, exist_ok=True)
    build_home()
    print(f"fixtures written to {HOME}")

    if args.smoke_copy:
        copy_smoke()
    return 0


if __name__ == "__main__":
    sys.exit(main())
