#!/usr/bin/env python3
"""Print a Windows per-user upgrade/rollback plan. No changes are applied."""

import argparse
from dataclasses import dataclass
import hashlib
import os
from pathlib import Path, PureWindowsPath
import re
import shutil
import sys
import stat
import zipfile
import zlib

if __name__ == "__main__":
    sys.dont_write_bytecode = True

from package_installer import (
    EXES, MAX_OWNED_FILE, NOTES, OWNED_PAYLOAD, REVISION, open_portable,
    ownership_footprint, read_portable_member,
)
from package_portable import check_pe_data
from upgrade_preflight import (
    Blocked, CONFIG, MARKER, WindowsMetadata, directory_identity,
    regular_file_present, windows_path,
)


UNINSTALL_KEY = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\VK Display per-user"
UNINSTALLER = "vk-display-uninstall.exe"
PAYLOAD_NAMES = tuple(name for _, name in OWNED_PAYLOAD)
BACKUP_NAMES = (*PAYLOAD_NAMES, UNINSTALLER)
SHA256 = re.compile(r"[0-9a-f]{64}")
VERSION = re.compile(r"(0|[1-9][0-9]{0,4})\.(0|[1-9][0-9]{0,4})\.(0|[1-9][0-9]{0,4})")
INSTALL_NAME = re.compile(r"VK Display(?: [A-Za-z0-9 _-]+)?", re.IGNORECASE | re.ASCII)
BACKUP_NAME = re.compile(r"VK Display Backup(?: [A-Za-z0-9 _-]+)?", re.IGNORECASE | re.ASCII)


@dataclass(frozen=True)
class Registration:
    location: str
    version: str
    footprint: str
    uninstaller_digest: str
    uninstall_string: str


@dataclass(frozen=True)
class FileProof:
    digest: str
    size: int
    notes: bytes = b""


@dataclass(frozen=True)
class Candidate:
    version: str
    revision: str
    digest: str
    expanded_size: int
    direct_hashes: dict[str, str]


@dataclass(frozen=True)
class UpgradePlan:
    target: PureWindowsPath
    backup: PureWindowsPath
    config: PureWindowsPath
    current_version: str
    current_revision: str
    candidate: Candidate
    old_files: dict[str, FileProof]
    space_check: int

    def describe(self):
        report = [
            "PLAN ONLY: no backup, replacement, rollback, registry change or process action was performed.",
            f"Registered install: {self.target}",
            f"Installed: {self.current_version} ({self.current_revision})",
            f"Candidate: {self.candidate.version} ({self.candidate.revision})",
            f"Verified portable SHA-256: {self.candidate.digest}",
            f"Proposed new same-volume backup directory: {self.backup}",
            f"Free-space snapshot passed the preliminary estimate ({self.space_check} bytes); not reserved.",
            f"Keep the configuration in place: {self.config} (contents were not read).",
            "A future backup would copy only these verified files and preserve the matching uninstall registration:",
        ]
        report.extend(f"  {name}  {proof.size} bytes  SHA-256 {proof.digest}"
                      for name, proof in self.old_files.items())
        report.append("Direct candidate files:")
        for name, digest in self.candidate.direct_hashes.items():
            change = "unchanged" if digest == self.old_files[name].digest else "changed"
            report.append(f"  {name}  {change}  SHA-256 {digest}")
        report.extend((
            "The matching notes, source notices and replacement uninstaller must be built and verified separately.",
            "A future upgrade would verify a complete backup before switching any owned files or registration.",
            "If a later switch failed, restore those same owned files and the matching registration from that verified backup.",
            "Do not move unknown files or configuration. Process locks, actual installation and rollback remain untested.",
        ))
        return "\n".join(report)


def inspect_candidate(portable, revision, expected_digest):
    expected_digest = expected_digest.lower()
    if not SHA256.fullmatch(expected_digest):
        raise Blocked("Supply the independently obtained 64-digit SHA-256 of the candidate ZIP.")
    with open_portable(portable, revision, trusted_sha256=expected_digest) as (source, checksums, version, digest):
        for name, expected in sorted(checksums.items()):
            if name in (*EXES, "LICENSE") and not 1 <= source.getinfo(name).file_size <= MAX_OWNED_FILE:
                raise Blocked(f"Candidate install file is empty or exceeds the ownership limit: {name}")
            data = read_portable_member(source, name, expected)
            if name in EXES:
                _, imports = check_pe_data(data, name)
                import_name = f"build-info/{name}-imports.txt"
                if read_portable_member(source, import_name, checksums[import_name]) != ("\n".join(imports) + "\n").encode("ascii"):
                    raise Blocked(f"Candidate portable import record differs from its PE: {name}")
        return Candidate(version, revision, digest, sum(e.file_size for e in source.infolist()),
                         {name: checksums[name] for name in (*EXES, "LICENSE")})


