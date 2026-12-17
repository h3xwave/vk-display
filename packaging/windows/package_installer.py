#!/usr/bin/env python3
"""Build an unsigned Windows x64 first-install package from a trusted portable build."""
import argparse
from contextlib import contextmanager
import hashlib
from pathlib import Path
import re
import shutil
import stat
import subprocess
import tempfile
import zipfile

from package_portable import EXES, ZIP_TIME, check_pe


PORTABLE_NAME = re.compile(r"vk-display-v([0-9][0-9A-Za-z.+-]{0,63})-windows-x64-portable\.zip")
REVISION = re.compile(r"(?:[0-9a-f]{40}|[0-9a-f]{64})")
ROOT_FILES = {"BUILD.txt", "LICENSE", "QUICKSTART.md", "SHA256SUMS.txt", "portable.flag", *EXES}
MATERIAL_ROOTS = {"build-info", "source", "third-party"}
REQUIRED = ROOT_FILES | {
    "source/vk-display-source.zip",
    "third-party/DEPENDENCIES.txt",
    *(f"build-info/{exe}-imports.txt" for exe in EXES),
}
DEVICE_NAME = re.compile(r"CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|(?:COM|LPT)[1-9]")
MAX_ARCHIVE = 256 * 1024 * 1024
MAX_ENTRIES = 2048
MAX_OWNED_FILE = 64 * 1024 * 1024
NOTICES = "SOURCE-AND-NOTICES.zip"
NOTES = "INSTALLATION.txt"
OWNED_PAYLOAD = (
    ("DAEMON", EXES[0]), ("STUDIO", EXES[1]), ("LICENSE", "LICENSE"),
    ("NOTICES", NOTICES), ("NOTES", NOTES),
)


def path_allowed(name):
    parts = name.split("/")
    return ((len(parts) == 1 and name in ROOT_FILES)
            or (len(parts) > 1 and parts[0] in MATERIAL_ROOTS)) and all(
        re.fullmatch(r"[A-Za-z0-9_+. -]{1,128}", part)
        and not part.startswith(" ") and not part.endswith((" ", "."))
        and not DEVICE_NAME.fullmatch(part.partition(".")[0].rstrip(" ").upper())
        for part in parts
    )


def manifest(text):
    result = {}
    for line in text.splitlines():
        match = re.fullmatch(r"([0-9a-f]{64})  (.+)", line)
        if not match or match[2] in result:
            raise ValueError("invalid or repeated portable manifest row")
        result[match[2]] = match[1]
    return result


def validate_entry_list(entries):
    names = [entry.filename for entry in entries]
    folded = {name.casefold() for name in names}
    if (not REQUIRED.issubset(names) or len(folded) != len(names)
            or len(entries) > MAX_ENTRIES or sum(entry.file_size for entry in entries) > MAX_ARCHIVE):
        raise ValueError("portable ZIP is incomplete, duplicated or exceeds the staging limit")
    for entry in entries:
        name = entry.filename
        mode = (entry.external_attr >> 16) & 0xFFFF
        if (entry.orig_filename != name or not path_allowed(name)
                or not stat.S_ISREG(mode) or entry.flag_bits & 1):
            raise ValueError(f"unexpected portable ZIP member: {name!r}")
        parts = name.casefold().split("/")
        if any("/".join(parts[:i]) in folded for i in range(1, len(parts))):
            raise ValueError("portable ZIP file/directory collision")
    return set(names)


@contextmanager
def open_portable(portable, expected_revision, *, trusted_sha256=None):
    """Validate the archive identity and manifest using one open read stream."""
    version = PORTABLE_NAME.fullmatch(portable.name)
    if version is None or not REVISION.fullmatch(expected_revision):
        raise ValueError("expected the project's portable ZIP name and an exact commit hash")
    version = version[1]
    sidecar = portable.with_suffix(".zip.sha256")
    with portable.open("rb") as stream, sidecar.open("rb") as expected:
        stream.seek(0, 2)
        if stream.tell() > MAX_ARCHIVE:
            raise ValueError("portable ZIP exceeds the staging limit")
        stream.seek(0)
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
        # The plan may bind an independently trusted digest. Gate parsing
        # before opening the ZIP or reading any internal metadata.
        if trusted_sha256 is not None and digest != trusted_sha256:
            raise ValueError("Candidate ZIP differs from the supplied trusted digest.")
        if expected.read(256) != f"{digest}  {portable.name}\n".encode("ascii"):
            raise ValueError("portable ZIP SHA-256 or sidecar filename does not match")
        stream.seek(0)
        with zipfile.ZipFile(stream) as source:
            names = validate_entry_list(source.infolist())
            if source.getinfo("SHA256SUMS.txt").file_size > 1024 * 1024:
                raise ValueError("portable SHA-256 manifest is too large")
            checksums = manifest(source.read("SHA256SUMS.txt").decode("ascii"))
            if checksums.keys() != names - {"SHA256SUMS.txt"}:
                raise ValueError("portable SHA-256 manifest does not name the exact payload")
            if source.getinfo("BUILD.txt").file_size > 64 * 1024:
                raise ValueError("portable build record is too large")
            build = read_portable_member(source, "BUILD.txt", checksums["BUILD.txt"]).decode("utf-8").splitlines()
            if (not build or build[0] != f"VK Display {version} | Windows x64 portable"
                    or [row for row in build if row.startswith("Source commit: ")]
                        != [f"Source commit: {expected_revision}"]
                    or [row for row in build if row.startswith("Target: ")] not in
                        [["Target: x86_64-pc-windows-msvc"], ["Target: x86_64-pc-windows-gnu"]]):
                raise ValueError("portable build metadata does not match the requested Windows x64 build")

            yield source, checksums, version, digest


