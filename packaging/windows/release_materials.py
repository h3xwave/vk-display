#!/usr/bin/env python3
"""Check a staged VK Display release's names and SHA-256, without publishing."""
import argparse
import hashlib
import os
from pathlib import Path, PureWindowsPath
import re
import stat
import sys

if __name__ == "__main__":
    # Keep the CLI read-only even when the operator omits Python's -B flag.
    sys.dont_write_bytecode = True

from upgrade_preflight import Blocked, WindowsMetadata, directory_identity, windows_path


SUMS = "SHA256SUMS"
NOTES = "RELEASE_NOTES.md"
MAX_ARCHIVE = 1024**3
MAX_NOTES = 256 * 1024
MAX_SUMS = 8192
MAX_DIRECTORY_ENTRIES = 1024
CHUNK = 1024 * 1024
CORE_NUMBER = r"(?:0|[1-9][0-9]*)"
DOT_IDS = r"[a-zA-Z0-9-]+(?:\.[a-zA-Z0-9-]+)*"
VERSION = re.compile(
    rf"{CORE_NUMBER}\.{CORE_NUMBER}\.{CORE_NUMBER}(?:-({DOT_IDS}))?(?:\+{DOT_IDS})?"
)
SUM_LINE = re.compile(r"([0-9a-fA-F]{64}) [ *]([A-Za-z0-9][A-Za-z0-9._+-]*)")


class MaterialError(ValueError):
    """A required item is missing or inconsistent."""


class PathError(ValueError):
    """The chosen input is not a stable ordinary local file or directory."""


def version_tag(value):
    number = value.removeprefix("v")
    match = VERSION.fullmatch(number) if len(number) <= 64 else None
    if not match or (
        match[1] and any(
            part.isdigit() and len(part) > 1 and part[0] == "0" for part in match[1].split(".")
        )
    ):
        raise argparse.ArgumentTypeError("use an explicit version such as v0.2.0 or v0.2.0-rc.1")
    return "v" + number


def names_for(tag):
    prefix = f"vk-display-{tag}-windows-x64"
    return f"{prefix}-setup.exe", f"{prefix}-portable.zip", NOTES


def fingerprint(info):
    return (info.st_dev, info.st_ino, info.st_mode, info.st_size,
            info.st_mtime_ns, info.st_ctime_ns)


class CandidateDirectory:
    """Read only the exact release filenames from a trusted, stable directory."""

    def __init__(self, supplied):
        if ".." in supplied.parts or str(supplied).startswith(("//", "\\\\")):
            raise PathError("choose an ordinary local candidate directory, not an indirect path")
        self.path = supplied.absolute()
        if self.path == Path(self.path.anchor):
            raise PathError("choose a dedicated candidate directory, not a filesystem root")
        self.windows = None
        if sys.platform == "win32":
            try:
                self.windows = WindowsMetadata()
                win = windows_path(str(self.path), "Candidate directory")
                volume = self.windows.volume(win.drive)
                _, found = directory_identity(self.windows, win, volume)
                if not found:
                    raise PathError("candidate directory does not exist")
            except Blocked:
                raise PathError("choose a directly mapped local directory without reparse points") from None
        else:
            for component in reversed((self.path, *self.path.parents)):
                if not stat.S_ISDIR(component.lstat().st_mode):
                    raise PathError("candidate directory or a parent is not an ordinary directory")
        self.directory_stamp = fingerprint(self.path.lstat())
        self.files = {}

    def available(self, expected):
        """Ensure real spelling on case-insensitive filesystems without reading other files."""
        lower = {name.casefold(): name for name in expected}
        found = set()
        with os.scandir(self.path) as entries:
            for index, entry in enumerate(entries):
                if index >= MAX_DIRECTORY_ENTRIES:
                    raise PathError("choose a dedicated directory with no more than 1024 entries")
                canonical = lower.get(entry.name.casefold())
                if canonical is None:
                    continue
                if entry.name != canonical:
                    raise MaterialError(f"incorrect filename spelling: expected {canonical}")
                found.add(canonical)
        return found

    def file_status(self, name):
        path = self.path / name
        if self.windows is not None and self.windows.kind(PureWindowsPath(path)) != "file":
            raise PathError(f"{name}: expected an ordinary local file, not a link or cloud placeholder")
        info = path.lstat()
        if not stat.S_ISREG(info.st_mode):
            raise PathError(f"{name}: expected an ordinary non-linked file")
        return info

    def read(self, name, limit, *, digest_only=False):
        before = self.file_status(name)
        if not 0 < before.st_size <= limit:
            raise MaterialError(f"{name}: empty or exceeds its {limit}-byte limit")
        flags = (os.O_RDONLY | getattr(os, "O_BINARY", 0)
                 | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0))
        fd = os.open(self.path / name, flags)
        with os.fdopen(fd, "rb") as source:
            mark = fingerprint(before)
            if fingerprint(os.fstat(source.fileno())) != mark:
                raise PathError(f"{name}: changed before reading; restage and retry")
            if digest_only:
                digest = hashlib.sha256()
                total = 0
                for chunk in iter(lambda: source.read(CHUNK), b""):
                    total += len(chunk)
                    if total > before.st_size:
                        raise PathError(f"{name}: grew while reading; restage and retry")
                    digest.update(chunk)
                result = digest.hexdigest()
            else:
                result = source.read(limit + 1)
                total = len(result)
            if total != before.st_size or fingerprint(os.fstat(source.fileno())) != mark:
                raise PathError(f"{name}: changed while reading; restage and retry")
        self.files[name] = mark
        return result

    def ensure_stable(self):
        if fingerprint(self.path.lstat()) != self.directory_stamp or any(
            fingerprint(self.file_status(name)) != mark for name, mark in self.files.items()
        ):
            raise PathError("candidate files changed during verification; restage and retry")


