#!/usr/bin/env python3
"""Check an existing VK Display setup offline. Never run it or start a sandbox."""
import argparse
from dataclasses import dataclass
import hashlib
import os
from pathlib import Path, PureWindowsPath
import re
import shutil
import stat
import struct
import subprocess
import tempfile
import xml.etree.ElementTree as ET
import zipfile

from package_installer import EXES, MAX_ARCHIVE, NOTES, NOTICES, stage_payload


PLUGIN = "$PLUGINSDIR/System.dll"
APPLICATION = {*EXES, "LICENSE", NOTES, NOTICES}
GUEST_INPUT = r"C:\VKDisplaySmokeInput"
CHECKLIST = """VK Display — first-install smoke in a disposable Windows guest only.

1. Confirm you are looking at the Windows Sandbox guest, not the host desktop.
   This kit does not launch Setup. Do not open the EXE outside the guest.
2. In the guest, compare Setup's SHA-256 with the included sidecar before running it.
   Optional: in the guest only, place a harmless marker in a scratch portable
   folder and a sentinel at the guest %APPDATA%\\vk-display\\config.toml.
   Never copy settings from the real user profile.
3. Open Setup from C:\\VKDisplaySmokeInput inside the guest. Refuse elevation.
   Try an already present or portable folder: Setup should refuse to reuse it.
   Then select a new folder under the guest's %LOCALAPPDATA%\\Programs,
   such as VK Display Smoke, and finish.
4. Confirm both EXEs are in that folder and portable.flag is not. Check Programs
   and Features for the current-user entry and verify the two optional sentinels
   are unchanged. Studio and the daemon should not have been started by Setup.
   A second attempt without removing the installation should be refused.
5. Close the guest without copying guest changes back. This plan does not test
   app launch, USB, rollback, upgrade, uninstall or Authenticode.
"""


