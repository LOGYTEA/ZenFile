"""Build zf-hook for both architectures and stage the two named DLLs.

The workspace build produces `zenfile_hook.dll` for the host target only. A
global WH_GETMESSAGE hook must be installed by a process of the SAME bitness
as the target process, so we also cross-compile for i686-pc-windows-msvc and
start that DLL through SysWOW64\\rundll32.exe.

Both DLLs are staged next to the other release binaries with explicit names:
    zenfile_hook64.dll   (host / x86_64)
    zenfile_hook32.dll   (i686)
"""
from __future__ import annotations

import os
import pathlib
import re
import shutil
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[1]
PROFILE = sys.argv[1] if len(sys.argv) > 1 else "release"

_cfg = (ROOT / ".cargo" / "config.toml").read_text(encoding="utf-8")
_m = re.search(r'^\s*target-dir\s*=\s*"([^"]+)"', _cfg, re.M)
if not _m:
    raise SystemExit("build_hooks: no absolute target-dir in .cargo/config.toml")
TARGET = pathlib.Path(_m.group(1))
BUILD = TARGET / PROFILE

PROFILE_ARGS = ["--release"] if PROFILE == "release" else []


def cargo(*args: str, extra_env: dict | None = None) -> None:
    env = os.environ.copy()
    if extra_env:
        env.update(extra_env)
    print("build_hooks: cargo", " ".join(args))
    subprocess.run(["cargo", *args], cwd=str(ROOT), env=env, check=True)


def main() -> int:
    # 32/64 位 hook 都会被 SetWindowsHookEx 注入到**第三方进程**里。注入后
    # 的依赖解析发生在宿主进程上下文（宿主目录 / System32），找不到我们 dist
    # 里的 vcruntime。所以两个 hook 都必须静态链接 CRT，做到零外部依赖。
    cargo("build", "-p", "zf-hook", *PROFILE_ARGS,
          extra_env={"RUSTFLAGS": "-C target-feature=+crt-static"})
    cargo("build", "-p", "zf-hook", *PROFILE_ARGS,
          "--target", "i686-pc-windows-msvc",
          extra_env={"RUSTFLAGS": "-C target-feature=+crt-static"})

    src64 = BUILD / "zenfile_hook.dll"
    src32 = TARGET / "i686-pc-windows-msvc" / PROFILE / "zenfile_hook.dll"
    for src in (src64, src32):
        if not src.exists():
            raise SystemExit(f"build_hooks: expected artefact missing: {src}")
    BUILD.mkdir(parents=True, exist_ok=True)
    shutil.copy2(src64, BUILD / "zenfile_hook64.dll")
    shutil.copy2(src32, BUILD / "zenfile_hook32.dll")
    print("build_hooks: staged zenfile_hook64.dll / zenfile_hook32.dll in", BUILD)
    return 0


if __name__ == "__main__":
    sys.exit(main())
