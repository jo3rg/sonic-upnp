#!/usr/bin/env python3
"""Build a self-extracting QNAP .qpkg installer for Sonic UPnP (x86_64 static musl)."""
import io
import os
import shutil
import stat
import subprocess
import tarfile
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
QPKG_DIR = ROOT / "qpkg"
DIST_DIR = ROOT / "dist"
BINARY = ROOT / "target" / "x86_64-unknown-linux-musl" / "release" / "sonic-upnp"

QPKG_NAME = "SonicUPnP"
QPKG_VER = "0.7.0"


def make_gif_icon(size: int, grayscale: bool = False) -> bytes:
    """Generate a clean minimal GIF89a icon for QNAP QTS App Center (no Pillow required)."""
    # 2-color palette: index 0 = background badge, index 1 = soundwave foreground
    bg = (96, 96, 96) if grayscale else (29, 78, 216)
    fg = (240, 240, 240)
    palette = bytes(bg + fg)

    pixels = []
    half = size / 2.0
    for y in range(size):
        for x in range(size):
            dx = (x - half) / half
            dy = (y - half) / half
            d = (dx * dx + dy * dy) ** 0.5
            is_ring = (d < 0.16) or (0.34 < d < 0.44) or (0.58 < d < 0.68)
            pixels.append(1 if is_ring else 0)

    # Minimal uncompressed-style LZW stream (clear code every 2 pixels -> tiny, 100% compliant GIF89a)
    min_code_size = 2
    clear_code = 4
    eoi_code = 5

    bit_buf = 0
    bit_cnt = 0
    lzw_out = bytearray()

    def push_code(code: int, width: int = 3):
        nonlocal bit_buf, bit_cnt
        bit_buf |= code << bit_cnt
        bit_cnt += width
        while bit_cnt >= 8:
            lzw_out.append(bit_buf & 0xFF)
            bit_buf >>= 8
            bit_cnt -= 8

    push_code(clear_code)
    for i, px in enumerate(pixels):
        push_code(px)
        if (i + 1) % 2 == 0:
            push_code(clear_code)
    push_code(eoi_code)
    if bit_cnt > 0:
        lzw_out.append(bit_buf & 0xFF)

    out = bytearray()
    out.extend(b"GIF89a")
    out.extend(size.to_bytes(2, "little"))
    out.extend(size.to_bytes(2, "little"))
    out.append(0x80)  # GCT flag=1, color res=0, sort=0, size=0 (2 colors)
    out.append(0)     # bg color index
    out.append(0)     # aspect ratio
    out.extend(palette)
    # Image Descriptor
    out.append(0x2C)
    out.extend((0).to_bytes(2, "little"))
    out.extend((0).to_bytes(2, "little"))
    out.extend(size.to_bytes(2, "little"))
    out.extend(size.to_bytes(2, "little"))
    out.append(0x00)
    out.append(min_code_size)
    # Sub-blocks
    pos = 0
    while pos < len(lzw_out):
        chunk = lzw_out[pos : pos + 255]
        out.append(len(chunk))
        out.extend(chunk)
        pos += len(chunk)
    out.append(0x00)  # Block terminator
    out.append(0x3B)  # Trailer
    return bytes(out)


def build_tar_gz(entries: list[tuple[str, bytes, int]]) -> bytes:
    buf = io.BytesIO()
    now = int(time.time())
    with tarfile.open(fileobj=buf, mode="w:gz", format=tarfile.USTAR_FORMAT) as tf:
        for arcname, data, mode in entries:
            ti = tarfile.TarInfo(name=arcname)
            ti.size = len(data)
            ti.mode = mode
            ti.mtime = now
            ti.uid = 0
            ti.gid = 0
            ti.uname = "root"
            ti.gname = "root"
            tf.addfile(ti, io.BytesIO(data))
    return buf.getvalue()


def wrap_control_tar(control_tgz: bytes) -> bytes:
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w", format=tarfile.USTAR_FORMAT) as tf:
        ti = tarfile.TarInfo(name="control.tar.gz")
        ti.size = len(control_tgz)
        ti.mode = 0o644
        ti.mtime = int(time.time())
        tf.addfile(ti, io.BytesIO(control_tgz))
    return buf.getvalue()


def build_header_script(control_tar_len: int, data_tgz_len: int) -> bytes:
    data_blocks = (data_tgz_len + 1023) // 1024

    def render(script_len: int) -> bytes:
        text = f"""#!/bin/sh
/bin/echo "Install QNAP package Sonic UPnP on TS-NAS..."
/bin/grep "/mnt/HDA_ROOT" /proc/mounts >/dev/null 2>&1 || exit 1
find_base(){{
if [ -n "$QINSTALL_PATH" ] && [ -e "$QINSTALL_PATH" ]; then
  QPKG_INSTALL_PATH="$QINSTALL_PATH"
  return 0
fi
publicdir=`/sbin/getcfg Public path -f /etc/config/smb.conf`
if [ -n "$publicdir" ] && [ -d "$publicdir" ]; then
  p1=`/bin/echo "$publicdir" | /bin/cut -d "/" -f 2`
  p2=`/bin/echo "$publicdir" | /bin/cut -d "/" -f 3`
  [ -d "/${{p1}}/${{p2}}" ] && QPKG_BASE="/${{p1}}/${{p2}}"
fi
if [ -z "$QPKG_BASE" ]; then
  for d in /share/CE_CACHEDEV1_DATA /share/CACHEDEV1_DATA /share/MD0_DATA /share/HDA_DATA; do
    [ -d "$d/.qpkg" ] && QPKG_BASE="$d" && break
  done
fi
[ -z "$QPKG_BASE" ] && echo "QPKG volume not found." && exit 1
QPKG_INSTALL_PATH="${{QPKG_BASE}}/.qpkg"
}}
find_base
_EXTRACT_DIR="$QPKG_INSTALL_PATH/.tmp_sonicupnp"
/bin/rm -rf "$_EXTRACT_DIR" && /bin/mkdir -p "$_EXTRACT_DIR" || exit 1
script_len={script_len}
/bin/dd if="${{0}}" bs=$script_len skip=1 | /bin/tar -xO | /bin/tar -xzv -C "$_EXTRACT_DIR" || exit 1
offset=$(/usr/bin/expr $script_len + {control_tar_len})
/bin/dd if="${{0}}" bs=$offset skip=1 | /bin/dd bs=1024 count={data_blocks} of="$_EXTRACT_DIR/data.tar.gz" || exit 1
offset=$(/usr/bin/expr $offset + {data_tgz_len})
( cd "$_EXTRACT_DIR" && /bin/sh qinstall.sh || echo "Installation Abort." )
/bin/rm -rf "$_EXTRACT_DIR" && exit 10
exit 1
"""
        return text.encode("ascii")

    # Converge to exact byte length so script_len matches header length with zero trailing padding after `exit 1`
    guess = len(render(1000))
    for _ in range(5):
        raw = render(guess)
        if len(raw) == guess:
            return raw
        guess = len(raw)
    raise RuntimeError("Failed to converge header script_len")


