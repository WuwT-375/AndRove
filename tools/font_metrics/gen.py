#!/usr/bin/env python3
"""Generate Rove's committed text-metrics table from a Roblox client's fonts.

    python tools/font_metrics/gen.py FONTS_DIR [--out PATH] [--fixture PATH]

FONTS_DIR is a Roblox client's content/fonts directory (with families/*.json).
Needs fontTools and uharfbuzz. Only derived numbers are written (advance
widths, pair kerning, line metrics): never font data, so no font file ever
enters the repository.

How a real 0.751 client measures text (read on a real 0.751 client, 23 Dec
2026, tests/fixtures/real-client/text-metrics-0751.txt): a face is scaled to
ppem = (TextSize + 1) * unitsPerEm / H, where H = hhea ascender - descender +
lineGap, so one glyph is advance * (TextSize + 1) / H pixels. That is why this
table stores advances and kerning in font units next to H, and never upm.

Faces whose files are not in the client's content (GothamSSm is a cloud font)
are synthesised from the real client's own measurements in the fixture: the
per-character widths at TextSize 100 (C| lines) become advances with
H = 101 * 100, so they read back exactly at 100 and scale like real faces.

Layout (little endian, zlib-compressed), read by
rust-client/src/engine_services/font_metrics.rs:
    b"RFM2", u16 face count, u16 key count, u16 kerning-set size K,
    K x u32 kerning-set codepoints,
    per key: u8 length, family file stem, u16 weight, u16 face index,
             u8 flags (1 = legacy 1.5 x scale),
    per face: u16 H, u16 .notdef advance, u16 range count,
              per range: u32 first codepoint, u16 n, n x u16 advance,
              K x u8 left kerning class, K x u8 right kerning class (0 = none),
              u16 row count, per row: u8 left class, u8 n,
              n x (u8 right class, i16 kerning)
"""

import argparse
import json
import os
import struct
import sys
import unicodedata
import zlib

from fontTools.ttLib import TTFont
import uharfbuzz as hb

# Codepoints whose advances are stored, when the face has them: Latin,
# combining marks, Greek, Cyrillic, general punctuation, currency, letterlike,
# arrows, math, technical, box drawing, shapes, symbols, dingbats, ligatures.
ADVANCE_RANGES = [
    (0x20, 0x7E), (0xA0, 0x24F), (0x300, 0x36F), (0x370, 0x3FF), (0x400, 0x4FF),
    (0x1E00, 0x1EFF), (0x2000, 0x206F), (0x20A0, 0x20BF), (0x2100, 0x215F),
    (0x2190, 0x21FF), (0x2200, 0x22FF), (0x2300, 0x23FF), (0x2460, 0x24FF),
    (0x2500, 0x25FF), (0x2600, 0x26FF), (0x2700, 0x27BF), (0xFB00, 0xFB06),
]

# Pairs among these carry kerning (GPOS pair adjustments and ligature deltas).
# Printable ASCII and the typographic punctuation scripts type most; accented
# letters measure without kerning (a sub-pixel difference at common sizes).
KERN_SET = sorted(
    set(range(0x20, 0x7F))
    | {0xA0, 0xAB, 0xBB, 0x2013, 0x2014, 0x2018, 0x2019, 0x201A, 0x201C, 0x201D,
       0x201E, 0x2022, 0x2026, 0x2039, 0x203A}
)

# Enum.Font.Arial reads Arial.json, which a 0.751 client resolves to the Arimo
# files: its widths equal Enum.Font.Arimo's everywhere in the fixture.
ALIASES = {"Arial": "Arimo"}

# Enum.Font.Legacy (LegacyArial.json) measures as Arimo at 1.5 x TextSize with
# lines 1.5 x TextSize tall: its C| widths at 100 are Arimo's at 150, and
# "Hello World 123" at 20 reads 191x30.
LEGACY_SCALED = {"LegacyArial"}

# Enum.Font name -> (family stem, weight), for synthesised faces.
SYNTH = {
    "Gotham": ("GothamSSm", 400),
    "GothamMedium": ("GothamSSm", 500),
    "GothamBold": ("GothamSSm", 700),
    "GothamBlack": ("GothamSSm", 900),
}


