#!/usr/bin/env python3

import importlib.util
import io
import pathlib
import subprocess
import sys
import threading
import unittest
from unittest import mock

SCRIPT = pathlib.Path(__file__).with_name("shutdown-freeze-probe.py")
SPEC = importlib.util.spec_from_file_location("shutdown_freeze_probe", SCRIPT)
PROBE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(PROBE)


def process(
    pid,
    argv,
    starttime=100,
    exe="/repo/target/debug/rhyven",
    state="S",
    instance="current",
):
    return {
        "pid": pid,
        "cmdline": argv,
        "starttime": starttime,
        "exe": exe,
        "state": state,
        "hyprland_instance": instance,
    }


class ResidentSelectionTests(unittest.TestCase):
    def test_exact_role_excludes_polkit_overlays_and_zombies(self):
        self.assertTrue(PROBE.is_resident(process(1, ["/repo/target/debug/rhyven"])))
        roles = (
            (["rhyven", "polkit"], "S"),
            (["rhyven", "launcher"], "S"),
            (["cargo", "run"], "S"),
            (["rhyven"], "Z"),
        )
        for argv, state in roles:
            self.assertFalse(PROBE.is_resident(process(2, argv, state=state)))
        self.assertFalse(PROBE.is_resident(process(3, ["rhyven"], exe="/tmp/not-rhyven")))
        self.assertTrue(
            PROBE.is_resident(
                process(4, ["rhyven"], exe="/usr/local/bin/rhyven (deleted)")
            )
        )

    def test_ambiguous_residents_are_rejected(self):
        with self.assertRaises(PROBE.ProbeError):
            PROBE.select_resident([process(1, ["rhyven"]), process(2, ["rhyven"])], "current")

    def test_override_still_validates_role(self):
        with self.assertRaises(PROBE.ProbeError):
            PROBE.select_resident([process(7, ["rhyven", "polkit"])], "current", 7)
        with self.assertRaises(PROBE.ProbeError):
            PROBE.select_resident([process(7, ["rhyven"], instance="other")], "current", 7)


class IdentityTests(unittest.TestCase):
    def test_current_hyprland_instance_is_selected_by_signature(self):
        instances = [{"instance": "old", "pid": 4}, {"instance": "current", "pid": 9}]
        self.assertEqual(PROBE.select_hyprland_instance(instances, "current")["pid"], 9)

    def test_identity_requires_same_pid_starttime_and_executable(self):
        expected = process(8, ["rhyven"])
        self.assertTrue(PROBE.same_identity(expected, process(8, ["rhyven"]), resident=True))
        self.assertFalse(
            PROBE.same_identity(
                expected, process(8, ["rhyven"], starttime=101), resident=True
            )
        )
        self.assertFalse(
            PROBE.same_identity(
                expected, process(8, ["rhyven", "launcher"]), resident=True
            )
        )

    def test_signal_uses_pidfd_only_after_identity_revalidation(self):
        expected = process(8, ["rhyven"])
        events = []
        with (
            mock.patch.object(
                PROBE,
                "read_process",
                side_effect=lambda *_: events.append("read") or expected,
            ),
            mock.patch.object(
                PROBE.os,
                "pidfd_open",
                side_effect=lambda *_: events.append("open") or 42,
            ),
            mock.patch.object(
                PROBE.signal,
                "pidfd_send_signal",
                side_effect=lambda *_: events.append("signal"),
            ) as send,
            mock.patch.object(PROBE.os, "close") as close,
        ):
            PROBE.signal_resident(expected)
        self.assertEqual(events, ["open", "read", "signal"])
        send.assert_called_once_with(42, PROBE.signal.SIGINT)
        close.assert_called_once_with(42)

    def test_identity_change_closes_pidfd_without_signalling(self):
        expected = process(8, ["rhyven"])
        with (
            mock.patch.object(
                PROBE,
                "read_process",
                return_value=process(8, ["rhyven"], starttime=101),
            ),
            mock.patch.object(PROBE.os, "pidfd_open", return_value=42),
            mock.patch.object(PROBE.signal, "pidfd_send_signal") as send,
            mock.patch.object(PROBE.os, "close") as close,
            self.assertRaises(PROBE.ProbeError),
        ):
            PROBE.signal_resident(expected)
        send.assert_not_called()
        close.assert_called_once_with(42)