def version_number(text):
    match = VERSION.fullmatch(text)
    if not match:
        raise Blocked("Only three-part stable numbered versions are supported by this plan.")
    return tuple(map(int, match.groups()))


def overlaps(a, b):
    return a[:len(b)] == b or b[:len(a)] == a


class WindowsPlanningAccess(WindowsMetadata):
    """Ordinary metadata, a single HKCU key, and read-only owned files."""

    def registration(self):
        import winreg
        fields = ("InstallLocation", "DisplayVersion", "OwnedFootprintSha256",
                  "UninstallerSha256", "UninstallString")
        try:
            with winreg.OpenKey(winreg.HKEY_CURRENT_USER, UNINSTALL_KEY, 0,
                               winreg.KEY_QUERY_VALUE | winreg.KEY_WOW64_64KEY) as key:
                values = [winreg.QueryValueEx(key, field) for field in fields]
        except FileNotFoundError as error:
            raise Blocked("No complete REL-3a ownership registration; do not upgrade in place.") from error
        if any(kind != winreg.REG_SZ or not isinstance(value, str) for value, kind in values):
            raise Blocked("The existing uninstall registration does not have the expected string fields.")
        return Registration(*(value for value, _ in values))

    def read_owned(self, path, *, notes=False):
        with Path(path).open("rb") as stream:
            before = os.fstat(stream.fileno())
            limit = 4096 if notes else MAX_OWNED_FILE
            attrs = getattr(before, "st_file_attributes", 0)
            if (not stat.S_ISREG(before.st_mode) or not 1 <= before.st_size <= limit
                    or attrs & (stat.FILE_ATTRIBUTE_REPARSE_POINT | stat.FILE_ATTRIBUTE_OFFLINE |
                                0x00040000 | 0x00400000)):
                raise Blocked(f"Owned file is not an ordinary supported local file: {path.name}")
            if notes:
                contents = stream.read(limit + 1)
                digest = hashlib.sha256(contents).hexdigest()
                if len(contents) != before.st_size:
                    raise Blocked(f"Owned file changed during the plan: {path.name}")
            else:
                contents = b""
                h = hashlib.sha256()
                count = 0
                while block := stream.read(1024 * 1024):
                    count += len(block)
                    if count > limit:
                        raise Blocked(f"Owned file grew beyond the ownership limit: {path.name}")
                    h.update(block)
                if count != before.st_size:
                    raise Blocked(f"Owned file changed during the plan: {path.name}")
                digest = h.hexdigest()
            after = os.fstat(stream.fileno())
            if (before.st_size, before.st_mtime_ns) != (after.st_size, after.st_mtime_ns):
                raise Blocked(f"Owned file changed during the plan: {path.name}")
            return FileProof(digest, before.st_size, contents)

    def free_bytes(self, path):
        return shutil.disk_usage(path).free