def line_height_units(font):
    h = font["hhea"]
    return h.ascent - h.descent + h.lineGap


def real_face(path):
    font = TTFont(path)
    cmap = font.getBestCmap()
    hmtx = font["hmtx"].metrics
    order = font.getGlyphOrder()
    advances = {}
    for lo, hi in ADVANCE_RANGES:
        for cp in range(lo, hi + 1):
            glyph = cmap.get(cp)
            if glyph is not None and glyph != order[0]:
                advances[cp] = hmtx[glyph][0]
    notdef = hmtx[order[0]][0]
    hbfont = hb.Font(hb.Face(hb.Blob.from_file_path(path)))

    def shaped(text):
        buf = hb.Buffer()
        buf.add_str(text)
        buf.guess_segment_properties()
        hb.shape(hbfont, buf, {})
        return sum(p.x_advance for p in buf.glyph_positions)

    chars = [cp for cp in KERN_SET if cp in advances]
    single = {cp: shaped(chr(cp)) for cp in chars}
    kern = {}
    for a in chars:
        for b in chars:
            delta = shaped(chr(a) + chr(b)) - single[a] - single[b]
            if delta:
                kern[(a, b)] = delta
    return line_height_units(font), notdef, advances, kern


def parse_fixture(path):
    widths, pairs = {}, {}
    with open(path, encoding="utf-8") as f:
        for line in f:
            parts = line.rstrip("\n").split("|")
            if parts[0] == "C" and len(parts) == 3:
                widths[parts[1]] = [int(v) for v in parts[2].split(",")]
            elif parts[0] == "P" and len(parts) == 3:
                pairs[parts[1]] = dict(item.rsplit("=", 1) for item in parts[2].split(";"))
    return widths, pairs


def synth_face(widths, pairs):
    """A face built from a real client's widths at TextSize 100.

    Advances are the C| widths (exact at 100, within half a pixel there).
    Kerning: the measured two-character pairs (P| lines) get their measured
    delta; every other pair gets the face's mean kerning, the gap between the
    real whole-string widths at 100 and the sum of their characters' widths,
    spread over their character pairs (GothamSSm kerns tightly: "The quick
    brown fox jumps over the lazy dog" reads 1850 at 100, its characters sum
    to 1861).
    """
    h = 101 * 100
    advances = {cp: widths[cp - 0x20] * 100 for cp in range(0x20, 0x7F)}
    # Accented Latin-1 letters take their base letter's width.
    for cp in range(0xC0, 0x100):
        base = unicodedata.normalize("NFD", chr(cp))[0]
        if base != chr(cp) and 0x20 <= ord(base) < 0x7F:
            advances[cp] = advances[ord(base)]
    advances[0xA0] = advances[0x20]
    explicit = {}
    gap = pair_count = 0
    for text, width in pairs.items():
        sum_chars = sum(widths[ord(c) - 0x20] for c in text)
        if len(text) == 2:
            explicit[(ord(text[0]), ord(text[1]))] = (int(width) - sum_chars) * 100
        elif len(set(text)) > 2:
            gap += int(width) - sum_chars
            pair_count += len(text) - 1
    mean = round(gap * 100 / pair_count)
    kern = {}
    for a in KERN_SET:
        for b in KERN_SET:
            if a in advances and b in advances:
                delta = explicit.get((a, b), mean)
                if delta:
                    kern[(a, b)] = delta
    return h, advances[0x20], advances, kern


