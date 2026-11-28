"""Regression check for the ZenFile file-dialog takeover.

Two probes, each built for x86_64 and i686:

  zf-hook-probe  loads the hook DLL directly and asserts that an intercepted
                 GetOpenFileNameW returns TRUE with a rewritten buffer and
                 never shows the OS dialog. Needs no running agent.
  zf-hook-live   loads NOTHING. Only the resident agent's global hook can get
                 the DLL into this process, so a PASS proves injection works
                 end to end. Requires `ZenFile.exe --agent` to be running.

The DLL short-circuits its picker when ZENFILE_HOOK_SELFTEST_RESULT is set,
so neither probe needs any GUI interaction.

Usage: python tools/verify_takeover.py [--skip-live]
"""
from __future__ import annotations

import os
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[1]
PROBE = ROOT / "tools" / "hook_probe"
DIST = ROOT / "dist" / "ZenFile"
TARGET = pathlib.Path(os.environ.get("TEMP", str(ROOT))) / "zf-hook-probe-build"

_cfg = (ROOT / ".cargo" / "config.toml").read_text(encoding="utf-8")
_m = re.search(r'^\s*target-dir\s*=\s*"([^"]+)"', _cfg, re.M)
if not _m:
    raise SystemExit("verify_takeover: no absolute target-dir in .cargo/config.toml")
CARGO_BUILD = pathlib.Path(_m.group(1)) / "release"

TRIPLES = [
    ("x86_64-pc-windows-msvc", "zenfile_hook64.dll", ""),
    ("i686-pc-windows-msvc", "zenfile_hook32.dll", "i686-pc-windows-msvc"),
]
RESULT = r"C:\ZenFileTakeoverProbe\verified.txt"


def build() -> None:
    for triple, _, sub in TRIPLES:
        cmd = ["cargo", "build", "--release", "--bin", "zf-hook-probe",
               "--bin", "zf-hook-live", "--bin", "zf-hook-survive",
               "--bin", "zf-hook-folder",
               "--target-dir", str(TARGET)]
        if triple.startswith("i686"):
            cmd += ["--target", triple]
        print("verify_takeover: cargo build", triple)
        subprocess.run(cmd, cwd=str(PROBE), check=True)


def bin_path(bin_name: str, sub: str) -> pathlib.Path:
    return TARGET / sub / "release" / (bin_name + ".exe")


def run(exe: pathlib.Path, args: list[str]) -> bool:
    env = os.environ.copy()
    env["ZENFILE_HOOK_SELFTEST_RESULT"] = RESULT
    p = subprocess.run([str(exe), *args], env=env,
                       capture_output=True, text=True, timeout=30)
    out = (p.stdout + p.stderr).strip()
    print("   ", out.replace("\n", " | "))
    return p.returncode == 0


def run_folder(exe: pathlib.Path, dll: pathlib.Path) -> bool:
    # 目录用一个真实存在的文件夹、文件用真实存在的文件，避免误判。
    probe_dir = PROBE
    probe_file = PROBE / "Cargo.toml"
    p = subprocess.run([str(exe), str(dll), str(probe_dir), str(probe_file)],
                       capture_output=True, text=True, timeout=30)
    out = (p.stdout + p.stderr).strip()
    print("   ", out.replace("\n", " | "))
    return p.returncode == 0


def main() -> int:
    skip_live = "--skip-live" in sys.argv
    build()
    ok = True
    for triple, dll_name, sub in TRIPLES:
        print(f"=== {triple} ===")
        dll = DIST / dll_name
        if not dll.is_file():
            print(f"    MISSING {dll} -- run python tools/build_dist.py release")
            ok = False
            continue
        print("  direct IAT interception:")
        ok &= run(bin_path("zf-hook-probe", sub), [str(dll)])
        print("  survives uninstall + free (no dangling IAT):")
        ok &= run(bin_path("zf-hook-survive", sub), [str(dll)])
        print("  folder-open / show-in-folder interception filter:")
        ok &= run_folder(bin_path("zf-hook-folder", sub), dll)
        if not skip_live:
            print("  agent global-hook injection:")
            ok &= run(bin_path("zf-hook-live", sub), [])
    print("PASS: takeover verified" if ok else "FAIL: see output above")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
