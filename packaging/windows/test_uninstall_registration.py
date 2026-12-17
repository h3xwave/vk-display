"""Synthetic control-flow checks for current-user cleanup; no runtime actions."""
from pathlib import Path
import unittest

class RegistrationCleanupTests(unittest.TestCase):
    """Trace the NSIS finalization block with synthetic Win32 outcomes only."""

    def follow(self, registration_ok, delete_error=False, remains=False):
        script = Path(__file__).with_name("install_per_user.nsi").read_text(encoding="utf-8")
        body = script.split("Function un.FinalizeRegistration\n", 1)[1].split("\nFunctionEnd", 1)[0]
        commands = [line.strip().split(" ;", 1)[0] for line in body.splitlines()]
        labels = {line[:-1]: index for index, line in enumerate(commands) if line.endswith(":")}
        actions = []
        issue = ""
        errors = True  # A stale NSIS flag must not make a successful deletion look unsuccessful.
        index = 0
        while index < len(commands):
            command = commands[index]
            index += 1
            if command == "Call un.RemoveRegistration":
                actions.append("registration")
                if not registration_ok:
                    issue = "registration retained or not verified"
            elif command == 'StrCmp $Issue "" 0 done':
                if issue:
                    index = labels["done"]
            elif command == "ClearErrors":
                errors = False
            elif command == 'Delete "$INSTDIR\\vk-display-uninstall.exe"':
                actions.append("self-delete")
                errors |= delete_error
            elif command == "IfErrors retained":
                if errors:
                    index = labels["retained"]
            elif command == 'IfFileExists "$INSTDIR\\vk-display-uninstall.exe" retained':
                if remains:
                    index = labels["retained"]
            elif command == 'RMDir "$INSTDIR"':
                actions.append("empty-dir")
            elif command == "Goto done":
                index = labels["done"]
            elif command.startswith('StrCpy $Issue "The registration was removed,'):
                issue = "registry gone; file not certified or removed"
            elif command not in ("retained:", "done:"):
                self.fail(f"Unexpected finalization command {command}")
        return actions, issue

    def test_registration_failure_never_self_deletes_or_removes_directory(self):
        self.assertEqual(self.follow(False), (["registration"], "registration retained or not verified"))

    def test_self_delete_error_or_remaining_file_never_reports_complete(self):
        for kwargs in ({"delete_error": True}, {"remains": True}):
            with self.subTest(kwargs=kwargs):
                self.assertEqual(self.follow(True, **kwargs),
                                 (["registration", "self-delete"], "registry gone; file not certified or removed"))

    def test_verified_registry_removal_then_file_deletion_then_empty_directory(self):
        self.assertEqual(self.follow(True), (["registration", "self-delete", "empty-dir"], ""))
        script = Path(__file__).with_name("install_per_user.nsi").read_text(encoding="utf-8")
        unregister = script.split("Function un.RemoveRegistration\n", 1)[1].split("\nFunctionEnd", 1)[0]
        self.assertLess(unregister.index("RegDeleteKeyExW"), unregister.index("RegOpenKeyExW"))
        self.assertIn('StrCmp $0 "2" 0 done', unregister)
        self.assertNotIn("DeleteRegKey ", script)


if __name__ == "__main__":
    unittest.main()
