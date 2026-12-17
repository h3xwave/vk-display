#!/usr/bin/env python3
"""Build and verify a Windows x64 portable archive from an already tested build."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import struct
import subprocess
import sys
import tempfile
import tomllib
import zipfile

REPO = Path(__file__).resolve().parents[2]
EXES = ("vk-daemon.exe", "vk-studio.exe")
PE_AMD64 = 0x8664
PE32_PLUS = 0x20B
GUI_SUBSYSTEM = 2
NON_PORTABLE_IMPORTS = re.compile(
    r"^(vcruntime|msvcp|msvcr[0-9]|libgcc|libstdc|libwinpthread|libc\+\+|libunwind|libusb)",
    re.IGNORECASE,
)
NOTICE_PREFIXES = ("LICENSE", "LICENCE", "COPYING", "NOTICE", "COPYRIGHT", "UNLICENSE")
ZIP_TIME = (1980, 1, 1, 0, 0, 0)


def run(*args, repo=REPO):
    return subprocess.check_output(args, cwd=repo)


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def check_pe(path):
    """Validate AMD64 GUI PE and reject a hard dependency on external CRT/USB DLLs."""
    return check_pe_data(path.read_bytes(), path.name)


def check_pe_data(data, label):
    """Perform the same static PE/ABI checks without staging a file."""
    def u16(off):
        return struct.unpack_from("<H", data, off)[0]

    def u32(off):
        return struct.unpack_from("<I", data, off)[0]

    def rva_offset(rva, size):
        for va, raw, length in sections:
            relative = rva - va
            if 0 <= relative <= length - size and raw + relative + size <= len(data):
                return raw + relative
        raise ValueError("invalid import RVA")

    try:
        pe = u32(0x3C)
        if data[:2] != b"MZ" or data[pe:pe + 4] != b"PE\0\0":
            raise ValueError("not a PE image")
        if u16(pe + 4) != PE_AMD64 or u16(pe + 24) != PE32_PLUS:
            raise ValueError("expected a Windows x64 executable")
        opt_len = u16(pe + 20)
        if opt_len < 128 or u16(pe + 24 + 68) != GUI_SUBSYSTEM:
            raise ValueError("expected a Windows GUI subsystem executable")
        table = pe + 24 + opt_len
        sections = [(u32(j + 12), u32(j + 20), u32(j + 16))
                    for j in range(table, table + 40 * u16(pe + 6), 40)]
        imp_rva = u32(pe + 24 + 120)
        imp_size = u32(pe + 24 + 124)
        if u32(pe + 24 + 108) < 2 or not imp_rva or imp_size < 40:
            raise ValueError("missing PE import directory")
        pos = rva_offset(imp_rva, imp_size)
        imports = set()
        for offset in range(pos, pos + imp_size - 19, 20):
            record = data[offset:offset + 20]
            if record == bytes(20):
                break
            name_at = rva_offset(u32(offset + 12), 1)
            end = data.find(b"\0", name_at, name_at + 256)
            if end < 0:
                raise ValueError("invalid PE import name")
            imports.add(data[name_at:end].decode("ascii").lower())
        else:
            raise ValueError("unterminated PE import directory")
        external = sorted(name for name in imports if NON_PORTABLE_IMPORTS.match(name))
        if not imports or external:
            raise ValueError(f"non-portable CRT or USB dependencies: {external}")
    except (struct.error, ValueError) as err:
        raise ValueError(f"{label}: {err}") from err
    return data, sorted(imports)


def registry_sources(files, repo, target, offline):
    command = ["cargo"]
    flags = ["--locked", *(["--offline"] if offline else [])]
    metadata = json.loads(run(*command, "metadata", *flags, "--format-version", "1",
                              "--filter-platform", target, repo=repo))
    tree = run(*command, "tree", *flags, "--workspace", "--target", target, "--edges",
               "normal,build", "--prefix", "none", "--format", "{p}", repo=repo).decode("utf-8")
    selected = set(re.findall(r"^([\w-]+) v([^\s]+)", tree, re.MULTILINE))
    lock = tomllib.loads((repo / "Cargo.lock").read_text(encoding="utf-8"))
    checksums = {(p["name"], p["version"], p.get("source")): p["checksum"]
                 for p in lock["package"] if p.get("checksum")}
    rows = ["Name | Version | Declared license | Source", ""]
    libusb_archive = None
    for package in sorted(metadata["packages"], key=lambda p: (p["name"], p["version"])):
        name, version, source = package["name"], package["version"], package["source"]
        if source is None or (name, version) not in selected:
            continue
        if not source.startswith("registry+"):
            raise ValueError(f"unsupported third-party package source: {name}")
        ident = f"{name}-{version}"
        folder = Path(package["manifest_path"]).parent
        rows.append(f"{name} | {version} | {package['license'] or 'see license file'}"
                    f" | https://crates.io/crates/{name}/{version}")
        notices = {p for p in folder.iterdir()
                   if p.is_file() and p.name.upper().startswith(NOTICE_PREFIXES)}
        if package["license_file"]:
            path = (folder / package["license_file"]).resolve()
            if not path.is_relative_to(folder.resolve()) or not path.is_file():
                raise ValueError(f"invalid license file for {ident}")
            notices.add(path)
        if name == "epaint_default_fonts":
            notices.update((folder / "fonts").glob("*.txt"))
        if name == "libusb1-sys":
            notices.add(folder / "libusb" / "COPYING")
            libusb_archive = f"source/{ident}.crate"
        for path in notices:
            dest = path.relative_to(folder).as_posix()
            files[f"third-party/{ident}/{dest}"] = path.read_bytes()
        if not notices or name == "libusb1-sys":
            archive = folder.parents[2] / "cache" / folder.parent.name / f"{ident}.crate"
            archive_bytes = archive.read_bytes()
            if sha256(archive_bytes) != checksums.get((name, version, source)):
                raise ValueError(f"source checksum mismatch for {ident}")
            files[libusb_archive if name == "libusb1-sys" else
                  f"source/dependencies/{ident}.crate"] = archive_bytes
    if libusb_archive is None:
        raise ValueError("locked vendored libusb source not found")
    files["third-party/DEPENDENCIES.txt"] = ("\n".join(rows) + "\n").encode()
    return libusb_archive


def verify_zip(path, files):
    invalid = "portable ZIP listing or CRC check failed"
    digests = {}
    with zipfile.ZipFile(path) as archive:
        members = archive.namelist()
        if members != sorted(files):
            raise ValueError(invalid)
        # Streaming to EOF checks CRC too. Report CRC errors before content changes.
        try:
            for name in members:
                with archive.open(name) as stream:
                    digests[name] = hashlib.file_digest(stream, "sha256").hexdigest()
        except zipfile.BadZipFile as err:
            raise ValueError(invalid) from err
    for name, data in files.items():
        if digests[name] != sha256(data):
            raise ValueError(f"portable ZIP changed {name}")


def package(args):
    repo = args.repo.resolve()
    binary_dir = args.bin_dir.resolve()
    output_dir = args.output_dir.resolve()
    commit = run("git", "rev-parse", "HEAD", repo=repo).decode().strip()
    if not re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", commit) or (
        args.revision and args.revision != commit
    ):
        raise ValueError("portable source checkout does not match the requested revision")
    run("git", "diff", "--quiet", "HEAD", "--", "Cargo.toml", "Cargo.lock", "vk-core",
        "vk-daemon", "vk-studio", repo=repo)
    spec = tomllib.loads((repo / "Cargo.toml").read_text(encoding="utf-8"))
    version = spec["workspace"]["package"]["version"]
    if not re.fullmatch(r"[0-9A-Za-z.+-]+", version):
        raise ValueError("invalid workspace package version")
    name = f"vk-display-v{version}-windows-x64-portable.zip"
    files = {"portable.flag": b"", "LICENSE": (repo / "LICENSE").read_bytes(),
             "QUICKSTART.md": (Path(__file__).parent / "QUICKSTART.md").read_bytes()}
    for exe in EXES:
        files[exe], imports = check_pe(binary_dir / exe)
        files[f"build-info/{exe}-imports.txt"] = ("\n".join(imports) + "\n").encode()
    for notice in sorted((repo / "THIRD_PARTY").glob("*.txt")):
        files[f"third-party/{notice.name}"] = notice.read_bytes()
    libusb_archive = registry_sources(files, repo, args.target, args.offline)
    rustc = run("rustc", "-vV", repo=repo).decode().strip()
    rust_doc = Path(run("rustc", "--print", "sysroot", repo=repo).decode().strip()
                    ) / "share" / "doc" / "rust"
    for notice in (*rust_doc.glob("COPYRIGHT*.html"), *(rust_doc / "licenses").glob("*.txt")):
        files[f"third-party/rust/{notice.name}"] = notice.read_bytes()
    if not any(key.startswith("third-party/rust/COPYRIGHT") for key in files):
        raise ValueError("Rust redistribution notices not found; install rust-docs")
    files["source/vk-display-source.zip"] = run(
        "git", "archive", "--format=zip", "--prefix=vk-display-source/", commit, repo=repo
    )
    static_crt_note = (
        'PowerShell setup: $env:RUSTFLAGS = "-C target-feature=+crt-static"\n'
        if args.target.endswith("-msvc") else ""
    )
    files["BUILD.txt"] = f"""VK Display {version} | Windows x64 portable