class ClassificationTests(unittest.TestCase):
    def test_resident_not_exited_wins(self):
        self.assertEqual(PROBE.classify(False, True, ["ok", "ok"]), "resident-not-exited")

    def test_repeated_final_success_is_responsive(self):
        self.assertEqual(
            PROBE.classify(True, True, ["timeout", "ok", "ok"]),
            "compositor-responsive",
        )

    def test_live_exact_compositor_with_only_timeouts_is_unresponsive(self):
        self.assertEqual(
            PROBE.classify(True, True, ["timeout", "timeout"]),
            "compositor-unresponsive",
        )

    def test_mixed_or_replaced_compositor_is_inconclusive(self):
        self.assertEqual(PROBE.classify(True, True, ["ok", "timeout"]), "inconclusive")
        self.assertEqual(PROBE.classify(True, False, ["timeout", "timeout"]), "inconclusive")
        self.assertEqual(PROBE.classify(True, False, ["ok", "ok"]), "inconclusive")


class CommandTests(unittest.TestCase):
    def test_command_output_is_bounded_while_the_child_runs(self):
        result = PROBE.run_command(
            [sys.executable, "-c", f"print('x' * {PROBE.OUTPUT_LIMIT * 2})"]
        )
        self.assertEqual(result["status"], "ok")
        self.assertIn("[output truncated]", result["stdout"])

    def test_timed_out_command_is_killed_and_reaped_with_a_deadline(self):
        with (
            mock.patch.object(PROBE.subprocess, "Popen") as popen,
            mock.patch.object(PROBE.os, "killpg") as killpg,
        ):
            child = popen.return_value
            child.pid = 42
            child.stdout, child.stderr = io.BytesIO(), io.BytesIO()
            child.wait.side_effect = [
                subprocess.TimeoutExpired("hyprctl", 2),
                -9,
            ]
            result = PROBE.run_command(["hyprctl"], timeout=2)

        self.assertEqual(result["status"], "timeout")
        self.assertEqual(result["returncode"], None)
        self.assertEqual(child.wait.call_args_list, [mock.call(timeout=2), mock.call(timeout=PROBE.KILL_TIMEOUT)])
        killpg.assert_called_once_with(42, PROBE.signal.SIGKILL)
        self.assertTrue(child.stdout.closed)
        self.assertTrue(child.stderr.closed)

    def test_unreapable_child_does_not_block_the_probe_or_close_live_pipes(self):
        release_readers = threading.Event()

        class BlockedStream(io.BytesIO):
            def read(self, size=-1):
                release_readers.wait(10)
                return super().read(size)

        with (
            mock.patch.object(PROBE.subprocess, "Popen") as popen,
            mock.patch.object(PROBE.os, "killpg") as killpg,
        ):
            child = popen.return_value
            child.pid = 42
            child.stdout, child.stderr = BlockedStream(), BlockedStream()
            child.wait.side_effect = subprocess.TimeoutExpired("hyprctl", 2)
            try:
                result = PROBE.run_command(["hyprctl"], timeout=2)
            finally:
                release_readers.set()

        self.assertEqual(result["status"], "unreaped")
        self.assertIn("did not exit after SIGKILL", result["stderr"])
        self.assertEqual(child.wait.call_count, 2)
        killpg.assert_called_once_with(42, PROBE.signal.SIGKILL)
        self.assertFalse(child.stdout.closed)
        self.assertFalse(child.stderr.closed)


if __name__ == "__main__":
    unittest.main()
