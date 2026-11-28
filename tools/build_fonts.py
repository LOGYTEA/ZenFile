"""Build the runtime font subsets shipped in assets/fonts.

The stock Microsoft YaHei TTC is 19 MiB; loading it whole into egui keeps the
entire file resident for the lifetime of the process. This script emits three
small TTFs covering exactly the glyphs the shell can display:

  ZenSans-CJK.ttf  - Microsoft YaHei, GB2312 CJK + UI text + ASCII
  ZenSans-Latin.ttf- Microsoft YaHei, ASCII/Latin + punctuation
  ZenIcons.ttf     - Segoe MDL2 Assets, only the PUA glyphs referenced by the UI

Both text faces come from the SAME source (Microsoft YaHei). Mixing Segoe UI
Latin with YaHei CJK made a single label look like two typefaces, because the
two fonts draw the same codepoint with different proportions (e.g. "1" is 15
points in Segoe, 11 in YaHei). One family = one voice.

Re-run whenever new UI strings or icon codepoints are introduced.
"""

from __future__ import annotations

import pathlib
import re
import sys

from fontTools import subset
from fontTools.ttLib import TTFont

ROOT = pathlib.Path(__file__).resolve().parents[1]
OUT = ROOT / "assets" / "fonts"
WINDIR = pathlib.Path("C:/Windows/Fonts")

SOURCES = {
    "ZenSans-CJK.ttf": (WINDIR / "msyh.ttc", 0),
    # Same family as the CJK face: one typeface for every text run.
    "ZenSans-Latin.ttf": (WINDIR / "msyh.ttc", 0),
    "ZenIcons.ttf": (WINDIR / "segmdl2.ttf", 0),
}

EXTRA_SYMBOLS = (
    # √ 取代 ✓：微软雅黑（两套子集共同的来源）没有 U+2713，勾选会回退到别的字体。
    "√✔✕✖…⋯·•●○■□◆◇★☆↑↓←→‹›«»⌃⌄⏷⏶"
    "—−–"  # 破折号、减号：界面文案与滑块负值都用得到
    "℃№§±°×÷￥€£¢¥µ¶†‡"
    "《》「」『』【】（）〔〕、。！？，；：""''"
    "＋－／＼｜～＿＝＜＞％＃＆＊＠"
    "─│┌┐└┘├┤┬┴┼"
)


def ui_characters() -> set[str]:
    chars: set[str] = set()
    for path in (ROOT / "crates").rglob("*.rs"):
        chars.update(path.read_text(encoding="utf-8", errors="ignore"))
    for path in (ROOT / "src").rglob("*.rs"):
        chars.update(path.read_text(encoding="utf-8", errors="ignore"))
    for path in (ROOT / "assets" / "themes").glob("*.json"):
        chars.update(path.read_text(encoding="utf-8", errors="ignore"))
    return {c for c in chars if ord(c) > 127 and not c.isspace()}


def gb2312() -> set[str]:
    out: set[str] = set()
    for hi in range(0xB0, 0xF8):
        for lo in range(0xA1, 0xFF):
            try:
                out.add(bytes([hi, lo]).decode("gb2312"))
            except UnicodeDecodeError:
                pass
    return out


def icon_codepoints() -> set[int]:
    pts: set[int] = set()
    for path in list((ROOT / "crates").rglob("*.rs")) + list((ROOT / "src").rglob("*.rs")):
        text = path.read_text(encoding="utf-8", errors="ignore")
        for m in re.finditer(r"\\u\{([EeFf][0-9A-Fa-f]{3})\}", text):
            pts.add(int(m.group(1), 16))
    # ASCII glyphs used by the icon font fallback.
    pts.update(range(0x20, 0x7F))
    return pts


def build(name: str, unicodes: set[int]) -> None:
    src, index = SOURCES[name]
    if not src.exists():
        print(f"skip {name}: {src} missing")
        return
    font = TTFont(str(src), fontNumber=index)
    opts = subset.Options()
    opts.hinting = False
    opts.notdef_outline = True
    opts.recalc_bounds = True
    opts.layout_features = ["*"]
    opts.name_IDs = ["*"]
    opts.name_legacy = True
    s = subset.Subsetter(options=opts)
    s.populate(unicodes=sorted(unicodes))
    s.subset(font)
    OUT.mkdir(parents=True, exist_ok=True)
    dest = OUT / name
    font.save(str(dest))
    print(f"{name:20s} {len(unicodes):6d} glyphs  {dest.stat().st_size / 1024:8.1f} KiB")


def main() -> int:
    cjk = {ord(c) for c in set("".join(sorted(gb2312()))) | set(EXTRA_SYMBOLS) | ui_characters()}
    cjk.update(range(0x20, 0x7F))
    latin = set(range(0x20, 0x7F)) | {ord(c) for c in EXTRA_SYMBOLS}
    icons = icon_codepoints()
    build("ZenSans-CJK.ttf", cjk)
    build("ZenSans-Latin.ttf", latin)
    build("ZenIcons.ttf", icons)
    return 0


if __name__ == "__main__":
    sys.exit(main())