def manifest(data, expected, label):
    try:
        lines = data.decode("ascii").splitlines()
    except UnicodeDecodeError:
        raise MaterialError(f"{label}: expected an ASCII SHA-256 list") from None
    result = {}
    for line in lines:
        row = SUM_LINE.fullmatch(line)
        if not row:
            raise MaterialError(f"{label}: invalid checksum line")
        digest, name = row.groups()
        if name not in expected or name in result:
            raise MaterialError(f"{label}: unexpected name or repeated entry")
        result[name] = digest.lower()
    if result.keys() != expected:
        raise MaterialError(f"{label}: missing {', '.join(sorted(expected - result.keys()))}")
    return result


def check(supplied, tag):
    directory = CandidateDirectory(supplied)
    binaries = names_for(tag)
    required = {*binaries, SUMS}
    sidecars = {f"{name}.sha256": name for name in binaries[:2]}
    found = directory.available(required | sidecars.keys())
    missing = required - found
    if missing:
        raise MaterialError("missing: " + ", ".join(sorted(missing)))

    listed = manifest(directory.read(SUMS, MAX_SUMS), set(binaries), SUMS)
    notes = directory.read(NOTES, MAX_NOTES)
    try:
        lines = [line.strip() for line in notes.decode("utf-8-sig").splitlines() if line.strip()]
    except UnicodeDecodeError:
        raise MaterialError(f"{NOTES}: expected UTF-8 release notes") from None
    if len(lines) < 2 or lines[0] != f"# VK Display {tag}":
        raise MaterialError(f"{NOTES}: start with '# VK Display {tag}' and include a notes body")

    observed = {NOTES: hashlib.sha256(notes).hexdigest()}
    for name in binaries[:2]:
        observed[name] = directory.read(name, MAX_ARCHIVE, digest_only=True)
    for name, digest in observed.items():
        if listed[name] != digest:
            raise MaterialError(f"{name}: SHA-256 does not match {SUMS}")
    sidecar_count = 0
    for name, expected in sidecars.items():
        if name in found:
            single = manifest(directory.read(name, MAX_SUMS), {expected}, name)
            if single[expected] != observed[expected]:
                raise MaterialError(f"{name}: SHA-256 disagrees with the candidate and {SUMS}")
            sidecar_count += 1
    directory.ensure_stable()
    return observed, sidecar_count


def trust_pending():
    print("SIGNING: UNVERIFIED; confirm publisher, trusted signature and timestamp separately.")
    print("CI: UNVERIFIED; confirm a trusted result for this exact revision and artifact digests.")
    print("NATIVE ACCEPTANCE: UNVERIFIED; confirm installation and applicable physical tests separately.")
    print("No release approval or publishing action. Hashes and filenames are not signatures.")


def main(argv=None):
    parser = argparse.ArgumentParser(
        description=__doc__, epilog="Exit 0: material names and hashes match only; "
        "1: missing or inconsistent materials; 2: invalid or inaccessible input. "
        "No signature, CI, or acceptance result is verified.",
    )
    parser.add_argument("--directory", type=Path, required=True, help="trusted, local staging directory")
    parser.add_argument("--version", type=version_tag, required=True, help="explicit release version or v-tag")
    args = parser.parse_args(argv)
    try:
        verified, sidecars = check(args.directory, args.version)
    except MaterialError as error:
        print(f"MATERIALS BLOCKED: {error}", file=sys.stderr)
        trust_pending()
        return 1
    except (PathError, OSError) as error:
        reason = f"local input unavailable (OS error {error.errno})" if isinstance(error, OSError) else str(error)
        print(f"MATERIALS NOT CHECKED: {reason}", file=sys.stderr)
        trust_pending()
        return 2
    print(f"MATERIALS MATCH: {args.version}; hashes matched: {len(verified)}; sidecars matched: {sidecars}.")
    for name, digest in sorted(verified.items()):
        print(f"{digest}  {name}")
    trust_pending()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
