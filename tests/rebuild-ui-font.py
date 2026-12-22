"""Rebuild the bundled Chinese glyphs offline from the OFL font in THIRD-PARTY.md.

Usage: python tests/rebuild-ui-font.py "NotoSansSC[wght].ttf"
This is only needed when the catalog outgrows the existing font.
The checked-in font was generated with fonttools==4.69.1.
"""
import argparse
import hashlib
from pathlib import Path

from fontTools import subset
from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont

ROOT = Path(__file__).resolve().parents[1]
FONT_SHA256 = "a3041811a78c361b1de50f953c805e0244951c21c5bd412f7232ef0d899af0da"


def glyphs():
    catalog = ROOT / "crates/core/src/strings.tsv"
    chars = set("简体中文年月日")
    for row in catalog.read_text("utf-8").splitlines():
        chars.update(row.split("\t")[2])
    # GB 2312 level one. Five positions at the end of row 55 are unassigned.
    for row in range(0xB0, 0xD8):
        for cell in range(0xA1, 0xFF):
            chars.update(bytes([row, cell]).decode("gb2312", errors="ignore"))
    return {ord(c) for c in chars if ord(c) >= 0x3000}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("--out", type=Path, default=ROOT / "crates/ui/fonts/VoidSC.ttf")
    args = parser.parse_args()
    if hashlib.sha256(args.source.read_bytes()).hexdigest() != FONT_SHA256:
        parser.error("Unexpected Noto Sans SC version. See THIRD-PARTY.md.")
    codes = glyphs()
    with TTFont(args.source, recalcTimestamp=False) as font:
        if missing := codes - set(font.getBestCmap()):
            parser.error(f"Missing characters: {sorted(missing)}")
        options = subset.Options()
        options.layout_features = []
        options.name_IDs = ["*"]
        options.name_languages = [0x409]
        subsetter = subset.Subsetter(options=options)
        subsetter.populate(unicodes=codes)
        subsetter.subset(font)
        instantiateVariableFont(font, {"wght": 450}, inplace=True)
        names = {
            1: "VOID Simplified Chinese",
            2: "Regular",
            3: "VOID SC Regular 1",
            4: "VOID Simplified Chinese Regular",
            6: "VoidSC-Regular",
            16: "VOID Simplified Chinese",
            17: "Regular",
        }
        for record in font["name"].names:
            if record.nameID in names:
                record.string = names[record.nameID].encode(record.getEncoding())
        font.save(args.out)
    print(f"VoidSC: {len(codes)} characters")


if __name__ == "__main__":
    main()
