"""Launch only the Windows-supplied PowerShell and verified system cmdlets."""

from dataclasses import dataclass
import os
from pathlib import PureWindowsPath
import struct
import subprocess

from upgrade_preflight import Blocked, WindowsMetadata, directory_identity, regular_file_present, windows_path


ALLOWED = {
    "Microsoft.PowerShell.Security": frozenset({"Get-AuthenticodeSignature"}),
    "Microsoft.PowerShell.Utility": frozenset({"ConvertFrom-Json", "ConvertTo-Json", "New-Object"}),
}
AUTHENTICODE = {
    "Microsoft.PowerShell.Security": ("Get-AuthenticodeSignature",),
    "Microsoft.PowerShell.Utility": ("ConvertTo-Json",),
}
TASK_QUERY = {"Microsoft.PowerShell.Utility": ("ConvertFrom-Json", "ConvertTo-Json", "New-Object")}


@dataclass(frozen=True)
class SystemShell:
    system: PureWindowsPath
    exe: PureWindowsPath
    module_root: PureWindowsPath
    manifests: tuple[tuple[PureWindowsPath, tuple[str, ...]], ...]


def system_directory():
    if os.name != "nt" or struct.calcsize("P") != 8:
        raise OSError("a native 64-bit Windows system shell is unavailable")
    import ctypes
    from ctypes import wintypes

    locate = ctypes.WinDLL("kernel32", use_last_error=True).GetSystemDirectoryW
    locate.argtypes = (wintypes.LPWSTR, wintypes.UINT)
    locate.restype = wintypes.UINT
    buffer = ctypes.create_unicode_buffer(32768)
    size = locate(buffer, len(buffer))
    if not 0 < size < len(buffer):
        raise OSError("could not identify the Windows system directory")
    return buffer.value


def select_shell(directory, fs, required):
    try:
        system = windows_path(directory, "Windows system directory")
        if system.name.casefold() != "system32" or ";" in str(system):
            raise OSError("unsupported Windows system directory")
        volume = fs.volume(system.drive)
        home = system / "WindowsPowerShell" / "v1.0"
        exe = home / "powershell.exe"
        modules = home / "Modules"
        manifests = []
        for module, commands in required.items():
            if not commands or not set(commands).issubset(ALLOWED.get(module, ())):
                raise OSError("unsupported native command group")
            manifest = modules / module / (module + ".psd1")
            manifests.append((manifest, tuple(commands)))

        # Check every parent and leaf before launching. Do not follow observed
        # redirected directories or resolve an executable through PATH.
        for file in (exe, *(manifest for manifest, _ in manifests)):
            identity, exists = directory_identity(fs, file.parent, volume)
            if (not exists or identity != (volume, *(part.casefold() for part in file.parent.parts[1:]))
                    or not regular_file_present(fs, file)):
                raise OSError("the built-in Windows executable or required module cannot be verified")
        return SystemShell(system, exe, modules, tuple(manifests))
    except Blocked as error:
        raise OSError("the built-in Windows executable or required module cannot be verified") from error


def ps_literal(value):
    return "'" + str(value).replace("'", "''") + "'"


def fixed_prelude(shell):
    rows = [
        "$ErrorActionPreference = 'Stop'",
        "$PSModuleAutoLoadingPreference = 'None'",
        "if ($PSVersionTable.PSEdition -ne 'Desktop' -or $PSVersionTable.PSVersion.Major -ne 5 "
        f"-or $PSVersionTable.PSVersion.Minor -ne 1 -or $PSHOME -ine {ps_literal(shell.exe.parent)}) "
        "{ throw 'Unsupported Windows PowerShell installation' }",
        f"$env:PSModulePath = {ps_literal(shell.module_root)}",
    ]
    for manifest, commands in shell.manifests:
        module_base = ps_literal(manifest.parent)
        rows.append(f"$loaded = @(Microsoft.PowerShell.Core\\Import-Module -Name {ps_literal(manifest)} "
                    "-PassThru -ErrorAction Stop)")
        rows.append(f"if ($loaded.Count -ne 1 -or $loaded[0].ModuleBase -ine {module_base}) "
                    "{ throw 'Could not verify the imported system module' }")
        for command in commands:
            name = ps_literal(f"{manifest.stem}\\{command}")
            rows.append(f"$cmd = Microsoft.PowerShell.Core\\Get-Command -Name {name} -CommandType Cmdlet -ErrorAction Stop")
            rows.append(f"if ($null -eq $cmd.Module -or $cmd.Module.ModuleBase -ine {module_base}) "
                        "{ throw 'Could not verify the system command provider' }")
    return "\n".join(rows) + "\n"


def fixed_environment(shell, selection):
    # No caller-supplied executable/module lookup paths or profile options.
    # The module cache controls must be present before PowerShell starts.
    env = {"SystemRoot": str(shell.system.parent), "WINDIR": str(shell.system.parent),
           "PATH": str(shell.system), "PSModulePath": str(shell.module_root),
           "PSModuleAnalysisCachePath": "NUL", "PSDisableModuleAnalysisCacheCleanup": "1"}
    if selection is not None:
        env["VK_SIGN_CHECK_PATH"] = str(selection)
    return env


def run_system_powershell(script, required, *, input_text=None, selection=None, timeout):
    directory = system_directory()
    shell = select_shell(directory, WindowsMetadata(), required)
    stdio = {"stdin": subprocess.DEVNULL} if input_text is None else {"input": input_text}
    return subprocess.run(
        [str(shell.exe), "-NoLogo", "-NoProfile", "-NonInteractive", "-Command", fixed_prelude(shell) + script],
        capture_output=True, encoding="ascii", errors="replace", timeout=timeout, check=True,
        env=fixed_environment(shell, selection), cwd=str(shell.system), **stdio,
    ).stdout