@dataclass(frozen=True)
class CheckedSetup:
    path: Path
    sha256: str
    material_count: int
    manifest_languages: int = 0


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def process_manifest_xml(path):
    """Return bounded RT_MANIFEST/#1 language resources, following PE RVAs."""
    with path.open("rb") as stream:
        stream.seek(0, os.SEEK_END)
        file_size = stream.tell()

        def read_at(offset, size):
            if offset < 0 or size < 0 or offset + size > file_size:
                raise ValueError("setup PE read is out of bounds")
            stream.seek(offset)
            data = stream.read(size)
            if len(data) != size:
                raise ValueError("setup PE changed during reading")
            return data

        header = read_at(0, 64)
        if header[:2] != b"MZ":
            raise ValueError("setup is not a Windows PE")
        pe_offset, = struct.unpack_from("<I", header, 60)
        head = read_at(pe_offset, 24)
        if head[:4] != b"PE\0\0":
            raise ValueError("setup has no Windows PE header")
        machine, count = struct.unpack_from("<HH", head, 4)
        optional_size, = struct.unpack_from("<H", head, 20)
        if machine not in (0x14C, 0x8664) or not (1 <= count <= 96 and 2 <= optional_size <= 1024):
            raise ValueError("setup PE architecture or section table is unexpected")
        optional = read_at(pe_offset + 24, optional_size)
        magic, = struct.unpack_from("<H", optional)
        if (machine, magic) not in ((0x14C, 0x10B), (0x8664, 0x20B)):
            raise ValueError("setup PE architecture and optional header do not match")
        directory_table = {0x10B: 96, 0x20B: 112}[magic]
        if len(optional) < directory_table + 24:
            raise ValueError("setup has no PE resource directory")
        directories, = struct.unpack_from("<I", optional, directory_table - 4)
        if directories < 3:
            raise ValueError("setup has no PE resource directory")
        resource_rva, resource_size = struct.unpack_from("<II", optional, directory_table + 16)
        if not resource_rva or not 16 <= resource_size <= 1024 * 1024:
            raise ValueError("setup PE resource directory is missing or too large")
        table = read_at(pe_offset + 24 + optional_size, 40 * count)
        mappings = []
        for at in range(0, len(table), 40):
            virtual_size, virtual_rva, raw_size, raw_at = struct.unpack_from("<IIII", table, at + 8)
            delta = resource_rva - virtual_rva
            if delta >= 0 and delta + resource_size <= min(raw_size, virtual_size or raw_size):
                mappings.append(raw_at + delta)
        if len(mappings) != 1 or mappings[0] < pe_offset + 24 + optional_size + len(table):
            raise ValueError("setup PE resource RVA has no unique file mapping")
        resource = read_at(mappings[0], resource_size)

    def inside(at, size):
        if at < 0 or size < 0 or at + size > len(resource):
            raise ValueError("setup PE resource entry is out of bounds")
        return resource[at:at + size]

    flag = 0x80000000
    records = []

    def overlaps_record(at, size):
        return any(at < end and start < at + size for start, end in records)

    def fixed_record(at, size):
        data = inside(at, size)
        if at % 4 or overlaps_record(at, size):
            raise ValueError("setup PE resource records are unaligned or overlap")
        records.append((at, at + size))
        return data

    def numeric_entries(at, *, languages=False):
        named, numbered = struct.unpack_from("<HH", inside(at, 16), 12)
        if named + numbered > 512 or (languages and (named or not 1 <= numbered <= 64)):
            raise ValueError("setup PE resource directory or process manifest languages are invalid")
        rows = fixed_record(at, 16 + 8 * (named + numbered))
        for name, _ in struct.iter_unpack("<II", rows[16:16 + 8 * named]):
            if not name & flag:
                raise ValueError("setup PE named resource entries are not strings")
            offset = name & ~flag
            length, = struct.unpack("<H", inside(offset, 2))
            if offset % 2 or not length:
                raise ValueError("setup PE resource name string is invalid")
            inside(offset + 2, 2 * length)
        result = {}
        previous = -1
        for ident, pointer in struct.iter_unpack("<II", rows[16 + 8 * named:]):
            # Win32 integer resource IDs and the selected language IDs are
            # 16-bit integers. They are sorted, and distinct, in this partition.
            if ident > 0xFFFF or ident <= previous:
                raise ValueError("setup PE numeric resource IDs are invalid or not strictly ordered")
            result[ident] = pointer
            previous = ident
        return result

    def directory_entry(at, ident):
        pointer = numeric_entries(at).get(ident, 0)
        if not pointer & flag:
            raise ValueError("setup has no unique RT_MANIFEST/#1 process manifest")
        return pointer & ~flag

    process = directory_entry(directory_entry(0, 24), 1)  # RT_MANIFEST, process resource #1
    locations = []
    for at in numeric_entries(process, languages=True).values():
        if at & flag:
            raise ValueError("setup process manifest language has no data record")
        rva, size, _, _ = struct.unpack("<IIII", fixed_record(at, 16))
        if not 1 <= size <= 64 * 1024:
            raise ValueError("setup process manifest XML is missing or too large")
        locations.append((rva - resource_rva, size))
    manifests = []
    for at, size in locations:
        if overlaps_record(at, size):
            raise ValueError("setup process manifest XML overlaps a PE resource record")
        manifests.append(inside(at, size))
    return manifests

def verify_user_manifest(path):
    ns1 = "{urn:schemas-microsoft-com:asm.v1}"
    ns3 = "{urn:schemas-microsoft-com:asm.v3}"
    direct = "/".join(ns3 + name for name in
                      ("trustInfo", "security", "requestedPrivileges", "requestedExecutionLevel"))
    manifests = process_manifest_xml(path)
    for data in manifests:
        # The Windows manifest is UTF-8 or UTF-16. Refuse DTDs/entities rather
        # than interpreting external or expanded content in a privilege check.
        xml_tokens = data.replace(b"\0", b"").upper()
        if b"<!DOCTYPE" in xml_tokens or b"<!ENTITY" in xml_tokens:
            raise ValueError("setup process manifest XML must not contain a DTD or entities")
        try:
            root = ET.fromstring(data)
        except (ET.ParseError, LookupError) as error:
            raise ValueError("setup process manifest XML is malformed") from error
        if root.tag != ns1 + "assembly" or root.get("manifestVersion") != "1.0":
            raise ValueError("setup process manifest XML must have an asm.v1 assembly with manifestVersion=1.0")
        children = list(root)
        if children and children[0].tag == ns1 + "noInherit":
            children = children[1:]
        identities = root.findall(ns1 + "assemblyIdentity")
        if len(identities) != 1 or not children or children[0] is not identities[0]:
            raise ValueError("setup process manifest XML must have one leading assemblyIdentity")
        identity = identities[0]
        name, version = identity.get("name", ""), identity.get("version", "")
        if (not name or name != name.strip() or identity.get("type") != "win32"
                or not re.fullmatch(r"[0-9]{1,5}(?:\.[0-9]{1,5}){3}", version)
                or any(int(part) > 65535 for part in version.split("."))
                or len(identity) or (identity.text or "").strip()):
            raise ValueError("setup process manifest XML has an invalid assemblyIdentity")

        actual = root.findall(direct)
        declarations = [elem for elem in root.iter() if elem.tag.rsplit("}", 1)[-1] == "requestedExecutionLevel"]
        if (not len(actual) == len(declarations) == 1
                or actual != declarations or actual[0].get("level") != "asInvoker"
                or actual[0].get("uiAccess") != "false"):
            raise ValueError("setup RT_MANIFEST/#1 does not consistently declare asInvoker and uiAccess=false")
    return len(manifests)


