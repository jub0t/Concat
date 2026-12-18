#!/usr/bin/env python3
"""The Add-ons authoring guide as a PDF, built from docs/ADDONS.md.

    scripts/make-addons-pdf.py                 # write the guide the app ships
    scripts/make-addons-pdf.py --out look.pdf  # somewhere else, to look at it

Settings > Add-ons > Docs opens a PDF, and a PDF cannot be written by the
window: this is where it comes from. The markdown keeps being the one
source - a person edits docs/ADDONS.md - and this draws it as
src/crates/concat/docs/addons-guide.pdf, which the crate embeds with
include_bytes!. The file is checked in, so a build needs neither Python nor
the network; run this again whenever the markdown changes.

Needs reportlab. The GapCode runtime carries it
(plugins/cache/gapgpt/pdf/*/skills/pdf/scripts/gap_runtime.py prints which
python to use); otherwise `pip install reportlab`.
"""

import argparse
import pathlib
import re
import sys

from reportlab.lib import colors
from reportlab.lib.enums import TA_JUSTIFY
from reportlab.lib.pagesizes import A4
from reportlab.lib.styles import ParagraphStyle
from reportlab.lib.units import mm
from reportlab.pdfbase import pdfmetrics
from reportlab.platypus import (
    BaseDocTemplate,
    Frame,
    KeepTogether,
    PageTemplate,
    Paragraph,
    Preformatted,
    Spacer,
    Table,
    TableStyle,
)

# The code the guide is about, rather than the machine this runs on: the
# window's docs folder beside the crate that embeds it.
ROOT = pathlib.Path(__file__).resolve().parent.parent
SOURCE = ROOT / "docs" / "ADDONS.md"
SHIPPED = ROOT / "src" / "crates" / "concat" / "docs" / "addons-guide.pdf"

# Concat's own blue, off the logo: what a heading's rule and a table's
# header wear.
BLUE = colors.HexColor("#0568fd")
INK = colors.HexColor("#1c1e21")
MUTED = colors.HexColor("#5c6570")
RULE = colors.HexColor("#dfe3e8")
PAPER = colors.HexColor("#f5f6f8")

PAGE = A4
MARGIN = 20 * mm
FOOT = 16 * mm
CONTENT_W = PAGE[0] - 2 * MARGIN

# Built-in faces only, so the PDF carries no font it would have to embed
# and cannot grow stale: the guide is English, and the two characters
# outside ASCII that the markdown uses - an ellipsis and a pointing
# angle - are in the Latin-1 the standard fonts are encoded with.
TITLE = ParagraphStyle(
    "title", fontName="Helvetica-Bold", fontSize=21, leading=25, textColor=INK
)
KICKER = ParagraphStyle(
    "kicker", fontName="Helvetica-Bold", fontSize=8, leading=11,
    textColor=BLUE, spaceAfter=6,
)
H2 = ParagraphStyle(
    "h2", fontName="Helvetica-Bold", fontSize=13.5, leading=17, textColor=INK,
    spaceBefore=15, spaceAfter=5,
)
H3 = ParagraphStyle(
    "h3", fontName="Helvetica-Bold", fontSize=11, leading=14.5, textColor=INK,
    spaceBefore=11, spaceAfter=3,
)
BODY = ParagraphStyle(
    "body", fontName="Helvetica", fontSize=10.2, leading=14.6, textColor=INK,
    alignment=TA_JUSTIFY, spaceAfter=6,
)
BULLET = ParagraphStyle(
    "bullet", parent=BODY, leftIndent=11, firstLineIndent=-11, spaceAfter=4,
)
CODE = ParagraphStyle(
    "code", fontName="Courier", fontSize=8.6, leading=11.8, textColor=INK
)
# A table's cells are set at one size, so the widths its columns are given
# and the text drawn into them are measured the same way.
TABLE_SIZE = 9.3
TH = ParagraphStyle(
    "th", fontName="Helvetica-Bold", fontSize=TABLE_SIZE, leading=12.4,
    textColor=colors.white,
)
TD = ParagraphStyle(
    "td", fontName="Helvetica", fontSize=TABLE_SIZE, leading=12.4, textColor=INK
)
FOOTER = ParagraphStyle(
    "footer", fontName="Helvetica", fontSize=8, leading=10, textColor=MUTED
)


def escaped(text: str) -> str:
    """The characters reportlab's markup would read as its own."""
    return text.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")


def inline(text: str) -> str:
    """A line of markdown, as reportlab's mini-markup."""
    drawn = escaped(text)
    drawn = re.sub(r"\[([^\]]+)\]\(([^)]+)\)", r'<link href="\2">\1</link>', drawn)
    drawn = re.sub(r"\*\*([^*]+)\*\*", r"<b>\1</b>", drawn)
    return re.sub(r"`([^`]+)`", r'<font name="Courier">\1</font>', drawn)


