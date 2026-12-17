"""Synthetic order checks for ownership cleanup. Never execute NSIS or Win32."""
from pathlib import Path
import re
import shlex
import unittest


SCRIPT = Path(__file__).with_name("install_per_user.nsi").read_text(encoding="utf-8")
HELPER = Path(__file__).with_name("owned_windows_files.nsh").read_text(encoding="utf-8")


def body(name):
    return SCRIPT.split("Function " + name + "\n", 1)[1].split("\nFunctionEnd", 1)[0]


class RegistrationCleanupTests(unittest.TestCase):
    def follow(self, preflight="matched", registry=True, afterward="matched"):
        """Trace only the finalization calls/labels with substituted outcomes."""
        commands = [line.strip().split(" ;", 1)[0] for line in body("un.FinalizeRegistration").splitlines()]
        labels = {line[:-1]: index for index, line in enumerate(commands) if line.endswith(":")}
        actions = []
        issue, action, path, expected = "", "", "", ""
        index = 0
        while index < len(commands):
            command = commands[index]
            index += 1
            if command.startswith("StrCpy $OwnedAction "):
                action = command.rsplit('"', 2)[1]
            elif command == "Call un.VerifyUninstaller":
                self.assertEqual(action, "verify")
                actions.append("verify-self")
                if preflight not in ("matched", "missing"):
                    issue = "uninstaller mismatch"
            elif command == "Call un.RemoveRegistration":
                actions.append("registration")
                if not registry:
                    issue = "registration retained"
            elif command == 'StrCmp $Issue "" 0 done':
                if issue:
                    index = labels["done"]
            elif command == r'StrCpy $OwnedPath "$INSTDIR\vk-display-uninstall.exe"':
                path = command.rsplit('"', 2)[1]
            elif command == 'StrCpy $OwnedExpected "$InstalledUninstallerSha"':
                expected = command.rsplit('"', 2)[1]
            elif command == "Call un.CheckOwnedFile":
                self.assertEqual((action, path, expected), ("remove", r"$INSTDIR\vk-display-uninstall.exe", "$InstalledUninstallerSha"))
                actions.append("remove-self")
            elif command.startswith('StrCmp $OwnedResult "'):
                result = command.rsplit('"', 2)[1]
                if result == afterward:
                    index = labels["empty_dir"]
            elif command == 'RMDir "$INSTDIR"':
                actions.append("empty-dir")
            elif command == "Goto done":
                index = labels["done"]
            elif command.startswith('StrCpy $Issue "The registration was removed,'):
                issue = "registry gone; file not certified or removed"
            elif command and not command.startswith((";", "empty_dir:", "done:")):
                self.fail(f"Unexpected finalization command {command}")
        return actions, issue

    def test_failure_keeps_the_registration_and_self_or_only_the_self(self):
        self.assertEqual(self.follow(preflight="blocked"),
                         (["verify-self"], "uninstaller mismatch"))
        self.assertEqual(self.follow(registry=False),
                         (["verify-self", "registration"], "registration retained"))

    def test_verified_registration_removal_precedes_self_and_empty_directory(self):
        actions = ["verify-self", "registration", "remove-self", "empty-dir"]
        self.assertEqual(self.follow(), (actions, ""))
        self.assertEqual(self.follow(afterward="missing"), (actions, ""))
        unregister = body("un.RemoveRegistration")
        self.assertLess(unregister.index("RegDeleteKeyExW"), unregister.index("RegOpenKeyExW"))
        self.assertIn('StrCmp $0 "2" 0 done', unregister)
        self.assertNotIn("DeleteRegKey ", SCRIPT)

    def test_remaining_or_unverified_uninstaller_does_not_report_success(self):
        self.assertEqual(self.follow(afterward="blocked"),
                         (["verify-self", "registration", "remove-self"], "registry gone; file not certified or removed"))

    def test_explicit_confirmation_separates_verify_and_remove_and_fixed_members(self):
        section = SCRIPT.split('Section "Uninstall"\n', 1)[1]
        verify, remove = section.split("confirmed:\n")
        self.assertNotIn('StrCpy $OwnedAction "remove"', verify)
        self.assertIn("IDOK confirmed\n  Abort", verify)
        self.assertLess(verify.index('StrCpy $OwnedAction "verify"'), verify.index("Call un.ProcessOwnedFiles"))
        self.assertLess(remove.index("Call un.CheckOwnedInstall"), remove.index('StrCpy $OwnedAction "remove"'))
        self.assertLess(remove.index('StrCpy $OwnedAction "remove"'), remove.index("Call un.ProcessOwnedFiles"))
        self.assertLess(remove.index("Call un.ProcessOwnedFiles"), remove.index("Call un.FinalizeRegistration"))
        known = [line.split('"')[1] for line in body("un.ProcessOwnedFiles").splitlines() if "ProcessOwnedFile" in line]
        self.assertEqual(known, ["vk-daemon.exe", "vk-studio.exe", "LICENSE", "SOURCE-AND-NOTICES.zip", "INSTALLATION.txt"])
        self.assertIn('StrCpy $CheckedPath "$INSTDIR\\portable.flag"', body("un.CheckOwnedInstall"))
        self.assertNotIn("\n  Delete ", SCRIPT)
        self.assertNotIn("\n  RMDir /r ", SCRIPT)

    def test_handle_verification_precedes_disposition_and_absence_check(self):
        self.assertLess(HELPER.index("GetFinalPathNameByHandleW"), HELPER.index("ReadFile"))
        self.assertLess(HELPER.index("BCryptFinishHash"), HELPER.index("StrCmp $OwnedActual $OwnedExpected 0 cleanup"))
        self.assertLess(HELPER.index("StrCmp $OwnedActual $OwnedExpected 0 cleanup"),
                        HELPER.index("SetFileInformationByHandle(p r0"))
        self.assertLess(HELPER.index("SetFileInformationByHandle(p r0"),
                        HELPER.rindex("GetFileAttributesW"))
        self.assertEqual(HELPER.count("kernel32::CreateFileW"), 1)
        self.assertIn("System::Alloc 65536", HELPER)
        self.assertNotIn("MapViewOfFile", HELPER)
        cleanup = HELPER.split("\ncleanup:", 1)[1]
        self.assertLess(cleanup.index("BCryptDestroyHash"), cleanup.index("BCryptCloseAlgorithmProvider"))
        self.assertIn("System::Free $1", cleanup)
        self.assertIn("System::Free $5", cleanup)
        self.assertIn("kernel32::CloseHandle(p r0)", cleanup)

    def trace_reads(self, size, *, outcomes=None, update_error=None, size_after=None, finish=0):
        """Interpret the actual NSIS chunk branches with ordinary I/O fixtures."""
        read_loop = HELPER.split("  StrCpy $3 $6\n", 1)[1].split("  System::Call 'crypt32", 1)[0]
        commands = [line.strip() for line in read_loop.splitlines()
                    if line.strip() and not line.lstrip().startswith(";")]
        labels = {line[:-1]: i for i, line in enumerate(commands) if line.endswith(":")}
        registers = {"$3": size, "$6": size}
        provided, hashed, requested = 0, [], []
        index, calls = 0, 0
        outcomes = outcomes or {}

        def value(token):
            return registers[token] if token.startswith("$") else int(token)

        def jump(label, normal):
            return normal if label == "0" else labels.get(label, -1)

        for _ in range(256):
            if index == -1:
                return False, requested, hashed
            if index == len(commands):
                return True, requested, hashed
            command = commands[index]
            index += 1
            if command.endswith(":"):
                continue
            op, *args = shlex.split(command)
            if op == "StrCpy":
                registers[args[0]] = value(args[1])
            elif op == "StrCmp":
                same = value(args[0]) == value(args[1])
                index = jump(args[2] if same else args[3] if len(args) == 4 else "0", index)
            elif op == "IntCmp":
                x, y = map(value, args[:2])
                index = jump(args[2] if x == y else args[3] if x < y else args[4], index)
            elif op == "IntOp":
                self.assertEqual(args[2], "-")
                registers[args[0]] = value(args[1]) - value(args[3])
            elif op == "System::Call":
                api, = args
                if api.startswith("kernel32::ReadFile"):
                    match = re.fullmatch(r"kernel32::ReadFile\(p r0, p r1, i (r8|1), \*i \.r9, p 0\) i\.r7", api)
                    self.assertIsNotNone(match)
                    amount = registers["$8"] if match[1] == "r8" else 1
                    self.assertTrue(0 < amount <= 65536)
                    requested.append(amount)
                    calls += 1
                    ok, result = outcomes.get(calls, (1, min(amount, max(0, size - provided))))
                    registers.update({"$7": ok, "$9": result})
                    provided += result
                elif api == "bcrypt::BCryptHashData(p r2, p r1, i r9, i 0) i.r7":
                    hashed.append(registers["$9"])
                    registers["$7"] = -1 if update_error == len(hashed) else 0
                elif api == "kernel32::GetFileSize(p r0, *i .r9) i.r8":
                    registers.update({"$9": 0, "$8": size if size_after is None else size_after})
                elif api == "bcrypt::BCryptFinishHash(p r2, p r5, i 32, i 0) i.r7":
                    registers["$7"] = finish
                else:
                    self.fail("Unexpected API in hash trace: " + api)
            else:
                self.fail("Unexpected instruction in hash trace: " + command)
        self.fail("Hash loop did not terminate within the fixture bound")

    def test_streaming_reads_small_exact_and_multi_chunk_files_to_checked_eof(self):
        for size, chunks in ((1, [1]), (65536, [65536]), (131089, [65536, 65536, 17])):
            with self.subTest(size=size):
                self.assertEqual(self.trace_reads(size), (True, [*chunks, 1], chunks))

    def test_disk_error_partial_read_extra_byte_and_hash_errors_stop_before_match(self):
        for options, requested, hashed in (
            ({"outcomes": {1: (0, 0)}}, [65536], []),
            ({"outcomes": {2: (0, 0)}}, [65536, 7], [65536]),
            ({"outcomes": {2: (1, 0)}}, [65536, 7], [65536]),
            ({"outcomes": {2: (1, 4)}}, [65536, 7], [65536]),
            ({"outcomes": {3: (0, 0)}}, [65536, 7, 1], [65536, 7]),
            ({"outcomes": {3: (1, 1)}}, [65536, 7, 1], [65536, 7]),
            ({"update_error": 2}, [65536, 7], [65536, 7]),
            ({"size_after": 65544}, [65536, 7, 1], [65536, 7]),
            ({"finish": -1}, [65536, 7, 1], [65536, 7]),
        ):
            with self.subTest(options=options):
                self.assertEqual(self.trace_reads(65543, **options), (False, requested, hashed))


if __name__ == "__main__":
    unittest.main()
