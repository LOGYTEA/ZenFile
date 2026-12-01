"""Assemble the shippable install tree in dist/ZenFile.

The executable is intentionally small: filesystem effects, media decoding and
the plugin host live in three DLLs, and all artwork/theme/font resources are
loose files so they can be replaced or patched independently.
"""

from __future__ import annotations

import hashlib
import json
import os
import pathlib
import re
import shutil
import sys
import time

ROOT = pathlib.Path(__file__).resolve().parents[1]
PROFILE = sys.argv[1] if len(sys.argv) > 1 else "release"


def workspace_version() -> str:
    """单一版本源：Cargo.toml 的 [workspace.package] version。

    清单里的 version 曾被写死成字面量，改了 Cargo.toml 之后会静默不同步，
    安装器文件名、卸载项的 DisplayVersion 与程序内「关于」页随之打架。
    """
    text = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    m = re.search(r'(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"', text)
    if m is None:
        raise SystemExit("build_dist: [workspace.package] version is missing from Cargo.toml")
    return m.group(1)


VERSION = workspace_version()

# 发行版次：三个版次是能力阶梯 mini ⊂ plus ⊂ max。
#   mini → 只有资源管理器：不带 zenfile_plugins.dll，也不带注入钩子
#   plus → 资源管理器 + 插件：带 zenfile_plugins.dll 与钩子，但没有外壳层
#   max  → plus + 外壳层（任务栏 / 桌面 / 托盘 / 登录 Shell 接管），**默认**
#
# 版次由两个 Cargo feature 组合决定，脚本只负责校验「target 目录里那份
# zenfile_shell.dll 确实是这次要发的版次」，不自己猜。
EDITION = (sys.argv[2] if len(sys.argv) > 2 else "max").strip().lower()
if EDITION == "full":
    EDITION = "max"
if EDITION not in ("max", "plus", "mini"):
    raise SystemExit(f"build_dist: unknown edition {EDITION!r} (expected max|plus|mini)")
IS_MINI = EDITION == "mini"
HAS_PLUGINS = EDITION in ("plus", "max")
HAS_SHELL = EDITION == "max"

# 各版次对应的 cargo 构建命令：错误提示与自检文案共用，避免两处写法漂移。
CARGO_CMD = {
    "mini": "cargo build -p zf-shell --release --no-default-features --features mini",
    "plus": "cargo build -p zf-shell --release --no-default-features --features plugins",
    "max": "cargo build --workspace --release",
}

# ---------------------------------------------------------------------------
# HARD RULE (user directive, reasserted 2026-11-12): the directory
#   <workspace>/target  MUST NEVER EXIST.
# Cargo's intermediate artefacts are NOT a shippable build; they live OUTSIDE
# the workspace at the absolute path written in .cargo/config.toml. That file
# is the single source of truth - never hard-code a second path here.
# ---------------------------------------------------------------------------
if (ROOT / "target").exists():
    raise SystemExit(
        "build_dist: FORBIDDEN directory <workspace>/target exists -- "
        "delete it immediately; the ONLY build directory is "
        + str(ROOT / "dist" / "ZenFile")
    )
_cfg = (ROOT / ".cargo" / "config.toml").read_text(encoding="utf-8")
_m = re.search(r'^\s*target-dir\s*=\s*"([^"]+)"', _cfg, re.M)
if not _m:
    raise SystemExit("build_dist: no absolute target-dir in .cargo/config.toml")
_target_dir = pathlib.Path(_m.group(1))
if not _target_dir.is_absolute():
    raise SystemExit("build_dist: target-dir must be an ABSOLUTE path (no relative target/)")
try:
    _target_dir.resolve().relative_to(ROOT.resolve())
except ValueError:
    pass
else:
    raise SystemExit("build_dist: target-dir points INSIDE the workspace -- forbidden")
BUILD = _target_dir / PROFILE

# ---------------------------------------------------------------------------
# HARD RULE (user directive 2026-11-10; path corrected 2026-12-01 to the D:
# workspace): the ONLY permitted shippable output is
#   <workspace>\dist\ZenFile      (i.e. D:\project\ZenFile\dist\ZenFile)
# Building or copying a release tree into the workspace root (or anywhere else)
# is FORBIDDEN. Do not add a second output path, do not introduce an env/CLI
# override for DIST.
#
# DESIGNATED is DERIVED from ROOT instead of hard-coded: a literal path once
# drifted from the tree actually being built (a C: desktop copy coexisted with
# this D: workspace) and the script happily wrote the release into the copy the
# user never looked at. Deriving it makes that class of bug impossible.
# ---------------------------------------------------------------------------
DESIGNATED = ROOT / "dist" / "ZenFile"
DIST = DESIGNATED
# 派生之后二者必然一致；保留断言是为了拦住「有人又把 DESIGNATED 改回硬编码
# 的另一棵树」。
if ROOT.resolve() != DESIGNATED.parent.parent.resolve():
    raise SystemExit(
        f"build_dist: DESIGNATED {DESIGNATED} is not inside the workspace {ROOT}"
    )
