"""把 7-Zip 独立控制台程序放进唯一允许的发行目录 dist/ZenFile。

用法::

    python tools/build_dist.py release          # 先完成常规发版
    python tools/deploy_7zip.py                 # 自动查找并复制 7za.exe
    python tools/deploy_7zip.py D:\\tools\\7za.exe   # 或显式指定

插件在启动时会优先探测 exe 同目录的 ``7za.exe`` / ``7z.exe``，因此复制后
无需任何配置即可启用 rar / alz / egg / ace / iso / cab 与分卷卷组。未附带
7-Zip 时自动探测已安装的 Bandizip 控制台程序 ``bz.exe``（同样覆盖 LZMA
系格式），再降级为系统 bsdtar（libarchive，缺 LZMA 解码），最后降级为内置
ZIP / GZ。

7-Zip 为 LGPL / 部分组件为 GPL，二进制不随本仓库分发；本脚本只负责把
用户自行取得的独立控制台程序放入本机安装目录，并同步更新 manifest。
"""

from __future__ import annotations

import hashlib
import json
import os
import pathlib
import shutil
import sys

ROOT = pathlib.Path(__file__).resolve().parents[1]
DIST = ROOT / "dist" / "ZenFile"

if (ROOT / "target").exists():
    raise SystemExit("deploy_7zip: 禁止存在 <workspace>/target，请先清理")
if not DIST.is_dir():
    raise SystemExit(f"deploy_7zip: 发行目录不存在 {DIST}，请先运行 tools/build_dist.py release")

CANDIDATES = [
    pathlib.Path(r"C:\Program Files\7-Zip\7za.exe"),
    pathlib.Path(r"C:\Program Files\7-Zip\7z.exe"),
    pathlib.Path(r"C:\Program Files (x86)\7-Zip\7za.exe"),
    pathlib.Path(r"C:\Program Files (x86)\7-Zip\7z.exe"),
]


def sha256(path: pathlib.Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def locate() -> pathlib.Path | None:
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    if args:
        p = pathlib.Path(args[0])
        return p if p.is_file() else None
    env = os.environ.get("ZENFILE_7Z_SRC") or os.environ.get("ZENFILE_7Z")
    if env and pathlib.Path(env).is_file():
        return pathlib.Path(env)
    for p in CANDIDATES:
        if p.is_file():
            return p
    for folder in os.environ.get("PATH", "").split(os.pathsep):
        for name in ("7za.exe", "7z.exe"):
            p = pathlib.Path(folder) / name
            if p.is_file():
                return p
    return None


def update_manifest(target: pathlib.Path) -> None:
    mf = DIST / "manifest.json"
    if not mf.is_file():
        return
    data = json.loads(mf.read_text(encoding="utf-8"))
    files = [f for f in data.get("files", []) if f.get("path") != "7za.exe"]
    files.append({
        "path": "7za.exe",
        "size": target.stat().st_size,
        "sha256": sha256(target),
    })
    files.sort(key=lambda f: f["path"])
    data["files"] = files
    data["total_files"] = len(files)
    data["total_bytes"] = sum(f["size"] for f in files)
    mf.write_text(json.dumps(data, ensure_ascii=False, indent=2), encoding="utf-8")


def main() -> int:
    src = locate()
    if src is None:
        print("未找到 7za.exe / 7z.exe。")
        print("请显式指定：python tools/deploy_7zip.py <7za.exe 路径>")
        print("当前后端将保持 bsdtar / 内置 ZIP-GZ；rar、alz、egg、ace、分卷需要 7-Zip。")
        return 1
    target = DIST / "7za.exe"
    shutil.copy2(src, target)
    update_manifest(target)
    print(f"已部署: {src} -> {target} ({target.stat().st_size} 字节)")
    print("manifest.json 已同步。重启 ZenFile 后 设置 > 扩展功能 会显示 7-Zip 后端。")
    return 0


if __name__ == "__main__":
    sys.exit(main())