def plan_upgrade(target_text, backup_text, new_text, revision, expected_digest,
                 localappdata, appdata, fs, candidate_reader=inspect_candidate):
    """No execution. Filesystem and registry adapters permit deterministic fixtures."""
    if not localappdata or not appdata:
        raise Blocked("LOCALAPPDATA and APPDATA must be available for the intended Windows user.")
    target = windows_path(target_text, "Installed directory")
    backup = windows_path(backup_text, "Backup directory")
    candidate_zip = windows_path(new_text, "Candidate ZIP")
    programs = windows_path(localappdata, "LOCALAPPDATA") / "Programs"
    profile = windows_path(appdata, "APPDATA") / "vk-display"
    if (target.parent != programs or not INSTALL_NAME.fullmatch(target.name)
            or len(target.name) > 64 or len(str(target)) > 220):
        raise Blocked("Select the registered VK Display folder directly under local Programs.")
    if (backup.parent != programs or not BACKUP_NAME.fullmatch(backup.name)
            or len(backup.name) > 64 or len(str(backup)) > 220 or backup == target):
        raise Blocked("Choose a new direct sibling named 'VK Display Backup' (or add a distinct suffix).")
    volume = fs.volume(target.drive)
    target_id, target_exists = directory_identity(fs, target, volume)
    if not target_exists:
        raise Blocked("The registered installation directory does not exist.")
    backup_id, backup_exists = directory_identity(fs, backup, fs.volume(backup.drive))
    if backup_exists or target_id[0] != backup_id[0] or overlaps(target_id, backup_id):
        raise Blocked("The backup must be a new directory on the same direct local volume.")
    profile_id, _ = directory_identity(fs, profile, fs.volume(profile.drive))
    if overlaps(target_id, profile_id) or overlaps(backup_id, profile_id):
        raise Blocked("The program/backup directory overlaps the per-user profile.")

    reg = fs.registration()
    if not SHA256.fullmatch(reg.footprint.lower()) or not SHA256.fullmatch(reg.uninstaller_digest.lower()):
        raise Blocked("Existing registration has no verified REL-3a ownership digests.")
    uninstall_path = target / UNINSTALLER
    if (windows_path(reg.location, "Registered installation") != target
            or reg.uninstall_string.casefold() != f'"{uninstall_path}"'.casefold()):
        raise Blocked("The existing registration does not match this selected installation.")
    old_version = version_number(reg.version)
    if fs.kind(target / MARKER) is not None or fs.kind(target / CONFIG) is not None:
        raise Blocked("Found portable.flag or config.toml beside the executables; do not upgrade here.")

    proof = {}
    for name in BACKUP_NAMES:
        member = target / name
        if not regular_file_present(fs, member):
            raise Blocked(f"Existing owned file is missing: {name}")
        proof[name] = fs.read_owned(member, notes=(name == NOTES))
    if (ownership_footprint({name: proof[name].digest for name in PAYLOAD_NAMES}) != reg.footprint.lower()
            or proof[UNINSTALLER].digest != reg.uninstaller_digest.lower()):
        raise Blocked("Existing files do not match the registered ownership footprint; do not overwrite them.")
    current_notes = proof[NOTES].notes.decode("utf-8").splitlines()
    if (len(current_notes) < 3 or current_notes[0] != f"VK Display {reg.version} | unsigned Windows x64 per-user first install"
            or not current_notes[1].startswith("Source commit: ")
            or not REVISION.fullmatch(current_notes[1].removeprefix("Source commit: "))
            or not current_notes[2].startswith("Portable source SHA-256: ")
            or not SHA256.fullmatch(current_notes[2].removeprefix("Portable source SHA-256: "))):
        raise Blocked("The verified first-install notes do not match the registered version or build identity.")
    old_revision = current_notes[1].removeprefix("Source commit: ")

    candidate_parent, exists = directory_identity(fs, candidate_zip.parent, fs.volume(candidate_zip.drive))
    if not exists or any(candidate_parent[:len(item)] == item
                         for item in (target_id, backup_id, profile_id)):
        raise Blocked("Choose a trusted candidate ZIP outside the install, planned backup and profile.")
    if not regular_file_present(fs, candidate_zip) or not regular_file_present(fs, candidate_zip.with_suffix(".zip.sha256")):
        raise Blocked("Both candidate ZIP and its exact .zip.sha256 sidecar must be ordinary local files.")
    candidate = candidate_reader(Path(candidate_zip), revision, expected_digest)
    if version_number(candidate.version) <= old_version:
        raise Blocked("The candidate must be newer. Same-version replacement and downgrades are not planned.")
    if candidate.revision == old_revision:
        raise Blocked("The candidate repeats the installed source revision.")
    space = sum(file.size for file in proof.values()) + 2 * candidate.expanded_size + 1024 * 1024
    if fs.free_bytes(programs) < space:
        raise Blocked("Not enough free space for the estimated backup and candidate staging.")
    return UpgradePlan(target, backup, profile / CONFIG, reg.version, old_revision,
                       candidate, proof, space)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("target", "backup", "portable-zip", "revision", "sha256"):
        parser.add_argument("--" + option, required=True)
    args = parser.parse_args()
    if os.name != "nt":
        parser.exit(2, "BLOCKED: the installed-edition plan requires Windows.\n")
    try:
        plan = plan_upgrade(args.target, args.backup, args.portable_zip, args.revision, args.sha256,
                            os.environ.get("LOCALAPPDATA"), os.environ.get("APPDATA"),
                            WindowsPlanningAccess())
    except (Blocked, ValueError, zipfile.BadZipFile, NotImplementedError, zlib.error) as error:
        parser.exit(2, f"BLOCKED: {error}\n")
    except OSError as error:
        code = getattr(error, "winerror", None) or error.errno
        parser.exit(2, f"BLOCKED: could not verify the required local paths/files (OS error {code}).\n")
    print(plan.describe())


if __name__ == "__main__":
    main()
