#!/usr/bin/env python3
"""Inspect a proposed Windows VK Display install or upgrade without changing it."""

import argparse
import ctypes
from ctypes import wintypes
from dataclasses import dataclass
import os
from pathlib import PureWindowsPath
import re
import stat


EXES = ("vk-studio.exe", "vk-daemon.exe")
MARKER = "portable.flag"
CONFIG = "config.toml"
EXIT_CODES = {"CLEAR": 0, "REVIEW": 1, "BLOCKED": 2}
DIRECT_LOCAL_VOLUME = re.compile(r"\\Device\\HarddiskVolume[0-9]+", re.IGNORECASE)
RESERVED_NAME = re.compile(r"CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|(?:COM|LPT)[1-9¹²³]")


class Blocked(Exception):
    """The path cannot be assessed, or the proposed layouts conflict."""


@dataclass(frozen=True)
class Result:
    status: str
    detail: str
    config: PureWindowsPath | None = None


def windows_path(value, label):
    path = PureWindowsPath(value)
    if not path.is_absolute() or not re.fullmatch(r"[A-Za-z]:", path.drive):
        raise Blocked(f"{label} must be an absolute Windows path with a local drive letter.")
    for part in path.parts[1:]:
        stem = part.partition(".")[0].rstrip(" ").upper()
        if (part.endswith((".", " ")) or re.search(r'[\x00-\x1f<>:"|?*]', part)
                or RESERVED_NAME.fullmatch(stem)):
            raise Blocked(f"{label} contains a reserved or ambiguous path component.")
        if len(part.encode("utf-16-le", errors="surrogatepass")) > 510:
            raise Blocked(f"{label} contains a path component longer than 255 UTF-16 code units.")
    return path


class WindowsMetadata:
    """Query file metadata on trusted, stable local paths, never file contents."""

    def __init__(self):
        kernel = ctypes.WinDLL("kernel32.dll", use_last_error=True)
        self.query_dos_device = kernel.QueryDosDeviceW
        self.query_dos_device.argtypes = (wintypes.LPCWSTR, wintypes.LPWSTR, wintypes.DWORD)
        self.query_dos_device.restype = wintypes.DWORD
        self.get_attributes = kernel.GetFileAttributesW
        self.get_attributes.argtypes = (wintypes.LPCWSTR,)
        self.get_attributes.restype = wintypes.DWORD
        self.get_long_path = kernel.GetLongPathNameW
        self.get_long_path.argtypes = (wintypes.LPCWSTR, wintypes.LPWSTR, wintypes.DWORD)
        self.get_long_path.restype = wintypes.DWORD

    def volume(self, drive):
        buffer = ctypes.create_unicode_buffer(32768)
        # Reject an observed indirect mapping before file-system queries.
        # This lookup cannot pin the mapping against concurrent changes.
        if not self.query_dos_device(drive, buffer, len(buffer)):
            raise ctypes.WinError(ctypes.get_last_error())
        if not DIRECT_LOCAL_VOLUME.fullmatch(buffer.value):
            raise Blocked(f"{drive} is not a directly mapped local disk volume.")
        return buffer.value.casefold()

    def kind(self, path):
        attrs = self.get_attributes(str(path))
        if attrs == 0xFFFFFFFF:  # INVALID_FILE_ATTRIBUTES
            error = ctypes.get_last_error()
            if error in (2, 3):  # only FILE_NOT_FOUND or PATH_NOT_FOUND
                return None
            raise ctypes.WinError(error)
        nonlocal_or_indirect = (stat.FILE_ATTRIBUTE_REPARSE_POINT |
                                stat.FILE_ATTRIBUTE_OFFLINE |
                                0x00040000 | 0x00400000)  # RECALL_ON_OPEN / RECALL_ON_DATA_ACCESS
        if attrs & nonlocal_or_indirect:
            return "indirect"
        if attrs & stat.FILE_ATTRIBUTE_DEVICE:
            return "device"
        return "directory" if attrs & stat.FILE_ATTRIBUTE_DIRECTORY else "file"

    def long_path(self, path):
        buffer = ctypes.create_unicode_buffer(32768)
        size = self.get_long_path(str(path), buffer, len(buffer))
        if not size:
            raise ctypes.WinError(ctypes.get_last_error())
        if size >= len(buffer):
            raise Blocked("A directory name is too long to verify.")
        return PureWindowsPath(buffer.value)

    def is_empty(self, path):
        with os.scandir(path) as entries:
            return next(entries, None) is None