def kerning_classes(kern):
    index = {cp: i for i, cp in enumerate(KERN_SET)}
    rows, cols = {}, {}
    for (a, b), v in kern.items():
        rows.setdefault(a, {})[b] = v
        cols.setdefault(b, {})[a] = v
    left, right = [0] * len(KERN_SET), [0] * len(KERN_SET)
    lsig, rsig = {}, {}
    for a, row in sorted(rows.items()):
        key = tuple(sorted(row.items()))
        left[index[a]] = lsig.setdefault(key, len(lsig) + 1)
    for b, col in sorted(cols.items()):
        key = tuple(sorted(col.items()))
        right[index[b]] = rsig.setdefault(key, len(rsig) + 1)
    if len(lsig) > 255 or len(rsig) > 255:
        raise SystemExit("too many kerning classes")
    cells = {}
    for (a, b), v in kern.items():
        cells[(left[index[a]], right[index[b]])] = v
    return left, right, sorted(cells.items())


def encode_face(h, notdef, advances, kern):
    out = bytearray(struct.pack("<HH", h, notdef))
    ranges, run = [], []
    for cp in sorted(advances):
        if run and cp == run[-1] + 1:
            run.append(cp)
        else:
            if run:
                ranges.append(run)
            run = [cp]
    if run:
        ranges.append(run)
    out += struct.pack("<H", len(ranges))
    for run in ranges:
        out += struct.pack("<IH", run[0], len(run))
        for cp in run:
            out += struct.pack("<H", advances[cp])
    left, right, cells = kerning_classes(kern)
    out += bytes(left) + bytes(right)
    rows = {}
    for (l, r), v in cells:
        rows.setdefault(l, []).append((r, v))
    out += struct.pack("<H", len(rows))
    for l, row in sorted(rows.items()):
        out += struct.pack("<BB", l, len(row))
        for r, v in row:
            out += struct.pack("<Bh", r, v)
    return out


def local_faces(fonts):
    """(family stem, weight, file) for every upright face installed locally."""
    faces = {}
    fam_dir = os.path.join(fonts, "families")
    stems = sorted(f[:-5] for f in os.listdir(fam_dir) if f.endswith(".json"))
    for stem in stems + sorted(ALIASES):
        source = ALIASES.get(stem, stem)
        path = os.path.join(fam_dir, source + ".json")
        if not os.path.exists(path):
            continue
        with open(path, encoding="utf-8") as f:
            family = json.load(f)
        for face in family["faces"]:
            asset = face["assetId"]
            if face["style"] != "normal" or not asset.startswith("rbxasset://fonts/"):
                continue
            file = os.path.join(fonts, asset[len("rbxasset://fonts/"):])
            if os.path.exists(file):
                faces[(stem, face["weight"])] = file
    return faces


def main():
    here = os.path.dirname(os.path.abspath(__file__))
    root = os.path.normpath(os.path.join(here, "..", ".."))
    parser = argparse.ArgumentParser()
    parser.add_argument("fonts")
    parser.add_argument("--out", default=os.path.join(root, "rust-client/src/engine_services/font_metrics.bin"))
    parser.add_argument("--fixture", default=os.path.join(root, "tests/fixtures/real-client/text-metrics-0751.txt"))
    args = parser.parse_args()
    widths, pairs = parse_fixture(args.fixture)
    files, faces, keys = {}, [], []
    for (stem, weight), file in sorted(local_faces(args.fonts).items()):
        if file not in files:
            files[file] = len(faces)
            faces.append(encode_face(*real_face(file)))
        keys.append((stem, weight, files[file]))
    for name, (stem, weight) in SYNTH.items():
        keys.append((stem, weight, len(faces)))
        faces.append(encode_face(*synth_face(widths[name], pairs[name])))
    raw = bytearray(b"RFM2")
    raw += struct.pack("<HHH", len(faces), len(keys), len(KERN_SET))
    for cp in KERN_SET:
        raw += struct.pack("<I", cp)
    for stem, weight, index in keys:
        name = stem.encode()
        flags = 1 if stem in LEGACY_SCALED else 0
        raw += struct.pack("<B", len(name)) + name + struct.pack("<HHB", weight, index, flags)
    for face in faces:
        raw += face
    out = zlib.compress(bytes(raw), 9)
    with open(args.out, "wb") as f:
        f.write(out)
    print(f"{len(faces)} faces, {len(keys)} keys, {len(raw)} bytes, {len(out)} compressed -> {args.out}", file=sys.stderr)


if __name__ == "__main__":
    main()
