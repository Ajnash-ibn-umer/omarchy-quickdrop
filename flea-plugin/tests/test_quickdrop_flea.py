"""Unit tests for the QuickDrop Flea plugin bridge."""

import importlib.machinery
import importlib.util
import json
import os
import socket
import tempfile
import threading
import unittest
from unittest import mock

PLUGIN_DIR = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN_PATH = os.path.join(PLUGIN_DIR, "bin", "quickdrop-flea")

loader = importlib.machinery.SourceFileLoader("quickdrop_flea", BIN_PATH)
spec = importlib.util.spec_from_loader("quickdrop_flea", loader)
qf = importlib.util.module_from_spec(spec)
loader.exec_module(qf)


class MockDaemon:
    """Minimal Unix socket mock simulating quickdrop-controller responses."""

    def __init__(self, handler):
        self.handler = handler
        self.tmpdir = tempfile.TemporaryDirectory()
        self.sock_path = os.path.join(self.tmpdir.name, "qd.sock")
        self.server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.server.bind(self.sock_path)
        self.server.listen(8)
        self.server.settimeout(0.2)
        self._stop = threading.Event()
        self._thread = threading.Thread(target=self._serve, daemon=True)
        self._thread.start()

    def _serve(self):
        while not self._stop.is_set():
            try:
                conn, _ = self.server.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            with conn:
                data = conn.recv(8192).decode("utf-8").strip()
                req = json.loads(data)
                resp = self.handler(req)
                conn.sendall((json.dumps(resp) + "\n").encode("utf-8"))

    def close(self):
        self._stop.set()
        self.server.close()
        self._thread.join(timeout=1.0)
        self.tmpdir.cleanup()


class QuickDropFleaTests(unittest.TestCase):
    """Protocol and handler tests for quickdrop-flea."""

    def test_hello_and_settings_clamp_values(self):
        reply, settings, should_exit = qf.dispatch_request(
            {"op": "hello", "settings": {"protocol": "airdrop", "scanWaitSec": 99, "openPanelOnSend": True}},
            qf.clamp_settings({}),
        )
        self.assertEqual(reply, {"op": "ready", "protocolVersion": 1})
        self.assertFalse(should_exit)
        self.assertEqual(settings["protocol"], "airdrop")
        self.assertEqual(settings["scanWaitSec"], 8)
        self.assertTrue(settings["openPanelOnSend"])

        reply2, settings2, _ = qf.dispatch_request(
            {"op": "settings", "settings": {"protocol": "bogus", "scanWaitSec": -5}},
            settings,
        )
        self.assertEqual(reply2, {"op": "done"})
        self.assertEqual(settings2["protocol"], "all")
        self.assertEqual(settings2["scanWaitSec"], 0)

    def test_targets_filters_and_sanitizes_devices(self):
        def handler(_req):
            return {
                "ok": True,
                "result": {
                    "devices": [
                        {"id": "qs:1", "protocol": "quickshare", "name": "Pixel\n9", "transport": "Wi-Fi LAN", "online": True},
                        {"id": "ad:2", "protocol": "airdrop", "name": "Ash's iPhone", "transport": "AWDL", "online": True},
                        {"id": "qs:off", "protocol": "quickshare", "name": "Offline", "transport": "BLE", "online": False},
                    ]
                },
            }

        daemon = MockDaemon(handler)
        try:
            all_res = qf.handle_targets(qf.clamp_settings({"scanWaitSec": 0}), sock_override=daemon.sock_path)
            self.assertEqual(len(all_res["targets"]), 2)
            self.assertEqual(all_res["targets"][0]["label"], "Pixel 9 · Quick Share (Wi-Fi LAN)")
            self.assertEqual(all_res["targets"][1]["label"], "Ash's iPhone · AirDrop (AWDL)")

            ad_res = qf.handle_targets(
                qf.clamp_settings({"protocol": "airdrop", "scanWaitSec": 0}),
                sock_override=daemon.sock_path,
            )
            self.assertEqual([t["id"] for t in ad_res["targets"]], ["ad:2"])
        finally:
            daemon.close()

    def test_targets_reports_offline_when_daemon_unreachable(self):
        res = qf.handle_targets(
            qf.clamp_settings({"scanWaitSec": 0}),
            sock_override="/tmp/nonexistent-quickdrop-test.sock",
        )
        self.assertEqual(res["op"], "targets")
        self.assertEqual(res["targets"][0]["state"], "offline")

    def test_send_streams_progress_and_completes(self):
        calls = {"snap": 0}

        def handler(req):
            if req["cmd"] == "send":
                return {"ok": True, "result": {"transferId": "tx-1"}}
            calls["snap"] += 1
            state = "transferring" if calls["snap"] == 1 else "completed"
            return {
                "ok": True,
                "result": {
                    "transfers": [{
                        "id": "tx-1",
                        "peerName": "Pixel 9",
                        "title": "notes.txt",
                        "totalBytes": 100,
                        "transferredBytes": 50 if state == "transferring" else 100,
                        "state": state,
                    }]
                },
            }

        daemon = MockDaemon(handler)
        try:
            with mock.patch.object(qf, "SEND_POLL_INTERVAL_SEC", 0.01), mock.patch.object(qf, "emit") as emit_mock:
                res = qf.handle_send(
                    {"op": "send", "target": "qs:1", "paths": ["/tmp/notes.txt"]},
                    qf.clamp_settings({}),
                    sock_override=daemon.sock_path,
                )
            self.assertEqual(res["op"], "done")
            self.assertIn("Sent notes.txt to Pixel 9.", res["message"])
            self.assertGreaterEqual(emit_mock.call_count, 2)
        finally:
            daemon.close()

    def test_run_stages_paths_via_omarchy_shell(self):
        with mock.patch.object(qf, "summon_quickdrop_panel", return_value=True) as summon_mock:
            res = qf.handle_run({"op": "run", "action": "open-quickdrop", "paths": ["/tmp/a.txt"]})
        self.assertEqual(res["op"], "done")
        summon_mock.assert_called_once_with("stagePaths", ['["/tmp/a.txt"]'], wait=True)


if __name__ == "__main__":
    unittest.main()