def main():
    if not BINARY.is_file():
        raise SystemExit(f"Static binary not found: {BINARY}. Run cargo build --release --target x86_64-unknown-linux-musl first.")

    DIST_DIR.mkdir(parents=True, exist_ok=True)

    qpkg_cfg = (QPKG_DIR / "qpkg.cfg").read_bytes()
    qinstall = (QPKG_DIR / "qinstall.sh").read_bytes()
    init_sh = (QPKG_DIR / "SonicUPnP.sh").read_bytes()
    bin_bytes = BINARY.read_bytes()

    qpkg_assets = ROOT / "assets" / "qpkg"
    icon_64 = (qpkg_assets / "icon-64.gif").read_bytes() if (qpkg_assets / "icon-64.gif").is_file() else make_gif_icon(64, grayscale=False)
    icon_80 = (qpkg_assets / "icon-80.gif").read_bytes() if (qpkg_assets / "icon-80.gif").is_file() else make_gif_icon(80, grayscale=False)
    icon_gray = (qpkg_assets / "icon-gray.gif").read_bytes() if (qpkg_assets / "icon-gray.gif").is_file() else make_gif_icon(64, grayscale=True)

    control_tgz = build_tar_gz([
        ("qpkg.cfg", qpkg_cfg, 0o644),
        ("qinstall.sh", qinstall, 0o755),
    ])
    control_tar = wrap_control_tar(control_tgz)

    data_tgz = build_tar_gz([
        ("SonicUPnP.sh", init_sh, 0o755),
        ("bin/sonic-upnp", bin_bytes, 0o755),
        (".qpkg_icon.gif", icon_64, 0o644),
        (".qpkg_icon_80.gif", icon_80, 0o644),
        (".qpkg_icon_gray.gif", icon_gray, 0o644),
    ])

    header = build_header_script(len(control_tar), len(data_tgz))
    script_len = len(header)

    # Official QNAP QDK 100-byte trailer (qpkg_encrypt.c):
    # [MODEL(10) + RESERVED(30)] + [ENCRYPT(10) = first 10 digits of (file_size * 3589 + 1000000000)]
    # + [FW_VERSION(10)] + [NAME(20)] + [VERSION(10)] + ["QNAPQPKG  "(10)]
    total_size = script_len + len(control_tar) + len(data_tgz) + 100
    encrypt_str = str(total_size * 3589 + 1_000_000_000)[:10]
    trailer = (
        (" " * 40)
        + f"{encrypt_str:<10}"[:10]
        + (" " * 10)
        + f"{QPKG_NAME:<20}"[:20]
        + f"{QPKG_VER:<10}"[:10]
        + "QNAPQPKG  "
    ).encode("ascii")
    assert len(trailer) == 100

    out_path = DIST_DIR / f"{QPKG_NAME}_{QPKG_VER}_x86_64.qpkg"
    with open(out_path, "wb") as f:
        f.write(header)
        f.write(control_tar)
        f.write(data_tgz)
        f.write(trailer)
    os.chmod(out_path, 0o755)

    # Self-verify extraction using exact byte offsets!
    with tempfile.TemporaryDirectory() as td:
        td_path = Path(td)
        qbytes = out_path.read_bytes()
        # Verify control.tar.gz extraction
        ctl_wrap = io.BytesIO(qbytes[script_len : script_len + len(control_tar)])
        with tarfile.open(fileobj=ctl_wrap, mode="r:") as outer:
            inner_bytes = outer.extractfile("control.tar.gz").read()
        with tarfile.open(fileobj=io.BytesIO(inner_bytes), mode="r:gz") as inner:
            ctl_names = sorted(inner.getnames())
        # Verify data.tar.gz extraction
        data_off = script_len + len(control_tar)
        data_slice = qbytes[data_off : data_off + len(data_tgz)]
        with tarfile.open(fileobj=io.BytesIO(data_slice), mode="r:gz") as dtf:
            data_names = sorted(dtf.getnames())
        assert qbytes[-10:] == b"QNAPQPKG  "

    print(f"Built & verified QPKG: {out_path} ({out_path.stat().st_size:,} bytes)")
    print(f"  control.tar.gz members: {ctl_names}")
    print(f"  data.tar.gz members:    {data_names}")


if __name__ == "__main__":
    main()
