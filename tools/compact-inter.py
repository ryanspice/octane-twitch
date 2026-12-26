"""Reproduce the packaged default face from Octane's original Inter variable font.

python -m pip install fonttools==4.68.0
python tools/compact-inter.py [path/to/InterVariable.ttf]

Without an argument read the original font from the local 0.4.0 commit.
Normal TV builds use the checked-in face and do not require fontTools.
"""
import io
import subprocess
import sys
from pathlib import Path

from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import OverlapMode, instantiateVariableFont

ROOT = Path(__file__).resolve().parents[1]
FONT = "crates/ot-app/pkg/inter.ttf"


def compact(source):
    original = TTFont(io.BytesIO(source), recalcTimestamp=False)
    # SDL_ttf always opens the default instance and applies bold via
    # TTF_SetFontStyle. Changing overlap flags changes FreeType antialiasing.
    axes = {axis.axisTag: axis.defaultValue for axis in original["fvar"].axes}
    static = instantiateVariableFont(original, axes, inplace=False, overlap=OverlapMode.KEEP_AND_DONT_SET_FLAGS)
    # The app addresses characters through cmap, never by PostScript name.
    # Format 3 keeps the underline and fixed-pitch metrics without a name list.
    static["post"].formatType = 3.0
    static.recalcTimestamp = False
    output = io.BytesIO()
    static.save(output)
    result = TTFont(io.BytesIO(output.getvalue()))
    # Glyph names are now synthesized on load. Compare by glyph ID, including
    # outlines, composite references, hinting and normalized character maps.
    def cmap_ids(font):
        return {cp: font.getGlyphID(name) for cp, name in font.getBestCmap().items()}

    if cmap_ids(original) != cmap_ids(result) or len(original.getGlyphOrder()) != len(result.getGlyphOrder()):
        raise ValueError("glyph coverage changed")
    for table in ("glyf", "loca", "hmtx", "hhea", "maxp", "OS/2", "cmap"):
        if original.reader[table] != result.reader[table]:
            raise ValueError(f"{table} changed")
    return output.getvalue()


if __name__ == "__main__":
    src = Path(sys.argv[1]).read_bytes() if len(sys.argv) > 1 else subprocess.check_output(
        ["git", "show", "e0f2986ac12333be86cd9a5c54524799ec7c6bd0:" + FONT], cwd=ROOT)
    data = compact(src)
    (ROOT / FONT).write_bytes(data)
    print(f"Inter default face, {len(src):,} to {len(data):,} bytes")