# Refuse to proceed if a stray build tree was dumped into the workspace root.
ROOT_BUILD_FILES = (
    "ZenFile.exe", "zenfile_core.dll", "zenfile_media.dll",
    "zenfile_plugins.dll", "manifest.json",
)
stray = [n for n in ROOT_BUILD_FILES if (ROOT / n).is_file()]
if stray:
    raise SystemExit(
        "build_dist: FORBIDDEN build artefacts at workspace root: "
        + ", ".join(stray)
        + f" -- delete them; the only build directory is {DESIGNATED}"
    )

# max / plus 随包的 7 个二进制。
BINARIES_FULL = [
    "ZenFile.exe",
    "zenfile_shell.dll",
    "zenfile_core.dll",
    "zenfile_media.dll",
    "zenfile_plugins.dll",
    "zenfile_hook64.dll",
    "zenfile_hook32.dll",
]

# mini 版：插件宿主（zenfile_plugins.dll）与它用的注入钩子（zenfile_hook*.dll）
# 一律不发 -- 插件宿主装不进一个没有插件功能的发行版。
BINARIES_MINI = [
    "ZenFile.exe",
    "zenfile_shell.dll",
    "zenfile_core.dll",
    "zenfile_media.dll",
]

BINARIES = BINARIES_MINI if IS_MINI else BINARIES_FULL
PRODUCT = {"mini": "ZenFile Mini", "plus": "ZenFile Plus", "max": "ZenFile"}[EDITION]

# VC++ 2015-2022 运行库：所有二进制都动态依赖它们，而干净系统未必预装。
# 随 dist 一起发，装到程序目录即可零外部依赖启动（不改 CRT 语义，对注入
# 到第三方进程的 hook DLL 最安全）。
VC_RUNTIME_DLLS = ["vcruntime140.dll", "vcruntime140_1.dll", "msvcp140.dll"]

# layout-preview 不随包发：window.png 与 palette-icons.rgb 都由 shell 用
# include_bytes! 编进 DLL（见 ui/layout_editor.rs），散装副本没人读。
ASSET_DIRS = ["fonts", "fluent-color", "fluent-mono", "filetypes", "themes"]

DEFAULTS = {
    "shell": {
        "dark": True,
        "navigation_pane": True,
        "preview_pane": True,
        "view_mode": "Details",
        "sort": "Name",
        "descending": False,
    },
    "limits": {
        "max_directory_entries": 20000,
        "icon_texture_budget_bytes": 1572864,
        "preview_budget_bytes": 8388608,
        "plugin_memory_quota_bytes": 67108864,
        "operation_concurrency": 4,
        "media_dll_idle_timeout_seconds": 45,
        "enumeration_batch_items": 100,
        "enumeration_batch_ms": 16,
    },
    "components": (
        {
            "core": "zenfile_core.dll",
            "media": "zenfile_media.dll",
            "plugins": "zenfile_plugins.dll",
        }
        if HAS_PLUGINS
        else {
            "core": "zenfile_core.dll",
            "media": "zenfile_media.dll",
        }
    ),
}

FONT_NOTICE = """Font resources in assets/fonts are generated LOCALLY from the Microsoft
fonts installed on this machine by tools/build_fonts.py (GB2312 + UI subset).

They are a build artefact for this installation only. Microsoft font files and
derivative subsets are NOT redistributable. Do not include assets/fonts in a
public installer or third-party distribution. If the directory is absent,
ZenFile loads the licensed system fonts directly at startup (larger resident
size, identical behaviour).
"""

THIRD_PARTY = """ZenFile third-party components
==============================

Fluent UI System Icons (Color variant) - MIT
  Copyright (c) 2020 Microsoft Corporation
  Full text: licenses/FLUENT-ICONS-LICENSE.txt
  Source:    https://github.com/microsoft/fluentui-system-icons

Rust crates used by this build are listed in Cargo.lock. Their licenses are
MIT / Apache-2.0 / Zlib / OFL as declared by each crate. This distribution
contains no statically embedded font data from those crates.
"""