Source commit: {commit}
Target: {args.target}
{static_crt_note}Build command: cargo build --locked --workspace --release --target {args.target}
{rustc}

Unsigned. No bundled driver, installer, updater, or administrative action.
The matching workspace source is in source/vk-display-source.zip.
The static libusb source, including build glue, is in {libusb_archive}.
To rebuild with a modified libusb, extract the .crate (gzip-compressed tar),
use a Cargo [patch.crates-io] path override for libusb1-sys, update the lockfile
for that override, and rebuild with the corresponding Rust and C toolchains.
The project's Apache-2.0 terms do not restrict modification of this library
or reverse engineering necessary to debug those modifications.
""".encode()
    files["SHA256SUMS.txt"] = "".join(
        f"{sha256(data)}  {path}\n" for path, data in sorted(files.items())
    ).encode()

    output_dir.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="vk-package-", dir=output_dir) as tmp:
        stage = Path(tmp)
        path = stage / name
        with zipfile.ZipFile(path, "w") as archive:
            for member, data in sorted(files.items()):
                entry = zipfile.ZipInfo(member, date_time=ZIP_TIME)
                entry.compress_type = zipfile.ZIP_DEFLATED
                entry.external_attr = 0o100644 << 16
                archive.writestr(entry, data, compresslevel=9)
        digest = sha256(path.read_bytes())
        checksum = stage / (name + ".sha256")
        checksum.write_bytes(f"{digest}  {name}\n".encode("ascii"))
        verify_zip(path, files)
        if args.smoke:
            with zipfile.ZipFile(path) as archive:
                for member in (*EXES, "portable.flag"):
                    (stage / member).write_bytes(archive.read(member))
            subprocess.run([sys.executable, str(repo / "evidence" / "mock_e2e.py"),
                            "--bin", str(stage), "--portable"], cwd=repo, check=True)
        if checksum.read_text(encoding="ascii").split() != [sha256(path.read_bytes()), name]:
            raise ValueError("portable ZIP SHA-256 verification failed")
        path.replace(output_dir / path.name)
        checksum.replace(output_dir / checksum.name)
    # Console only; CI does not upload the ZIP or checksum to public storage.
    print(f"Verified {name}: {len(files)} entries, SHA-256 {digest}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=Path("target/release"))
    parser.add_argument("--output-dir", type=Path, default=Path("dist"))
    parser.add_argument("--repo", type=Path, default=REPO)
    parser.add_argument("--target", default="x86_64-pc-windows-msvc")
    parser.add_argument("--revision", help="expected exact Git checkout revision, when known")
    parser.add_argument("--offline", action="store_true", help="use the local Cargo cache only")
    parser.add_argument("--smoke", action="store_true", help="run the extracted binaries in simulated mode (Windows only)")
    args = parser.parse_args()
    if args.smoke and sys.platform != "win32":
        parser.error("--smoke requires Windows")
    package(args)


if __name__ == "__main__":
    main()
