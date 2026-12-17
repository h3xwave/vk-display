"""CI-1a tests. Fixtures never launch an installer or Windows Sandbox."""
import hashlib
from pathlib import Path
import struct
import tempfile
import unittest
from unittest.mock import patch
import warnings
import xml.etree.ElementTree as ET
import zipfile

import check_installer as smoke


IDENTITY = b'<assemblyIdentity type="win32" name="VKDisplay.Smoke.Fixture" version="1.0.0.0"/>'
STANDARD_XML = b"""<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">\n""" + IDENTITY + b"""
<trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges>
<requestedExecutionLevel level="asInvoker" uiAccess="false"/>
</requestedPrivileges></security></trustInfo></assembly>"""
SETUP_NAME = "vk-display-v0.1.1-windows-x64-setup.exe"


def stub(path, manifests=(STANDARD_XML,), resource_type=24, manifest_id=1, *, named_type=""):
    """A synthetic PE resource table, without executable code."""
    rva = 0x1000
    named = named_type.encode("utf-16-le")
    type_table = 16 + 8 * (1 + bool(named))
    lang_table = type_table + 24
    string_at = lang_table + 16 + 8 * len(manifests)
    data_table = string_at if not named else (string_at + 2 + len(named) + 3) & ~3
    offset = data_table + 16 * len(manifests)
    resource = bytearray(offset + sum(map(len, manifests)))
    struct.pack_into("<HH", resource, 12, bool(named), 1)
    if named:
        struct.pack_into("<II", resource, 16, 0x80000000 | string_at, 0x80000000 | type_table)
        struct.pack_into("<H", resource, string_at, len(named) // 2)
        resource[string_at + 2:string_at + 2 + len(named)] = named
    struct.pack_into("<II", resource, type_table - 8, resource_type, 0x80000000 | type_table)
    struct.pack_into("<HHII", resource, type_table + 12, 0, 1, manifest_id, 0x80000000 | lang_table)
    struct.pack_into("<HH", resource, lang_table + 12, 0, len(manifests))
    for index, xml in enumerate(manifests):
        row = data_table + 16 * index
        struct.pack_into("<II", resource, lang_table + 16 + 8 * index, 0x409 + index, row)
        struct.pack_into("<IIII", resource, row, rva + offset, len(xml), 0, 0)
        resource[offset:offset + len(xml)] = xml
        offset += len(xml)
    data = bytearray(512)
    data[:2] = b"MZ"
    struct.pack_into("<I", data, 60, 64)
    data[64:68] = b"PE\0\0"
    struct.pack_into("<HH", data, 68, 0x14C, 1)
    struct.pack_into("<H", data, 84, 224)
    struct.pack_into("<H", data, 88, 0x10B)
    struct.pack_into("<I", data, 88 + 92, 16)
    struct.pack_into("<II", data, 88 + 112, rva, len(resource))
    data[312:320] = b".rsrc\0\0\0"
    struct.pack_into("<IIII", data, 320, len(resource), rva, len(resource), 512)
    path.write_bytes(data + resource)


def write_zip(path, entries):
    with zipfile.ZipFile(path, "w") as archive:
        for name, data in entries:
            archive.writestr(name, data)


class InstallerSmokeTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.setup = self.root / SETUP_NAME
        stub(self.setup)
        self.hash = hashlib.sha256(self.setup.read_bytes()).hexdigest()
        self.setup.with_suffix(".exe.sha256").write_text(f"{self.hash}  {SETUP_NAME}\n", encoding="ascii")

    def test_pe_process_manifests_declare_as_invoker_for_all_languages(self):
        self.assertEqual(smoke.verify_user_manifest(self.setup), 1)
        stub(self.setup, (STANDARD_XML, STANDARD_XML.decode().encode("utf-16")))
        self.assertEqual(smoke.verify_user_manifest(self.setup), 2)
        for other in (
            STANDARD_XML.replace(b"asInvoker", b"requireAdministrator"),
            STANDARD_XML.replace(b'uiAccess="false"', b'uiAccess="true"'),
            STANDARD_XML.replace(b"asm.v3", b"asm.v1"),
        ):
            with self.subTest(other=other):
                stub(self.setup, (STANDARD_XML, other))
                with self.assertRaisesRegex(ValueError, "does not consistently declare"):
                    smoke.verify_user_manifest(self.setup)

    def test_matching_text_in_another_resource_is_not_the_process_manifest(self):
        stub(self.setup, resource_type=16)  # A resource other than RT_MANIFEST.
        with self.assertRaisesRegex(ValueError, "no unique RT_MANIFEST/#1"):
            smoke.verify_user_manifest(self.setup)
        stub(self.setup, manifest_id=2)  # Not the process's resource ID.
        with self.assertRaisesRegex(ValueError, "no unique RT_MANIFEST/#1"):
            smoke.verify_user_manifest(self.setup)
        stub(self.setup, ())
        with self.assertRaisesRegex(ValueError, "languages"):
            smoke.verify_user_manifest(self.setup)

    def test_requires_real_wellformed_xml_in_the_correct_schema(self):
        for data in (
            b'asInvoker',
            STANDARD_XML.replace(b"manifestVersion", b"<invalid"),
            STANDARD_XML.replace(b"requestedPrivileges", b"display"),
            STANDARD_XML.replace(b"</requestedPrivileges>", b'<requestedExecutionLevel level="asInvoker" uiAccess="false"/></requestedPrivileges>'),
        ):
            with self.subTest(data=data):
                stub(self.setup, (data,))
                with self.assertRaisesRegex(ValueError, "XML|does not consistently declare"):
                    smoke.verify_user_manifest(self.setup)

    def test_truncated_resource_data_is_not_read_as_another_pe_section(self):
        stub(self.setup)
        self.setup.write_bytes(self.setup.read_bytes()[:-4])
        with self.assertRaisesRegex(ValueError, "out of bounds"):
            smoke.verify_user_manifest(self.setup)

    def test_canonical_named_siblings_do_not_interfere_with_numeric_lookup(self):
        stub(self.setup, named_type="CustomData")
        self.assertEqual(smoke.verify_user_manifest(self.setup), 1)
        # On mixed tables, the string partition cannot be counted as numeric.
        data = bytearray(self.setup.read_bytes())
        struct.pack_into("<HH", data, 512 + 12, 0, 2)
        self.setup.write_bytes(data)
        with self.assertRaisesRegex(ValueError, "numeric resource IDs"):
            smoke.verify_user_manifest(self.setup)

    def test_resource_partitions_and_languages_have_normal_numeric_entries(self):
        stub(self.setup, (STANDARD_XML, STANDARD_XML))
        normal = self.setup.read_bytes()
        for at, layout, numbers, message in (
            (12, "<HH", (1, 0), "named resource entries"),
            (36, "<HH", (1, 0), "named resource entries"),
            (60, "<HH", (1, 1), "manifest languages"),
            (64, "<I", (0x40a,), "strictly ordered"),  # Duplicate languages.
            (64, "<I", (0x40b,), "strictly ordered"),  # Reversed languages.
            (68, "<I", (0x100000,), "out of bounds"),  # Absent data record.
        ):
            with self.subTest(at=at, numbers=numbers):
                data = bytearray(normal)
                struct.pack_into(layout, data, 512 + at, *numbers)
                self.setup.write_bytes(data)
                with self.assertRaisesRegex(ValueError, message):
                    smoke.verify_user_manifest(self.setup)

    def test_requires_manifest_version_and_a_basic_application_identity(self):
        for xml in (
            STANDARD_XML.replace(b' manifestVersion="1.0"', b""),
            STANDARD_XML.replace(b'manifestVersion="1.0"', b'manifestVersion="2.0"'),
            STANDARD_XML.replace(IDENTITY, b""),
            STANDARD_XML.replace(IDENTITY, IDENTITY + IDENTITY),
            STANDARD_XML.replace(IDENTITY, b"<description>Fixture</description>" + IDENTITY),
            STANDARD_XML.replace(IDENTITY, IDENTITY.replace(b' name="VKDisplay.Smoke.Fixture"', b"")),
            STANDARD_XML.replace(IDENTITY, IDENTITY.replace(b' type="win32"', b"")),
            STANDARD_XML.replace(IDENTITY, IDENTITY.replace(b'version="1.0.0.0"', b'version="1.0"')),
            STANDARD_XML.replace(IDENTITY, IDENTITY.replace(b'version="1.0.0.0"', b'version="65536.0.0.0"')),
        ):
            with self.subTest(xml=xml), self.assertRaisesRegex(ValueError, "manifestVersion|assemblyIdentity"):
                stub(self.setup, (xml,))
                smoke.verify_user_manifest(self.setup)
        stub(self.setup, (STANDARD_XML.replace(IDENTITY, b"<noInherit/>" + IDENTITY),))
        self.assertEqual(smoke.verify_user_manifest(self.setup), 1)

    def test_only_explicit_nsis_paths_are_accepted(self):
        entries = sorted(smoke.APPLICATION | {smoke.PLUGIN})
        listing = "Path = setup.exe\nType = Nsis\n\n----------\n"
        listing += "\n".join("Path = " + entry.replace("/", "\\") for entry in entries)
        self.assertEqual(smoke.listed_files(listing), entries)
        smoke.check_file_list(entries)
        for items in (entries[:-1], entries + [entries[0]], entries + ["config.toml"],
                      entries + ["portable.flag"], entries + ["other.exe"]):
            with self.subTest(items=items):
                with self.assertRaises(ValueError):
                    smoke.check_file_list(items)
        with self.assertRaisesRegex(ValueError, "NSIS"):
            smoke.listed_files(listing.replace("Type = Nsis", "Type = Zip"))

    def test_notices_require_the_same_names_and_bytes_independent_of_archive_order(self):
        approved = self.root / "approved.zip"
        found = self.root / "found.zip"
        expected = [("source/fixture.zip", b"source"), ("third-party/LICENSE", b"license")]
        write_zip(approved, expected)
        write_zip(found, reversed(expected))
        self.assertEqual(smoke.compare_materials(found, approved), 2)
        write_zip(found, [expected[0], (expected[1][0], b"change!x")])
        with self.assertRaisesRegex(ValueError, "differs"):
            smoke.compare_materials(found, approved)
        with warnings.catch_warnings():
            warnings.simplefilter("ignore", UserWarning)
            write_zip(found, [*expected, expected[0]])
        with self.assertRaisesRegex(ValueError, "list differs"):
            smoke.compare_materials(found, approved)

    def test_verification_uses_only_7zip_and_rejects_payload_substitution(self):
        work = self.root / "work"
        work.mkdir()
        invocations = []

        def stage(_portable, _rev, expected):
            expected.mkdir()
            for file in smoke.APPLICATION - {smoke.NOTICES}:
                (expected / file).write_bytes(file.encode())
            write_zip(expected / smoke.NOTICES, [("BUILD.txt", b"build")])
            return "0.1.1"

        def seven_zip(executable, command, *args):
            self.assertEqual(executable, "7z-fixture")
            self.assertIn(str(self.setup), args)
            invocations.append(command)
            if command == "l":
                return "Type = Nsis\n----------\n" + "\n".join(
                    "Path = " + name for name in sorted(smoke.APPLICATION | {smoke.PLUGIN})
                )
            if command == "x":
                dest = work / "extracted"
                (dest / "$PLUGINSDIR").mkdir()
                (dest / smoke.PLUGIN).write_bytes(b"fixture system")
                for file in smoke.APPLICATION - {smoke.NOTICES}:
                    (dest / file).write_bytes(file.encode())
                (dest / "vk-studio.exe").write_bytes(b"substituted payload")
                write_zip(dest / smoke.NOTICES, [("BUILD.txt", b"build")])
            return ""

        with patch.object(smoke, "stage_payload", side_effect=stage), patch.object(smoke, "run_7zip", side_effect=seven_zip):
            with self.assertRaisesRegex(ValueError, "payload differs"):
                smoke.verify_setup(self.setup, self.root / "portable.zip", "d"*64, "7z-fixture", work)
        self.assertEqual(invocations, ["l", "t", "x"])

    def test_sandbox_plan_maps_only_whitelisted_readonly_input_and_runs_nothing(self):
        raw = smoke.sandbox_xml(r"C:\Users\Maya\Fresh Smoke & Review\input")
        root = ET.fromstring(raw)
        self.assertEqual(root.tag, "Configuration")
        for key in ("Networking", "ClipboardRedirection", "PrinterRedirection", "AudioInput", "VideoInput", "vGPU"):
            self.assertEqual(root.findtext(key), "Disable")
        self.assertIsNone(root.find("LogonCommand"))
        self.assertEqual(root.findtext("ProtectedClient"), "Enable")
        mapping, = root.findall("MappedFolders/MappedFolder")
        self.assertEqual(mapping.findtext("HostFolder"), r"C:\Users\Maya\Fresh Smoke & Review\input")
        self.assertEqual(mapping.findtext("SandboxFolder"), smoke.GUEST_INPUT)
        self.assertEqual(mapping.findtext("ReadOnly"), "true")
        for unsafe in (r"\\host\share\input", r"relative\input", "C:\\", r"C:\a\..\b"):
            with self.subTest(unsafe=unsafe), self.assertRaises(ValueError):
                smoke.sandbox_xml(unsafe)
        output = self.root / "new-plan"
        checked = smoke.CheckedSetup(self.setup, self.hash, 4)
        plan = smoke.write_sandbox_kit(checked, output, raw)
        self.assertEqual(plan.read_bytes(), raw)
        self.assertEqual({item.name for item in (output / "input").iterdir()},
                         {SETUP_NAME, SETUP_NAME+".sha256", "CHECKLIST.txt"})
        with self.assertRaises(FileExistsError):
            smoke.write_sandbox_kit(checked, output, raw)
        self.setup.write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "no Windows Sandbox configuration"):
            smoke.write_sandbox_kit(checked, self.root / "changed", raw)
        self.assertFalse((self.root / "changed/FreshInstallSmoke.wsb").exists())


if __name__ == "__main__":
    unittest.main()
