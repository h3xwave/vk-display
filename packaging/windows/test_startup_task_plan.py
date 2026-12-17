"""Ordinary scheduler evidence fixtures; no OS task is read, started or changed."""
import subprocess
import unittest
from unittest.mock import Mock, patch

import startup_task_plan as startup


DAEMON = r"C:\Users\Maya\AppData\Local\Programs\VK Display\vk-daemon.exe"
CONFIG = r"C:\Users\Maya\AppData\Roaming\vk-display\config.toml"


def found(**overrides):
    return {"presence": "found", **{field: "match" for field in startup.KNOWN_FACTS}, **overrides}


class StartupTaskPlanTests(unittest.TestCase):
    def test_name_matches_pinned_desktop_hash_and_quoted_definition_modes(self):
        request = startup.login_request(DAEMON, CONFIG)
        self.assertEqual(request, {
            "name": "VKDisplay-74b1100453155a2c", "exe": DAEMON,
            "arguments": [f'serve --config "{CONFIG}"', f'serve --config "{CONFIG}" --usb'],
        })
        self.assertEqual(startup.config_key(r"C:\温度\设置\配置.toml"), "VKDisplay-f827674ae84a39cb")
        self.assertEqual(startup.config_key(CONFIG.upper()), request["name"])

    def test_exact_two_supported_definitions_only_produce_actions_to_authorize(self):
        query = Mock(return_value={"login": found(), "boot": found()})
        login, boot = startup.plan_tasks(DAEMON, CONFIG, query)
        query.assert_called_once_with(startup.login_request(DAEMON, CONFIG))
        self.assertEqual((login.label, startup.BOOT_TASK), ("VKDisplay-74b1100453155a2c", boot.label))
        for result in (login, boot):
            self.assertEqual(result.state, "MATCH")
            self.assertIn("Separately review and authorize", result.next_step)
            self.assertIn("running processes", result.next_step)

    def test_absent_conflicting_and_uncertain_are_distinct(self):
        for observation, state in (
            ({"presence": "missing"}, "ABSENT"),
            ({"presence": "unknown"}, "UNPROVEN"),
            (found(action="different"), "OTHER_DEFINITION"),
            (found(principal="different"), "OTHER_DEFINITION"),
            (found(trigger="different"), "OTHER_DEFINITION"),
            (found(principal="uncertain"), "UNPROVEN"),
            (found(settings="uncertain"), "UNPROVEN"),
            ({"presence": "found", "action": "match"}, "UNPROVEN"),
            (None, "UNPROVEN"),
        ):
            with self.subTest(observation=observation):
                query = Mock(return_value={"boot": observation})
                _, result = startup.plan_tasks(DAEMON, CONFIG, query)
                self.assertEqual(result.state, state)
                self.assertNotIn("authorize unregistering", result.next_step)

    def test_unsupported_path_proves_no_login_absence_but_allows_independent_boot_result(self):
        for config in (None, r"\\server\share\config.toml", r"C:\Français\config.toml", r"relative\config.toml"):
            with self.subTest(config=config):
                query = Mock(return_value={"login": found(), "boot": {"presence": "missing"}})
                login, boot = startup.plan_tasks(DAEMON, config, query)
                query.assert_called_once_with(None)
                self.assertEqual((login.state, boot.state), ("UNPROVEN", "ABSENT"))

    def test_query_failure_or_no_native_results_never_means_absence(self):
        for side in (OSError(), subprocess.TimeoutExpired("fixture", 1), ValueError()):
            with self.subTest(side=side):
                query = Mock(side_effect=side)
                got = startup.plan_tasks(DAEMON, CONFIG, query)
                self.assertEqual([item.state for item in got], ["UNPROVEN", "UNPROVEN"])
        query = Mock(return_value={"login": {"presence": "found", "raw_definition": "private test value"}})
        got = startup.plan_tasks(DAEMON, CONFIG, query)
        self.assertNotIn("private test value", repr(got))

    def test_adapter_scope_is_exact_and_native_parameters_are_not_script_interpolation(self):
        script = startup.NATIVE_QUERY
        self.assertIn("$service.Connect()", script)
        self.assertIn("$root.GetTask([string]$wanted.name)", script)
        self.assertIn("'^[A-Za-z]:\\\\'", script)
        self.assertIn("name='VK Display Protected Boot'", script)
        self.assertIn("logon=5; level=1; trigger=8", script)
        self.assertIn("logon=3; level=0; trigger=9", script)
        self.assertIn("$user.User.Value", script)
        self.assertNotIn("$user.Name", script)
        for forbidden in ("GetTasks(", ".Xml", "DeleteTask(", ".Run(", "RegisterTask(", "Stop-ScheduledTask",
                          "Get-ScheduledTask", "schtasks", "ProcessId"):
            self.assertNotIn(forbidden, script)
        with patch.object(startup.os, "name", "posix"):
            self.assertEqual(startup.query_windows(startup.login_request(DAEMON, CONFIG)), {})

    def test_exact_actions_are_ordinal_and_native_lookup_uses_the_fixed_system_launcher(self):
        script = startup.NATIVE_QUERY
        self.assertIn('$actualExe, [string]$wanted.exe, [StringComparison]::OrdinalIgnoreCase', script)
        self.assertIn('$act.WorkingDirectory, [string]$wanted.directory, [StringComparison]::OrdinalIgnoreCase', script)
        self.assertIn('$act.Arguments, [string]$arguments, [StringComparison]::Ordinal)', script)
        with patch.object(startup.os, "name", "nt"), \
                patch.object(startup, "run_system_powershell", return_value='{"boot":{"presence":"missing"}}') as launch:
            result = startup.query_windows(startup.login_request(DAEMON, CONFIG))
        args = launch.call_args.args
        options = launch.call_args.kwargs
        self.assertEqual(args, (script, startup.TASK_QUERY))
        self.assertEqual(options["timeout"], 20)
        self.assertIn("VKDisplay-74b1100453155a2c", options["input_text"])
        self.assertNotIn(DAEMON, args[0])
        self.assertEqual(result["boot"]["presence"], "missing")


if __name__ == "__main__":
    unittest.main()