def blocks(markdown: str) -> list[tuple]:
    """The document as blocks: headings, prose, bullets, code and tables.

    Hand read rather than through a markdown library: the file uses five
    shapes and nothing else, and a library would be one more thing a
    build needs.
    """
    out: list[tuple] = []
    lines = markdown.splitlines()
    paragraph: list[str] = []
    bullets: list[str] = []
    at = 0

    def flush() -> None:
        if paragraph:
            out.append(("p", " ".join(paragraph)))
            paragraph.clear()
        if bullets:
            out.append(("bullets", list(bullets)))
            bullets.clear()

    while at < len(lines):
        line = lines[at]
        bare = line.strip()

        if bare.startswith("```"):
            flush()
            at += 1
            code = []
            while at < len(lines) and not lines[at].strip().startswith("```"):
                code.append(lines[at])
                at += 1
            at += 1
            while code and not code[-1].strip():
                code.pop()
            out.append(("code", "\n".join(code)))
        elif not bare:
            flush()
            at += 1
        elif (heading := re.match(r"^(#{1,6})\s+(.*)$", bare)):
            flush()
            out.append(("h", len(heading.group(1)), heading.group(2).strip()))
            at += 1
        elif bare.startswith("|"):
            flush()
            rows = []
            while at < len(lines) and lines[at].strip().startswith("|"):
                rows.append([cell.strip() for cell in lines[at].strip().strip("|").split("|")])
                at += 1
            if len(rows) > 1 and all(re.fullmatch(r":?-{2,}:?", cell) for cell in rows[1]):
                del rows[1]
            out.append(("table", rows))
        elif (item := re.match(r"^[-*]\s+(.*)$", bare)):
            if paragraph:
                flush()
            bullets.append(item.group(1).strip())
            at += 1
        else:
            if bullets:
                flush()
            paragraph.append(bare)
            at += 1

    flush()
    return out


def bare(text: str) -> str:
    """A cell's text without the marks that style it rather than say it."""
    return re.sub(r"`|\*\*|\[([^\]]+)\]\([^)]+\)", r"\1", text)


def widest(text: str) -> float:
    """How wide a table cell's longest line is, drawn.

    Measured in the monospace face whatever the cell is: a code span sets
    in it and a word runs wider there than in the prose face, so a width
    that holds in Courier holds in either.
    """
    return pdfmetrics.stringWidth(bare(text), "Courier", TABLE_SIZE)


def unbreakable(text: str) -> float:
    """The widest run of a cell reportlab would not break of its own accord."""
    return max(
        (
            pdfmetrics.stringWidth(word, "Courier", TABLE_SIZE)
            for word in bare(text).split()
        ),
        default=1.0,
    )


def columns(rows: list[list[str]]) -> list[float]:
    """Column widths: what each has to hold, and nothing narrower.

    A column is given the room its longest line wants, shared out in
    proportion, but never less than its longest *word*: a cell like
    `packages[].files[].sha256` has no space in it, and a column squeezed
    under its width breaks it a letter to a line rather than wrapping it
    where a reader would. The last column takes the slack, which is where
    a table's prose sits in every table this draws.
    """
    count = max(len(row) for row in rows)
    floors, wants = [], []
    for index in range(count):
        cells = [row[index] for row in rows if index < len(row)]
        floors.append(max(unbreakable(cell) for cell in cells))
        wants.append(
            min(max(widest(cell) for cell in cells), CONTENT_W * 0.45)
        )

    total = sum(wants) or 1.0
    widths = [max(floors[i], CONTENT_W * wants[i] / total) for i in range(count)]
    for index in range(count - 1):
        widths[index] = max(min(widths[index], wants[index] + 12), floors[index])
    widths[-1] += CONTENT_W - sum(widths)
    if widths[-1] < floors[-1]:
        widths[-1] = floors[-1]
    if sum(widths) > CONTENT_W + 0.5:
        widths = [width * CONTENT_W / sum(widths) for width in widths]
    return widths


def code_box(text: str) -> KeepTogether:
    """A fence, as a panel: monospace on a tint, apart from the prose."""
    panel = Table([[Preformatted(text, CODE)]], colWidths=[CONTENT_W])
    panel.setStyle(
        TableStyle(
            [
                ("BACKGROUND", (0, 0), (-1, -1), PAPER),
                ("BOX", (0, 0), (-1, -1), 0.4, RULE),
                ("LINEBEFORE", (0, 0), (0, -1), 2, BLUE),
                ("LEFTPADDING", (0, 0), (-1, -1), 9),
                ("RIGHTPADDING", (0, 0), (-1, -1), 9),
                ("TOPPADDING", (0, 0), (-1, -1), 7),
                ("BOTTOMPADDING", (0, 0), (-1, -1), 7),
            ]
        )
    )
    return KeepTogether([panel, Spacer(1, 3 * mm)])


