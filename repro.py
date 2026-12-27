"""Reproduce the header and TOC layout with a fixed English-to-Chinese glossary."""

import hashlib
import json
import logging
import sys
from pathlib import Path

import numpy as np
import pymupdf
from babeldoc import _rust_il
from babeldoc.docvision.base_doclayout import DocLayoutModel
from babeldoc.docvision.base_doclayout import YoloResult
from babeldoc.format.pdf.high_level import translate
from babeldoc.format.pdf.translation_config import TranslationConfig
from babeldoc.translator.translator import BaseTranslator
from babeldoc.translator.translator import OpenAITranslator
from babeldoc.translator.translator import set_translate_rate_limiter
from reportlab.pdfbase.pdfmetrics import stringWidth
from reportlab.pdfgen.canvas import Canvas

LOG = logging.getLogger("repro")
TERMS = {
    "Contents": "目录",
    "Orchard": "果园",
    "Harbors": "港口",
    "Lantern": "灯笼",
    "Meadows": "草地",
    "Summits": "山峰",
}


class Glossary(BaseTranslator):
    name = "offline-fixture"

    get_formular_placeholder = OpenAITranslator.get_formular_placeholder
    get_rich_text_left_placeholder = OpenAITranslator.get_rich_text_left_placeholder
    get_rich_text_right_placeholder = OpenAITranslator.get_rich_text_right_placeholder

    def do_llm_translate(self, text, rate_limit_params=None):
        if text is None:
            return None
        marker = "## Here is the input:\n\n"
        if marker not in text:
            return self.do_translate(
                text.rsplit("Now translate the following text:\n\n", 1)[-1]
            )
        items = json.loads(text.rsplit(marker, 1)[-1])
        return json.dumps(
            [
                {"id": item["id"], "output": self.do_translate(item["input"])}
                for item in items
            ],
            ensure_ascii=False,
        )

    def do_translate(self, text, rate_limit_params=None):
        LOG.info("input %r", text)
        for source, target in TERMS.items():
            text = text.replace(source, target)
        return text.replace("</style> 目录", "</style>目录")


class Layout:
    def __init__(self, boxes):
        self.boxes = boxes

    def handle_document(self, pages, mupdf_doc, translate_config, save_debug_image):
        for page in pages:
            yield (
                page,
                YoloResult(
                    names={0: "title", 1: "plain text"},
                    boxes_data=np.array(self.boxes),
                ),
            )


def fixture(path):
    pdf = Canvas(str(path), pagesize=(360, 220), invariant=1)
    pdf.setAuthor("Synthetic test")
    pdf.setTitle("Field guide")
    pdf.setFillColorRGB(0.05, 0.42, 0.7)
    pdf.setFont("Helvetica-Bold", 12)
    pdf.drawRightString(332, 190, "FG2026")
    pdf.setFillColorRGB(0.05, 0.16, 0.30)
    pdf.setFont("Helvetica-Bold", 8)
    pdf.drawRightString(332, 178, "Contents")
    pdf.setStrokeColorRGB(0.05, 0.42, 0.7)
    pdf.line(28, 170, 332, 170)
    boxes = [[276, 12, 340, 46, 0.99, 1]]
    font = "Helvetica"
    pdf.setFont(font, 11)
    for i, title in enumerate(list(TERMS)[1:]):
        y = 144 - i * 22
        pdf.drawString(28, y, title)
        start = 36 + stringWidth(title, font, 11)
        pdf.drawString(
            start, y, ". " * int((313 - start) / stringWidth(". ", font, 11))
        )
        pdf.drawRightString(332, y, str(11 + i * 11))
        boxes.append([22, 220 - y - 14, 338, 220 - y + 5, 0.99, 0])
    pdf.save()
    return Layout(boxes)


def main(root, source=None):
    root.mkdir(parents=True)
    if source is None:
        source = root / "guide.pdf"
        model = fixture(source)
    else:
        model = DocLayoutModel.load_onnx()
    LOG.info(
        "extension %s", hashlib.sha256(Path(_rust_il.__file__).read_bytes()).hexdigest()
    )
    set_translate_rate_limiter(1000)
    result = translate(
        TranslationConfig(
            translator=Glossary("en", "zh-CN", ignore_cache=True),
            input_file=source,
            lang_in="en",
            lang_out="zh-CN",
            doc_layout_model=model,
            working_dir=root / "work",
            output_dir=root / "out",
            no_dual=True,
            auto_extract_glossary=False,
            capture_stages=True,
            capture_dir=root / "capture",
            pool_max_workers=1,
        )
    )
    with pymupdf.open(result.mono_pdf_path) as doc:
        LOG.info("text %r", doc[0].get_text()[:300])


if __name__ == "__main__":
    logging.basicConfig(level=logging.WARNING)
    LOG.setLevel(logging.INFO)
    main(*(Path(arg).resolve() for arg in sys.argv[1:]))
