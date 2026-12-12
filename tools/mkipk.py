"""Build the webOS .ipk from the cross-built binary, without LG's SDK.

usage: python tools/mkipk.py [--suffix <name>] [--no-manifest] <binary> <out-dir>
Writes <out-dir>/<id>_<version>_arm[-<suffix>].ipk (an `ar` archive: debian-binary, control.tar.gz,
data.tar.gz with usr/palm/applications/<id>/...) and <id>.manifest.json for the Homebrew Channel
(unless --no-manifest). Also checks the binary's DT_NEEDED against ci/expected-dt-needed.txt.
"""
import argparse
import gzip
import hashlib
import io
import json
import os
import re
import struct
import sys
import tarfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PKG = ROOT / "crates" / "ot-app" / "pkg"


def dt_needed(path):
    """DT_NEEDED sonames of a 32-bit little-endian ELF."""
    b = Path(path).read_bytes()
    assert b[:4] == b"\x7fELF" and b[4] == 1, "not ELF32"
    shoff, = struct.unpack_from("<I", b, 0x20)
    shentsize, shnum, shstrndx = struct.unpack_from("<HHH", b, 0x2E)
    secs = [struct.unpack_from("<IIIIIIIIII", b, shoff + i * shentsize) for i in range(shnum)]
    dyn = next(s for s in secs if s[1] == 6)  # SHT_DYNAMIC
    strtab = secs[dyn[6]]  # sh_link
    out = []
    for off in range(dyn[4], dyn[4] + dyn[5], 8):
        tag, val = struct.unpack_from("<iI", b, off)
        if tag == 0:
            break
        if tag == 1:
            s = b[strtab[4] + val:b.index(b"\0", strtab[4] + val)].decode()
            out.append(s)
    return out


def tar_gz(files, extra_dirs=()):
    """files: [(arcname, bytes, mode)] -> gzipped tar bytes (dirs added as needed)."""
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode="w", format=tarfile.GNU_FORMAT) as t:
        dirs = set()
        for name, _, _ in files:
            parts = name.split("/")[:-1]
            for i in range(1, len(parts) + 1):
                dirs.add("/".join(parts[:i]))
        for d in sorted(dirs | set(extra_dirs)):
            ti = tarfile.TarInfo("./" + d)
            # The app runs as an unprivileged user: its data/ folder must be writable (as ytnative ships it).
            mode = 0o777 if d in extra_dirs else 0o755
            ti.type, ti.mode, ti.mtime = tarfile.DIRTYPE, mode, int(time.time())
            t.addfile(ti)
        for name, data, mode in files:
            ti = tarfile.TarInfo("./" + name)
            ti.size, ti.mode, ti.mtime = len(data), mode, int(time.time())
            t.addfile(ti, io.BytesIO(data))
    # Release packaging can spend extra host CPU to shrink the download.
    # The TV still consumes ordinary gzip, with the same uncompressed files.
    if os.environ.get("OT_COMPACT_IPK") == "1" and len(raw.getbuffer()) > 65536:
        import zopfli.gzip
        return zopfli.gzip.compress(raw.getvalue(), numiterations=8)
    return gzip.compress(raw.getvalue(), compresslevel=9, mtime=0)


def ar(members):
    out = bytearray(b"!<arch>\n")
    for name, body in members:
        out += f"{name:<16}{int(time.time()):<12}{0:<6}{0:<6}{'100644':<8}{len(body):<10}`\n".encode()
        out += body
        if len(body) & 1:
            out += b"\n"
    return bytes(out)


def main():
    ap = argparse.ArgumentParser(description="Build a webOS .ipk from a cross-built binary.")
    ap.add_argument("binary")
    ap.add_argument("outdir")
    ap.add_argument("--suffix", default="", help="Optional filename/description suffix (e.g. debug)")
    ap.add_argument("--no-manifest", action="store_true", help="Do not write <id>.manifest.json")
    args = ap.parse_args()
    binary, outdir = args.binary, Path(args.outdir)
    need = dt_needed(binary)
    want = [l.strip() for l in (ROOT / "ci" / "expected-dt-needed.txt").read_text().splitlines() if l.strip() and not l.startswith("#")]
    print("DT_NEEDED:", ", ".join(need))
    if sorted(need) != sorted(want):
        sys.exit(f"DT_NEEDED differs from ci/expected-dt-needed.txt: {sorted(set(need) ^ set(want))}")
    info = json.loads((PKG / "appinfo.json").read_text())
    app_id, ver = info["id"], info["version"]
    # Settings shows the Cargo version and webOS the appinfo one: they must agree.
    cargo_ver = re.search(r'^version = "([^"]+)"', (ROOT / "Cargo.toml").read_text(), re.M).group(1)
    if ver != cargo_ver:
        sys.exit(f"appinfo.json version {ver} differs from Cargo.toml workspace version {cargo_ver}")
    base = f"usr/palm/applications/{app_id}/"
    files = [(base + "appinfo.json", (PKG / "appinfo.json").read_bytes(), 0o644),
             (base + info["main"], Path(binary).read_bytes(), 0o755)]
    for f in sorted(PKG.iterdir()):
        if f.name != "appinfo.json" and f.is_file():
            files.append((base + f.name, f.read_bytes(), 0o644))
    desc = f"{info['title']} ({args.suffix})" if args.suffix else info["title"]
    control = (f"Package: {app_id}\nVersion: {ver}\nSection: misc\nPriority: optional\nArchitecture: arm\n"
               f"Installed-Size: {sum(len(d) for _, d, _ in files) // 1024}\nMaintainer: octane-twitch\n"
               f"Description: {desc}\nwebOS-Package-Format-Version: 2\nwebOS-Packager-Version: x.y.x\n")
    ipk = ar([("debian-binary", b"2.0\n"), ("control.tar.gz", tar_gz([("control", control.encode(), 0o644)])),
              ("data.tar.gz", tar_gz(files, extra_dirs=[base + "data"]))])
    outdir.mkdir(parents=True, exist_ok=True)
    name = f"{app_id}_{ver}_arm-{args.suffix}.ipk" if args.suffix else f"{app_id}_{ver}_arm.ipk"
    out = outdir / name
    out.write_bytes(ipk)
    print(f"wrote {out} ({len(ipk) // 1024} KB)")
    if not args.no_manifest:
        man = outdir / f"{app_id}.manifest.json"
        man.write_text(json.dumps(manifest(info, out.name, ipk, sum(len(d) for _, d, _ in files)), indent=2) + "\n")
        print(f"wrote {man}")


def manifest(info, ipk_name, ipk, installed_size):
    """The Homebrew Channel's manifest for this version's GitHub Release (webosbrew apps-repo PackageManifest)."""
    repo = re.search(r'^repository = "([^"]+)"', (ROOT / "Cargo.toml").read_text(), re.M).group(1)
    tag = f"v{info['version']}"
    raw = repo.replace("https://github.com/", "https://raw.githubusercontent.com/")
    return {
        "id": info["id"],
        "version": info["version"],
        "type": info["type"],
        "title": info["title"],
        "appDescription": "Native ad-free Twitch client for LG webOS TVs",
        "iconUri": f"{raw}/{tag}/crates/ot-app/pkg/largeIcon.png",
        "sourceUrl": repo,
        "rootRequired": False,
        "ipkUrl": f"{repo}/releases/download/{tag}/{ipk_name}",
        "ipkHash": {"sha256": hashlib.sha256(ipk).hexdigest()},
        "ipkSize": len(ipk),
        "installedSize": installed_size,
    }


if __name__ == "__main__":
    main()