def listed_files(output):
    header, separator, details = ("\n" + output).partition("\n----------\n")
    if not separator or "Type = Nsis" not in header.splitlines():
        raise ValueError("expected a 7-Zip listing of an NSIS setup")
    return [line[7:].replace("\\", "/") for line in details.splitlines()
            if line.startswith("Path = ")]


def check_file_list(listed):
    if len(listed) != len(set(listed)) or set(listed) != APPLICATION | {PLUGIN}:
        raise ValueError("unexpected, missing or duplicate files in setup payload")


def run_7zip(executable, *args):
    result = subprocess.run([executable, *args], stdin=subprocess.DEVNULL, capture_output=True,
                            encoding="utf-8", errors="replace", timeout=120)
    if result.returncode:
        message = result.stderr.strip() or result.stdout.strip()
        raise ValueError(f"7-Zip {args[0]} failed: {message[-350:]}")
    return result.stdout


def extracted_files(root):
    def checked_mode(item):
        meta = item.lstat()
        if getattr(meta, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT:
            raise ValueError("unexpected extracted reparse point")
        return meta.st_mode

    names = []
    for item in root.iterdir():
        mode = checked_mode(item)
        if stat.S_ISREG(mode):
            names.append(item.name)
        elif item.name == "$PLUGINSDIR" and stat.S_ISDIR(mode):
            for plugin in item.iterdir():
                if not stat.S_ISREG(checked_mode(plugin)):
                    raise ValueError("unexpected extracted NSIS plugin entry")
                names.append(plugin.relative_to(root).as_posix())
        else:
            raise ValueError("unexpected extracted directory or non-regular file")
    return names


def compare_materials(actual, expected):
    with zipfile.ZipFile(actual) as found, zipfile.ZipFile(expected) as approved:
        records = found.namelist()
        if len(set(records)) != len(records) or set(records) != set(approved.namelist()):
            raise ValueError("setup source and notices list differs from the portable build")
        for name in records:
            if (found.getinfo(name).file_size != approved.getinfo(name).file_size
                    or found.read(name) != approved.read(name)):
                raise ValueError(f"setup source or notice differs from portable build: {name}")
        return len(records)


def verify_setup(setup, portable, revision, seven_zip, work):
    approved = work / "approved"
    version = stage_payload(portable, revision, approved)
    desired = f"vk-display-v{version}-windows-x64-setup.exe"
    if setup.name != desired or not (0 < setup.stat().st_size <= MAX_ARCHIVE):
        raise ValueError("setup filename or size does not match the supported release")
    checksum = digest(setup)
    with setup.with_suffix(".exe.sha256").open("rb") as sidecar:
        if sidecar.read(256) != f"{checksum}  {desired}\n".encode("ascii"):
            raise ValueError("setup SHA-256 or sidecar filename does not match")
    language_count = verify_user_manifest(setup)

    isolated = work / "extracted"
    isolated.mkdir()
    listing = listed_files(run_7zip(seven_zip, "l", "-slt", "-sccUTF-8", "--", str(setup)))
    check_file_list(listing)
    run_7zip(seven_zip, "t", "-sccUTF-8", "--", str(setup))
    run_7zip(seven_zip, "x", "-y", "-sccUTF-8", f"-o{isolated}", "--", str(setup))
    check_file_list(extracted_files(isolated))
    for name in APPLICATION - {NOTICES}:
        if digest(isolated / name) != digest(approved / name):
            raise ValueError(f"setup payload differs from portable build: {name}")
    count = compare_materials(isolated / NOTICES, approved / NOTICES)
    if digest(setup) != checksum:
        raise ValueError("setup changed during verification")
    return CheckedSetup(setup, checksum, count, language_count)


def sandbox_xml(host_input):
    path = PureWindowsPath(host_input)
    if (not path.is_absolute() or not re.fullmatch("[A-Za-z]:", path.drive)
            or len(path.parts) < 2 or ".." in path.parts):
        raise ValueError("Sandbox input must be a dedicated absolute local Windows folder")
    config = ET.Element("Configuration")
    for option in ("Networking", "ClipboardRedirection", "PrinterRedirection",
                   "AudioInput", "VideoInput", "vGPU"):
        ET.SubElement(config, option).text = "Disable"
    ET.SubElement(config, "ProtectedClient").text = "Enable"
    mapping = ET.SubElement(ET.SubElement(config, "MappedFolders"), "MappedFolder")
    ET.SubElement(mapping, "HostFolder").text = str(path)
    ET.SubElement(mapping, "SandboxFolder").text = GUEST_INPUT
    ET.SubElement(mapping, "ReadOnly").text = "true"
    ET.indent(config)
    return ET.tostring(config, encoding="utf-8", xml_declaration=True)


def prepare_sandbox(checked, output):
    if os.name != "nt":
        raise ValueError("generate a .wsb on the Windows host that will explicitly open it")
    output = output.resolve()
    config = sandbox_xml(str(output / "input"))
    return write_sandbox_kit(checked, output, config)


def write_sandbox_kit(checked, output, config):
    host_input = output / "input"
    output.mkdir()  # Never reuse an existing mapping or expose a parent directory.
    host_input.mkdir()
    copied = host_input / checked.path.name
    with checked.path.open("rb") as source, copied.open("xb") as destination:
        shutil.copyfileobj(source, destination)
    if digest(copied) != checked.sha256:
        raise ValueError("setup changed before copying; no Windows Sandbox configuration was written")
    copied.with_suffix(".exe.sha256").write_text(
        f"{checked.sha256}  {copied.name}\n", encoding="ascii", newline="\n"
    )
    (host_input / "CHECKLIST.txt").write_text(CHECKLIST, encoding="utf-8")
    plan = output / "FreshInstallSmoke.wsb"
    plan.write_bytes(config)
    return plan


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--setup", required=True, type=Path, help="trusted setup with its .exe.sha256")
    parser.add_argument("--portable-zip", required=True, type=Path, help="matching trusted portable build with sidecar")
    parser.add_argument("--revision", required=True, help="exact commit used by the portable build")
    parser.add_argument("--seven-zip", default="7z", help="trusted local 7z or 7zz executable")
    parser.add_argument("--sandbox-dir", type=Path, help="Windows only: create a fresh, not launched Sandbox kit")
    args = parser.parse_args()
    if args.sandbox_dir and os.name != "nt":
        parser.error("--sandbox-dir is Windows-only; omit it for offline verification")
    seven_zip = shutil.which(args.seven_zip)
    if not seven_zip:
        parser.exit(1, "Installer smoke failed: trusted 7-Zip executable not found.\n")
    try:
        with tempfile.TemporaryDirectory(prefix="vk-installer-smoke-") as path:
            checked = verify_setup(args.setup.resolve(), args.portable_zip.resolve(), args.revision,
                                   str(Path(seven_zip).resolve()), Path(path))
        print(f"Offline setup smoke passed: RT_MANIFEST/#1 declares asInvoker and uiAccess=false "
              f"({checked.manifest_languages} language resource(s)); SHA-256, application payload "
              f"and {checked.material_count} notices/source records match.")
        if args.sandbox_dir:
            plan = prepare_sandbox(checked, args.sandbox_dir)
            print(f"Prepared {plan}. Open it manually in Windows Sandbox, not the Setup EXE on your host.")
        print("Setup was not run; no Windows installation, upgrade or uninstall result is asserted.")
    except (OSError, ValueError, zipfile.BadZipFile, subprocess.TimeoutExpired) as error:
        parser.exit(1, f"Installer smoke failed: {error}\n")


if __name__ == "__main__":
    main()
