"""Create a standard Windows .lnk shortcut without COM automation.

Writes a minimal but spec-compliant MS-SHLLINK stream:
  ShellLinkHeader -> LinkInfo (volume + local base path) -> StringData
  (name / working dir / icon location, UTF-16) -> TerminalBlock.

Usage: python tools/make_shortcut.py [target.exe] [icon.ico] [shortcut.lnk]
"""

from __future__ import annotations

import ctypes
import os
import pathlib
import struct
import sys

CLSID_SHELL_LINK = bytes.fromhex("0114020000000000c000000000000046")

HAS_LINK_TARGET_ID_LIST = 0x00000001
HAS_LINK_INFO = 0x00000002
HAS_NAME = 0x00000004
HAS_WORKING_DIR = 0x00000010
HAS_ICON_LOCATION = 0x00000040
IS_UNICODE = 0x00000080


def shell_link_header(flags: int) -> bytes:
    return b"".join([
        struct.pack("<I", 0x4C),                 # HeaderSize
        CLSID_SHELL_LINK,                        # LinkCLSID
        struct.pack("<I", flags),                # LinkFlags
        struct.pack("<I", 0x00000020),           # FileAttributes = ARCHIVE
        b"\x00" * 24,                            # Creation / Access / Write time
        struct.pack("<I", 0),                    # FileSize
        struct.pack("<i", 0),                    # IconIndex
        struct.pack("<I", 1),                    # ShowCommand = SW_SHOWNORMAL
        struct.pack("<H", 0),                    # HotKey
        struct.pack("<H", 0),                    # Reserved1
        struct.pack("<I", 0),                    # Reserved2
        struct.pack("<I", 0),                    # Reserved3
    ])


def link_info(target: str) -> bytes:
    local = target.encode("mbcs", errors="replace")
    # VolumeID: size, DRIVE_FIXED, serial, label offset, empty label
    volume = struct.pack("<IIII", 0x11, 3, 0, 0x10) + b"\x00"
    header_size = 0x1C
    volume_off = header_size
    local_off = volume_off + len(volume)
    suffix_off = local_off + len(local) + 1
    total = suffix_off + 1
    return b"".join([
        struct.pack("<IIIIIII", total, header_size, 1,
                    volume_off, local_off, 0, suffix_off),
        volume,
        local + b"\x00",
        b"\x00",  # empty CommonPathSuffix
    ])


def string_data(value: str) -> bytes:
    encoded = value.encode("utf-16-le")
    return struct.pack("<H", len(value)) + encoded


def target_id_list(target: str) -> bytes | None:
    """Ask the Shell to serialise a PIDL for the target path (no COM objects)."""
    try:
        shell32 = ctypes.windll.shell32
        shell32.ILCreateFromPathW.restype = ctypes.c_void_p
        shell32.ILCreateFromPathW.argtypes = [ctypes.c_wchar_p]
        shell32.ILGetSize.restype = ctypes.c_uint
        shell32.ILGetSize.argtypes = [ctypes.c_void_p]
        shell32.ILFree.argtypes = [ctypes.c_void_p]
        pidl = shell32.ILCreateFromPathW(target)
        if not pidl:
            return None
        size = shell32.ILGetSize(pidl)
        data = ctypes.string_at(pidl, size)
        shell32.ILFree(pidl)
        return struct.pack("<H", size) + data
    except Exception:
        return None


def build(target: str, workdir: str, icon: str, name: str) -> bytes:
    flags = HAS_LINK_INFO | HAS_NAME | HAS_WORKING_DIR | HAS_ICON_LOCATION | IS_UNICODE
    idlist = target_id_list(target)
    if idlist:
        flags |= HAS_LINK_TARGET_ID_LIST
    return b"".join([
        shell_link_header(flags),
        idlist or b"",
        link_info(target),
        string_data(name),
        string_data(workdir),
        string_data(icon),
        struct.pack("<I", 0),  # TerminalBlock
    ])


def main() -> int:
    root = pathlib.Path(__file__).resolve().parents[1]
    default_exe = root / "dist" / "ZenFile" / "ZenFile.exe"
    default_ico = root / "dist" / "ZenFile" / "zenfile.ico"
    target = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else default_exe)
    icon = pathlib.Path(sys.argv[2] if len(sys.argv) > 2 else default_ico)
    lnk = pathlib.Path(sys.argv[3]) if len(sys.argv) > 3 else \
        pathlib.Path(os.environ.get("USERPROFILE", "C:\\Users\\Administrator")) / "Desktop" / "ZenFile.lnk"
    if not target.exists():
        print(f"target missing: {target}")
        return 1
    if not icon.exists():
        print(f"icon missing: {icon}")
        return 1
    lnk.parent.mkdir(parents=True, exist_ok=True)
    lnk.write_bytes(build(str(target), str(target.parent), str(icon), "ZenFile"))
    print(f"shortcut: {lnk}")
    print(f"target:   {target}")
    print(f"icon:     {icon}")
    print(f"size:     {lnk.stat().st_size} bytes")
    return 0


if __name__ == "__main__":
    sys.exit(main())
