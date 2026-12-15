# SPDX-License-Identifier: AGPL-3.0-or-later
"""Compare a corrected Chinese transcript with SRT/TXT output using character error rate."""
import argparse
from pathlib import Path
import re
import unicodedata


def transcript(path):
    text = path.read_text(encoding="utf-8-sig")
    if path.suffix.lower() != ".srt":
        return text
    lines = []
    for block in re.split(r"\n[ \t]*\n", text.strip()):
        rows = block.splitlines()
        index = next((i for i, row in enumerate(rows) if "-->" in row), None)
        if index is None:
            raise ValueError(f"{path} 字幕时间格式错误")
        lines.extend(rows[index+1:])
    return "".join(lines)


def normalize(text):
    text = unicodedata.normalize("NFKC", text).casefold()
    return "".join(c for c in text if c.isalnum())


def errors(reference, hypothesis):
    """Unit-cost insertions, deletions and substitutions. O(min(m,n)) space."""
    if len(reference) < len(hypothesis):
        reference, hypothesis = hypothesis, reference
    row = list(range(len(hypothesis)+1))
    for i, a in enumerate(reference, 1):
        prev = row
        row = [i]
        for j, b in enumerate(hypothesis, 1):
            row.append(min(prev[j]+1, row[-1]+1, prev[j-1]+(a != b)))
    return row[-1]


def main():
    parser = argparse.ArgumentParser(description="将人工校对稿与同一段音频生成的字幕对比")
    parser.add_argument("reference", type=Path)
    parser.add_argument("outputs", nargs="+", type=Path)
    parser.add_argument("--simplify", action="store_true", help="使用 OpenCC 将繁体转换为简体")
    args = parser.parse_args()
    if args.simplify:
        from opencc import OpenCC
        convert = OpenCC("t2s").convert
    else:
        convert = str
    ref = normalize(convert(transcript(args.reference)))
    if not ref:
        parser.error("人工校对稿不能为空")
    for path in args.outputs:
        count = errors(ref, normalize(convert(transcript(path))))
        print(f"{path.name}    字错率 {count/len(ref):.2%}    编辑距离 {count}    参考字数 {len(ref)}")


if __name__ == "__main__":
    main()