def sha256(path: pathlib.Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def ensure_hook_dlls() -> None:
    """The two bitness-specific hook DLLs are staged by tools/build_hooks.py.

    Run it automatically when either is missing so a normal
    `cargo build --workspace --release` + `build_dist.py release` never ships
    a takeover switch with no actual injection payload behind it.
    """
    names = ("zenfile_hook64.dll", "zenfile_hook32.dll")
    if all((BUILD / n).exists() for n in names):
        return
    import subprocess
    print("build_dist: staging 32/64-bit hook DLLs ...")
    subprocess.run([sys.executable, str(ROOT / "tools" / "build_hooks.py"), PROFILE],
                   check=True, cwd=str(ROOT))
    missing = [n for n in names if not (BUILD / n).exists()]
    if missing:
        raise SystemExit("build_dist: hook DLLs still missing: " + ", ".join(missing))


def find_vc_runtime() -> dict[str, pathlib.Path]:
    """定位 VS 2022 的 x64 VC++ 运行库；找不到就回退系统 System32。

    优先用 redist 目录（干净的原始文件），System32 里可能被系统更新打了
    补丁但仍可运行；两者都缺时由调用方报错，绝不静默发出缺依赖的包。
    """
    found: dict[str, pathlib.Path] = {}
    roots = []
    pf = [os.environ.get("ProgramFiles", r"C:\Program Files"),
          os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)")]
    for base in pf:
        if not base:
            continue
        redist = pathlib.Path(base) / "Microsoft Visual Studio" / "2022"
        if redist.is_dir():
            roots += sorted(redist.glob("*/VC/Redist/MSVC/*/x64/Microsoft.VC*.CRT"))
    sys32 = pathlib.Path(os.environ.get("SystemRoot", r"C:\Windows")) / "System32"
    for name in VC_RUNTIME_DLLS:
        for cand in [d / name for d in roots] + [sys32 / name]:
            if cand.is_file():
                found[name] = cand
                break
    return found


def main() -> int:
    # mini 版不装钩子 DLL，也就没有需要预热的注入载荷。
    if HAS_PLUGINS:
        ensure_hook_dlls()
    missing = [b for b in BINARIES if not (BUILD / b).exists()]
    if missing:
        print("missing build artefacts:", ", ".join(missing))
        print(f"run: {CARGO_CMD[EDITION]}  (profile={PROFILE})")
        return 1

    # 版次自检：feature 会改变 zenfile_shell.dll 的内容，而 target 目录里只留
    # 最后一次编译的产物。三个版次交错发版时很容易把上一版的外壳当成这次要发
    # 的拷进 dist——体积会凭空差几 MiB，而且没有任何报错。
    #
    # 用两个无法被优化掉的字面量判定能力：
    #   zenfile_plugins.dll  → 带插件（plus / max）
    #   --taskbar            → 带外壳层（max）
    shell_bytes = (BUILD / "zenfile_shell.dll").read_bytes()
    carries_plugins = b"zenfile_plugins.dll" in shell_bytes
    carries_shell = b"--taskbar" in shell_bytes
    if (carries_plugins, carries_shell) != (HAS_PLUGINS, HAS_SHELL):
        found = {(False, False): "mini", (True, False): "plus", (True, True): "max"}.get(
            (carries_plugins, carries_shell), "an inconsistent build")
        print(f"build_dist: zenfile_shell.dll in the target dir is the {found} edition, not {EDITION}")
        print(f"            run: {CARGO_CMD[EDITION]}")
        return 1

    # Explorer / indexer occasionally keeps a handle on the directory itself.
    # Whole-tree deletion then fails even though every file is writable, so fall
    # back to in-place overwriting instead of aborting the whole build.
    if DIST.exists():
        try:
            shutil.rmtree(DIST)
        except OSError as exc:
            print(f"dist: directory busy ({exc}); overwriting files in place")
    DIST.mkdir(parents=True, exist_ok=True)

    # 两个版次交错发版时，上一版多出来的二进制必须清掉：dist 目录被占用时
    # 整树删除会失败并退化成原地覆盖，这里是唯一保证「mini 的 dist 里绝不
    # 残留 zenfile_plugins.dll」的地方。
    keep = set(BINARIES) | set(VC_RUNTIME_DLLS)
    for stale in sorted(DIST.iterdir()):
        if not stale.is_file() or stale.suffix.lower() not in (".exe", ".dll"):
            continue
        if stale.name in keep:
            continue
        try:
            stale.unlink()
            print(f"dist: dropped stale {stale.name} ({EDITION} edition)")
        except PermissionError:
            # 被其它进程映射（例如正在运行的 ZenFile 或资源管理器里的钩子）
            # 时无法 unlink：挪到 cargo target 目录旁，变相移出 dist。
            parked = BUILD / (stale.name + ".stale." + str(int(time.time() * 1000)))
            try:
                os.replace(stale, parked)
                print(f"dist: parked mapped {stale.name} outside dist ({EDITION} edition)")
            except OSError as exc:
                raise SystemExit(f"build_dist: cannot remove stale {stale.name}: {exc}")
        except OSError as exc:
            raise SystemExit(f"build_dist: cannot remove stale {stale.name}: {exc}")

    for name in BINARIES:
        src, dst = BUILD / name, DIST / name
        # 全局钩子 DLL 会被注入到第三方进程并长期映射，Windows 拒绝覆写，
        # 即使内容完全相同。先按字节比对，一致就完全不碰这个文件。
        if dst.exists() and src.read_bytes() == dst.read_bytes():
            continue
        try:
            shutil.copy2(src, dst)
        except PermissionError:
            # 内容确实变了但仍被映射：把旧目录项挪出 dist 再写入新文件。
            # 唯一文件名避免覆盖同名 .stale（受管运行时的安全删除钩子会
            # 拦截 unlink，曾导致整轮发版在最后一个 DLL 上中断）。
            stale = BUILD / (name + ".stale." + str(int(time.time() * 1000)))
            try:
                os.replace(dst, stale)
                shutil.copy2(src, dst)
                print(f"dist: replaced mapped {name} (old copy staged outside dist)")
            except OSError as exc:
                print(f"dist: WARNING could not replace mapped {name}: {exc}")

    # VC++ 运行库随包发出：装到程序目录后，一台从未装过 VC++ 的干净系统
    # 也能直接启动（不改 CRT 语义）。
    vc = find_vc_runtime()
    vc_missing = [n for n in VC_RUNTIME_DLLS if n not in vc]
    if vc_missing:
        raise SystemExit(
            "build_dist: VC++ 运行库缺失，无法打包: " + ", ".join(vc_missing)
            + "（安装 VS 2022 C++ 生成工具或 VC redist 后重试）")
    for name in VC_RUNTIME_DLLS:
        src, dst = vc[name], DIST / name
        if dst.exists() and src.read_bytes() == dst.read_bytes():
            continue
        shutil.copy2(src, dst)

    for sub in ASSET_DIRS:
        src = ROOT / "assets" / sub
        if src.exists():
            shutil.copytree(src, DIST / "assets" / sub, dirs_exist_ok=True)

    ico = ROOT / "assets" / "zenfile.ico"
    if ico.exists():
        shutil.copy2(ico, DIST / "zenfile.ico")

    rgba = ROOT / "assets" / "zenfile_icon.rgba"
    if rgba.exists():
        shutil.copy2(rgba, DIST / "assets" / "zenfile_icon.rgba")

    (DIST / "config").mkdir(exist_ok=True)
    (DIST / "config" / "defaults.json").write_text(
        json.dumps(DEFAULTS, ensure_ascii=False, indent=2), encoding="utf-8"
    )

    (DIST / "licenses").mkdir(exist_ok=True)
    (DIST / "licenses" / "FONTS.txt").write_text(FONT_NOTICE, encoding="utf-8")
    (DIST / "licenses" / "THIRD-PARTY.txt").write_text(THIRD_PARTY, encoding="utf-8")
    src_license = ROOT / "assets" / "fluent-color" / "LICENSE.txt"
    if src_license.exists():
        shutil.copy2(src_license, DIST / "licenses" / "FLUENT-ICONS-LICENSE.txt")

    files = []
    for f in sorted(DIST.rglob("*")):
        if f.is_file():
            rel = f.relative_to(DIST).as_posix()
            files.append({"path": rel, "size": f.stat().st_size, "sha256": sha256(f)})
    manifest = {
        "product": PRODUCT,
        "edition": EDITION,
        "version": VERSION,
        "profile": PROFILE,
        "entry": "ZenFile.exe",
        "components": BINARIES[1:],
        "files": files,
        "total_files": len(files),
        "total_bytes": sum(x["size"] for x in files),
    }
    (DIST / "manifest.json").write_text(
        json.dumps(manifest, ensure_ascii=False, indent=2), encoding="utf-8"
    )
    print(f"dist ready: {DIST}")
    print(f"  product {PRODUCT} / edition {EDITION} / version {VERSION}")
    print(f"  {len(files)} files, {manifest['total_bytes'] / 1048576:.2f} MiB")
    for b in BINARIES:
        print(f"  {b:24s} {(DIST / b).stat().st_size / 1048576:6.2f} MiB")
    return 0


if __name__ == "__main__":
    sys.exit(main())
