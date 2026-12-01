#!/usr/bin/env python3
"""Build the single-file ZenFile installer.

Pipeline:
  dist/ZenFile  --(build.rs embed)-->  ZenFileSetup.exe  -->  installer/

HARD RULE: the only build output is dist/ZenFile. Cargo intermediates live in
C:/Users/Administrator/AppData/Local/ZenFile/cargo-target (see .cargo/config.toml).
This script never creates <workspace>/target and refuses to run if it exists.
"""
from __future__ import annotations

import json
import os
import pathlib
import shutil
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
WORKSPACE_TARGET = ROOT / "target"
DIST = ROOT / "dist" / "ZenFile"
CARGO_TARGET = pathlib.Path("C:/Users/Administrator/AppData/Local/ZenFile/cargo-target")

# 版次：三个版次各自产出 installer/ZenFile-<Max|Plus|Mini>-<版本>-setup.exe，
# 互不覆盖，安装后的目录与卸载项也彼此独立。历史参数 full 等价于 max，保留兼容。
EDITION = (sys.argv[1] if len(sys.argv) > 1 else "max").strip().lower()
if EDITION == "full":
    EDITION = "max"
if EDITION not in ("max", "plus", "mini"):
    raise SystemExit(f"build_setup: unknown edition {EDITION!r} (expected max|plus|mini)")
IS_MINI = EDITION == "mini"
LABEL = {"mini": "Mini", "plus": "Plus", "max": "Max"}[EDITION]
# 安装器与 zf-shell 用同一套能力 feature，不能靠猜：写错组合会产出「带外壳
# 却没有插件」这种不存在的版次。
SETUP_FEATURES = {
    "mini": "mini",
    "plus": "plugins",
    "max": "plugins,shell",
}[EDITION]


def fail(msg: str) -> int:
    print(f"ERROR: {msg}", file=sys.stderr)
    return 1


def imported_dlls(exe: pathlib.Path) -> list[str]:
    """PE 导入表里的 DLL 名。不能直接搜原始字节——内嵌 payload 里本身就
    含有 vcruntime140.dll 这个文件名，会误报。"""
    import struct
    b = exe.read_bytes()
    pe = struct.unpack_from("<I", b, 0x3C)[0]
    nsec = struct.unpack_from("<H", b, pe + 6)[0]
    opt = pe + 24
    magic = struct.unpack_from("<H", b, opt)[0]
    dd = opt + (112 if magic == 0x20B else 96)
    imp_rva = struct.unpack_from("<I", b, dd + 8)[0]
    so = opt + struct.unpack_from("<H", b, pe + 20)[0]
    secs = []
    for i in range(nsec):
        o = so + i * 40
        vs, va, rs, ra = struct.unpack_from("<IIII", b, o + 8)
        secs.append((va, vs, ra, rs))

    def off(rva: int) -> int | None:
        for va, vs, ra, rs in secs:
            if va <= rva < va + max(vs, rs):
                return ra + (rva - va)
        return None

    o = off(imp_rva)
    out = []
    while o is not None:
        d = b[o:o + 20]
        if len(d) < 20 or d == b"\0" * 20:
            break
        no = off(struct.unpack_from("<I", d, 12)[0])
        if no is None:
            break
        out.append(b[no:b.index(b"\0", no)].decode("ascii", "replace"))
        o += 20
    return out


def main() -> int:
    if WORKSPACE_TARGET.exists():
        return fail(f"forbidden build directory exists: {WORKSPACE_TARGET}")
    if not (DIST / "ZenFile.exe").is_file():
        return fail("dist/ZenFile is not assembled; run tools/build_dist.py release first")

    manifest = json.loads((DIST / "manifest.json").read_text(encoding="utf-8"))
    print(f"payload : {manifest['total_files']} listed files / "
          f"{manifest['total_bytes'] / 1048576:.2f} MiB")

    version = str(manifest.get("version") or "0.0.0")
    out = ROOT / "installer" / f"ZenFile-{LABEL}-{version}-setup.exe"

    # 闸门：登错版次的 dist 不许打包，否则会把完整版 payload 塞进精简安装器。
    listed = str(manifest.get("edition", "max")).strip().lower()
    if listed == "full":
        listed = "max"
    if listed != EDITION:
        return fail(f"dist/ZenFile holds the {listed!r} edition; "
                    f"rebuild it with tools/build_dist.py release {EDITION}")

    print(f"cargo   : building zf-setup --release (edition={EDITION}) ...")
    # 安装器是单文件、旁边没有任何 DLL。MSVC 默认动态链接 CRT，干净的
    # Win11（没装 VC++ 运行库）双击就报「丢失 VCRUNTIME140.dll」起不来。
    # 与 hook DLL 同样处理：静态链接 CRT，做到零外部依赖。
    env = os.environ.copy()
    env["RUSTFLAGS"] = "-C target-feature=+crt-static"
    cmd = ["cargo", "build", "-p", "zf-setup", "--release",
           "--no-default-features", "--features", SETUP_FEATURES]
    r = subprocess.run(
        cmd,
        cwd=ROOT, text=True, env=env,
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
    )
    if r.returncode != 0:
        print(r.stdout[-4000:], file=sys.stderr)
        return fail("cargo build failed")

    src = CARGO_TARGET / "release" / "ZenFileSetup.exe"
    if not src.is_file():
        return fail(f"missing compiled binary: {src}")

    # 硬闸门：安装器不许再依赖任何 VC 运行库 DLL。
    bad = [d for d in imported_dlls(src)
           if d.lower().startswith(("vcruntime", "msvcp"))]
    if bad:
        return fail(f"installer imports {bad} - crt-static did not take effect")

    out.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(src, out)
    size = out.stat().st_size
    print(f"setup   : {out}")
    print(f"size    : {size / 1048576:.2f} MiB (single file, payload embedded)")

    if WORKSPACE_TARGET.exists():
        return fail("a target/ directory appeared inside the workspace")
    return 0


if __name__ == "__main__":
    sys.exit(main())
