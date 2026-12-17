"""Ordinary fixed system-path and invocation fixtures; no PowerShell process runs."""

from pathlib import PureWindowsPath
import subprocess
import unittest
from unittest.mock import Mock, patch

import system_powershell as shell
from test_upgrade_preflight import MetadataFixture


SYSTEM = PureWindowsPath(r"D:\Windows\System32")
POWER = SYSTEM / "WindowsPowerShell" / "v1.0"
MODULES = POWER / "Modules"
SECURITY = MODULES / "Microsoft.PowerShell.Security" / "Microsoft.PowerShell.Security.psd1"
UTILITY = MODULES / "Microsoft.PowerShell.Utility" / "Microsoft.PowerShell.Utility.psd1"


class SystemPowerShellTests(unittest.TestCase):
    def setUp(self):
        self.fs = MetadataFixture()
        self.fs.volumes["d:"] = "volume-d"
        self.fs.add(POWER / "powershell.exe", "file")
        self.fs.add(SECURITY, "file")
        self.fs.add(UTILITY, "file")

    def test_built_in_paths_and_absolute_imports_are_fixed_in_both_command_groups(self):
        layout = shell.select_shell(str(SYSTEM), self.fs, shell.AUTHENTICODE)
        self.assertEqual(layout.exe, POWER / "powershell.exe")
        self.assertEqual([item[0] for item in layout.manifests], [SECURITY, UTILITY])
        prelude = shell.fixed_prelude(layout)
        self.assertLess(prelude.index("$PSModuleAutoLoadingPreference = 'None'"),
                        prelude.index("Import-Module"))
        for source in (SECURITY, UTILITY):
            self.assertIn(f"Import-Module -Name '{source}'", prelude)
            self.assertIn(f"$cmd.Module.ModuleBase -ine '{source.parent}'", prelude)
        self.assertIn("Microsoft.PowerShell.Security\\Get-AuthenticodeSignature", prelude)
        self.assertIn("Microsoft.PowerShell.Utility\\ConvertTo-Json", prelude)
        tasks = shell.fixed_prelude(shell.select_shell(str(SYSTEM), self.fs, shell.TASK_QUERY))
        self.assertNotIn(str(SECURITY), tasks)
        for command in ("ConvertFrom-Json", "ConvertTo-Json", "New-Object"):
            self.assertIn("Microsoft.PowerShell.Utility\\" + command, tasks)

    def test_missing_wrong_or_indirect_system_paths_fail_closed(self):
        for directory in (r"\Windows\System32", r"\\machine\Windows\System32", r"D:\Windows\SysWOW64"):
            with self.subTest(directory=directory), self.assertRaises(OSError):
                shell.select_shell(directory, self.fs, shell.AUTHENTICODE)
        del self.fs.paths[SECURITY]
        with self.assertRaisesRegex(OSError, "cannot be verified"):
            shell.select_shell(str(SYSTEM), self.fs, shell.AUTHENTICODE)
        self.fs.add(SECURITY, "file")
        self.fs.add(MODULES, "indirect")
        with self.assertRaisesRegex(OSError, "cannot be verified"):
            shell.select_shell(str(SYSTEM), self.fs, shell.AUTHENTICODE)

    def test_only_system_environment_fixed_script_and_literal_data_reach_the_process(self):
        selected = PureWindowsPath(r"D:\Private Checks\project.exe")
        finished = Mock(stdout='{"ok":true}')
        with patch.object(shell, "system_directory", return_value=str(SYSTEM)), \
                patch.object(shell, "WindowsMetadata", return_value=self.fs), \
                patch.object(shell.subprocess, "run", return_value=finished) as run:
            self.assertEqual(shell.run_system_powershell("FIXED BODY", shell.AUTHENTICODE, selection=selected,
                                                         timeout=20), '{"ok":true}')
        command, = run.call_args.args
        opts = run.call_args.kwargs
        self.assertEqual(command[:-1], [str(POWER / "powershell.exe"), "-NoLogo", "-NoProfile",
                                       "-NonInteractive", "-Command"])
        self.assertTrue(command[-1].endswith("FIXED BODY"))
        self.assertNotIn(str(selected), command[-1])
        self.assertEqual(opts["cwd"], str(SYSTEM))
        self.assertEqual(opts["stdin"], subprocess.DEVNULL)
        self.assertEqual(opts["env"]["VK_SIGN_CHECK_PATH"], str(selected))
        self.assertEqual(opts["env"]["PATH"], str(SYSTEM))
        self.assertEqual(opts["env"]["PSModulePath"], str(MODULES))
        self.assertEqual(opts["env"]["PSModuleAnalysisCachePath"], "NUL")
        self.assertEqual(opts["env"]["PSDisableModuleAnalysisCacheCleanup"], "1")
        self.assertNotIn("PSExecutionPolicyPreference", opts["env"])

    def test_no_process_is_started_when_a_required_module_cannot_be_verified(self):
        del self.fs.paths[UTILITY]
        with patch.object(shell, "system_directory", return_value=str(SYSTEM)), \
                patch.object(shell, "WindowsMetadata", return_value=self.fs), \
                patch.object(shell.subprocess, "run") as run:
            with self.assertRaises(OSError):
                shell.run_system_powershell("FIXED BODY", shell.TASK_QUERY, input_text="{}", timeout=20)
        run.assert_not_called()


if __name__ == "__main__":
    unittest.main()