def directory_identity(fs, path, volume):
    """Check parents first and stop on observed indirect paths.

    These are individual metadata calls, not an atomic walk with held handles.
    The OS can redirect a path changed between calls.
    """
    here = PureWindowsPath(path.anchor)
    if fs.kind(here) != "directory":
        raise Blocked(f"Cannot verify local drive root: {here}")
    rest = path.parts[1:]
    for index, part in enumerate(rest):
        child = here / part
        kind = fs.kind(child)
        if kind is None:
            # Expand an existing 8.3 alias before comparing a proposed new child.
            parts = (*fs.long_path(here).parts[1:], *rest[index:])
            return (volume, *(part.casefold() for part in parts)), False
        if kind != "directory":
            raise Blocked(f"Expected a direct local directory, found {kind}: {child}")
        here = child
    return (volume, *(part.casefold() for part in fs.long_path(here).parts[1:])), True


def regular_file_present(fs, path):
    kind = fs.kind(path)
    if kind is None:
        return False
    if kind != "file":
        raise Blocked(f"Expected an ordinary local file, found {kind}: {path}")
    return True


def inspect(mode, target_text, appdata, fs):
    config = None
    try:
        target = windows_path(target_text, "Target")
        if target == PureWindowsPath(target.anchor):
            raise Blocked("Select a dedicated install directory, not the drive root.")
        if not appdata:
            raise Blocked("APPDATA is unavailable. Run as the intended Windows user.")
        profile = windows_path(appdata, "APPDATA") / "vk-display"
        target_volume = fs.volume(target.drive)
        profile_volume = (target_volume if target.drive.casefold() == profile.drive.casefold()
                          else fs.volume(profile.drive))
        target_id, target_exists = directory_identity(fs, target, target_volume)
        profile_id, profile_exists = directory_identity(fs, profile, profile_volume)
        if target_id[:len(profile_id)] == profile_id or profile_id[:len(target_id)] == target_id:
            raise Blocked("The install directory and the per-user profile overlap. "
                          "Choose a separate directory outside %APPDATA%\\vk-display.")

        config = (profile if mode == "installed" else target) / CONFIG
        if mode == "installed" and profile_exists:
            regular_file_present(fs, config)
        if not target_exists:
            return Result("CLEAR", "Target does not exist; nothing was created.", config)

        marker = regular_file_present(fs, target / MARKER)
        local_config = regular_file_present(fs, target / CONFIG)
        installed_files = [exe for exe in EXES if regular_file_present(fs, target / exe)]
        if mode == "installed" and (marker or local_config):
            raise Blocked("Found portable.flag or config.toml beside the binaries. "
                          "Keep that data and choose a different directory for the installed edition.")
        if len(installed_files) == len(EXES):
            if mode == "portable" and not marker:
                raise Blocked("Both executables exist without portable.flag. "
                              "Do not convert this directory in place; choose a separate portable directory.")
            return Result("REVIEW", "Both executable names exist, but their identity and locks are unverified. "
                          "Confirm this is the intended VK Display copy, back up its configuration, "
                          "and exit Studio and the matching tray daemon before a separate upgrade.",
                          config)
        if installed_files or marker or local_config or not fs.is_empty(target):
            raise Blocked("Target is nonempty and does not look like a complete copy in the selected mode. "
                          "Do not overwrite it; choose a separate empty directory.")
        return Result("CLEAR", "Target directory is empty; nothing was changed.", config)
    except Blocked as error:
        return Result("BLOCKED", str(error), config)
    except OSError as error:
        code = getattr(error, "winerror", None) or error.errno
        return Result("BLOCKED", f"Could not verify local path metadata (OS error {code}). "
                      "Check the directory, drive and access, or choose a separate local directory.", config)


def main():
    parser = argparse.ArgumentParser(
        description=__doc__,
        epilog="Use a trusted, stable local path. This snapshot cannot prevent concurrent path "
               "changes or authorize an overwrite.",
    )
    parser.add_argument("--mode", required=True, choices=("portable", "installed"))
    parser.add_argument("--target", required=True, help="absolute local install directory")
    args = parser.parse_args()
    if os.name != "nt":
        parser.exit(EXIT_CODES["BLOCKED"], "BLOCKED: Run the preflight on Windows.\n")

    result = inspect(args.mode, args.target, os.environ.get("APPDATA"), WindowsMetadata())
    print(f"{result.status}: {result.detail}")
    if result.config is not None:
        print(f"Default configuration for selected mode: {result.config}")
    return EXIT_CODES[result.status]


if __name__ == "__main__":
    raise SystemExit(main())