def read_portable_member(source, name, digest):
    data = source.read(name)
    if hashlib.sha256(data).hexdigest() != digest:
        raise ValueError(f"portable member SHA-256 mismatch: {name}")
    if name == "portable.flag" and data:
        raise ValueError("portable marker is not empty")
    return data


def stage_payload(portable, expected_revision, payload):
    """Use the existing portable manifest without installing the portable marker."""
    with open_portable(portable, expected_revision) as (source, checksums, version, digest):
        payload.mkdir()
        with zipfile.ZipFile(payload / NOTICES, "w") as materials:
            for name, sha in sorted(checksums.items()):
                data = read_portable_member(source, name, sha)
                if name in (*EXES, "LICENSE"):
                    (payload / name).write_bytes(data)
                elif name.partition("/")[0] in MATERIAL_ROOTS or name == "BUILD.txt":
                    entry = zipfile.ZipInfo(name, date_time=ZIP_TIME)
                    entry.external_attr = 0o100644 << 16
                    materials.writestr(entry, data, compress_type=zipfile.ZIP_DEFLATED)
        for exe in EXES:
            _, imports = check_pe(payload / exe)
            if source.read(f"build-info/{exe}-imports.txt") != ("\n".join(imports) + "\n").encode("ascii"):
                raise ValueError(f"portable import manifest mismatch: {exe}")

    (payload / NOTES).write_text(
        f"VK Display {version} | unsigned Windows x64 per-user first install\n"
        f"Source commit: {expected_revision}\nPortable source SHA-256: {digest}\n\n"
        "This install does not use portable.flag or copy a configuration file.\n"
        "Launch vk-studio.exe manually after closing any other copy, including its tray daemon.\n"
        "The installed edition uses %APPDATA%\\vk-display\\config.toml when run.\n"
        "The matching source, licenses and build information are in SOURCE-AND-NOTICES.zip.\n",
        encoding="utf-8",
        newline="\r\n",
    )
    return version


def ownership_footprint(hashes):
    line = "".join(f"{hashes[name]}  {name}\n" for name in sorted(hashes))
    return hashlib.sha256(line.encode("ascii")).hexdigest()


def write_ownership_include(work):
    """Bind the uninstaller's fixed file list to the exact staged build bytes."""
    hashes = {}
    rows = [f'!define OWNED_MAX_FILE_BYTES {MAX_OWNED_FILE}']
    for key, name in OWNED_PAYLOAD:
        member = work / "payload" / name
        if not 1 <= member.stat().st_size <= MAX_OWNED_FILE:
            raise ValueError(f"installed member is empty or exceeds the ownership limit: {name}")
        with member.open("rb") as stream:
            hashes[name] = hashlib.file_digest(stream, "sha256").hexdigest()
        rows.append(f'!define OWNED_{key} "{hashes[name]}"')
    rows.append(f'!define OWNED_FOOTPRINT "{ownership_footprint(hashes)}"')
    (work / "owned-build.nsh").write_bytes(("\n".join(rows) + "\n").encode("ascii"))


def compile_setup(work, version, nsis):
    script = "install_per_user.nsi"
    shutil.copyfile(Path(__file__).with_name(script), work / script)
    shutil.copyfile(Path(__file__).with_name("owned_windows_files.nsh"), work / "owned_windows_files.nsh")
    write_ownership_include(work)
    subprocess.run([nsis, "-V3", "-WX", f"-DINSTALLER_VERSION={version}", script],
                   cwd=work, check=True)
    setup = work / "vk-display-setup.exe"
    with setup.open("rb") as stream:
        head = stream.read(256 * 1024)
    if not head.startswith(b"MZ") or b"asInvoker" not in head:
        raise ValueError("NSIS output is missing the standard-user Windows manifest")
    return setup


def publish(setup, folder, version):
    name = f"vk-display-v{version}-windows-x64-setup.exe"
    folder.mkdir(parents=True, exist_ok=True)
    target = folder / name
    sidecar = target.with_suffix(".exe.sha256")
    if target.exists() or sidecar.exists() or target.is_symlink() or sidecar.is_symlink():
        raise FileExistsError("setup output already exists; choose a new output folder")
    with setup.open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
        stream.seek(0)
        with target.open("xb") as out:
            shutil.copyfileobj(stream, out)
    with sidecar.open("xb") as out:
        out.write(f"{digest}  {name}\n".encode("ascii"))
    print(f"Built {target.name} (unsigned, first install only): {digest}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--portable-zip", required=True, type=Path)
    parser.add_argument("--revision", required=True, help="exact source commit of the trusted portable build")
    parser.add_argument("--output-dir", default=Path("dist"), type=Path)
    parser.add_argument("--makensis", default="makensis", help="trusted local NSIS compiler executable")
    parser.add_argument("--verify-only", action="store_true", help="stage and verify the payload without compiling")
    args = parser.parse_args()
    try:
        with tempfile.TemporaryDirectory(prefix="vk-setup-") as tmp:
            work = Path(tmp)
            version = stage_payload(args.portable_zip, args.revision, work / "payload")
            if args.verify_only:
                print(f"Verified VK Display {version} payload; no installer compiled.")
                return
            nsis = shutil.which(args.makensis)
            if nsis is None:
                raise ValueError("makensis not found (install NSIS 3.11 or provide its path)")
            publish(compile_setup(work, version, str(Path(nsis).resolve())), args.output_dir, version)
    except (OSError, ValueError, zipfile.BadZipFile, subprocess.CalledProcessError) as error:
        parser.exit(1, f"Installer build failed: {error}\n")


if __name__ == "__main__":
    main()