def grid(rows: list[list[str]]) -> KeepTogether:
    """A markdown table, with its first row as a header."""
    head = [Paragraph(inline(cell), TH) for cell in rows[0]]
    body = [[Paragraph(inline(cell), TD) for cell in row] for row in rows[1:]]
    table = Table([head, *body], colWidths=columns(rows), repeatRows=1, hAlign="LEFT")
    table.setStyle(
        TableStyle(
            [
                ("BACKGROUND", (0, 0), (-1, 0), BLUE),
                ("ROWBACKGROUNDS", (0, 1), (-1, -1), [colors.white, PAPER]),
                ("LINEBELOW", (0, 0), (-1, -1), 0.3, RULE),
                ("VALIGN", (0, 0), (-1, -1), "TOP"),
                ("LEFTPADDING", (0, 0), (-1, -1), 6),
                ("RIGHTPADDING", (0, 0), (-1, -1), 6),
                ("TOPPADDING", (0, 0), (-1, -1), 4.5),
                ("BOTTOMPADDING", (0, 0), (-1, -1), 4.5),
            ]
        )
    )
    return KeepTogether([table, Spacer(1, 3 * mm)])


def story(parts: list[tuple], kicker: str) -> list:
    """The blocks, laid out: one heading level for the title, two under it."""
    flow: list = []
    for block in parts:
        kind = block[0]
        if kind == "h":
            level, text = block[1], block[2]
            if level == 1:
                flow.append(Paragraph(escaped(kicker), KICKER))
                flow.append(Paragraph(inline(text), TITLE))
                flow.append(Spacer(1, 4 * mm))
            elif level == 2:
                flow.append(Paragraph(inline(text), H2))
                flow.append(rule())
            else:
                flow.append(Paragraph(inline(text), H3))
        elif kind == "p":
            flow.append(Paragraph(inline(block[1]), BODY))
        elif kind == "bullets":
            for item in block[1]:
                # A middle dot rather than a bullet: reportlab draws the
                # bullet through a code the standard fonts leave out of
                # their Unicode map, so a bullet comes back out of the
                # file as `(cid:127)` - fine on the page, but the guide is
                # meant to be read by tools as well as people.
                flow.append(Paragraph("\u00b7  " + inline(item), BULLET))
            flow.append(Spacer(1, 2 * mm))
        elif kind == "code":
            flow.append(code_box(block[1]))
        elif kind == "table":
            flow.append(grid(block[1]))
    return flow


def rule():
    """The thin line a section heading sits under."""
    bar = Table([[""]], colWidths=[CONTENT_W], rowHeights=[1])
    bar.setStyle(
        TableStyle(
            [
                ("LINEBELOW", (0, 0), (-1, -1), 0.5, RULE),
                ("TOPPADDING", (0, 0), (-1, -1), 0),
                ("BOTTOMPADDING", (0, 0), (-1, -1), 0),
            ]
        )
    )
    return bar


class Guide(BaseDocTemplate):
    """A page with the guide's name and its number under the prose."""

    def __init__(self, path: str, kicker: str) -> None:
        super().__init__(
            path,
            pagesize=PAGE,
            leftMargin=MARGIN,
            rightMargin=MARGIN,
            topMargin=MARGIN,
            bottomMargin=FOOT,
            title="Add-ons: the library's effect packs",
            author="Concat",
            subject=kicker,
            creator="scripts/make-addons-pdf.py",
        )
        frame = Frame(
            MARGIN, FOOT, CONTENT_W, PAGE[1] - MARGIN - FOOT, id="guide", showBoundary=0
        )
        self.addPageTemplates([PageTemplate(id="guide", frames=[frame], onPage=self.foot)])
        self.kicker = kicker

    def foot(self, canvas, doc) -> None:
        """A rule, the guide's name, and its number, off the settings' way."""
        canvas.saveState()
        canvas.setStrokeColor(RULE)
        canvas.setLineWidth(0.4)
        canvas.line(MARGIN, FOOT - 2 * mm, PAGE[0] - MARGIN, FOOT - 2 * mm)
        canvas.setFont("Helvetica", 8)
        canvas.setFillColor(MUTED)
        canvas.drawString(MARGIN, FOOT - 6.5 * mm, self.kicker)
        canvas.drawRightString(
            PAGE[0] - MARGIN, FOOT - 6.5 * mm, "page {}".format(canvas.getPageNumber())
        )
        canvas.restoreState()


def build(source: pathlib.Path, out: pathlib.Path) -> int:
    """Writes the PDF. Returns the number of pages, for the caller to say."""
    markdown = source.read_text(encoding="utf-8")
    parts = blocks(markdown)
    kicker = "Concat \u00b7 guide for packs of effects"

    too_wide = [
        line
        for block in parts
        if block[0] == "code"
        for line in block[1].splitlines()
        if pdfmetrics.stringWidth(line, "Courier", 8.6) > CONTENT_W - 18
    ]
    if too_wide:
        print("a code line runs past the page:", file=sys.stderr)
        for line in too_wide:
            print("  " + line, file=sys.stderr)
        return 0

    out.parent.mkdir(parents=True, exist_ok=True)
    doc = Guide(str(out), kicker)
    doc.build(story(parts, kicker))
    return doc.page


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--source", default=str(SOURCE), help="the markdown to draw")
    parser.add_argument("--out", default=str(SHIPPED), help="where to write the PDF")
    args = parser.parse_args()

    pages = build(pathlib.Path(args.source), pathlib.Path(args.out))
    if not pages:
        return 1
    print("{}: {} pages".format(args.out, pages))
    return 0


if __name__ == "__main__":
    sys.exit(main())
