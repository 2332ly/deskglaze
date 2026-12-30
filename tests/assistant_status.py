"""Run with python tests/assistant_status.py. All reports go to an isolated directory."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "tools" / "assistant_status.py"


class Reporter(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.env = dict(os.environ, APPDATA=tmp.name)
        self.path = Path(tmp.name) / "DeskGlaze/plugins-data/ai-assistant/files/codex.json"

    def report(self, *args, event=None):
        return subprocess.run([sys.executable, str(SCRIPT), "codex", *args],
                              env=self.env, input=json.dumps(event).encode(), capture_output=True)

    def test_progress_and_clear(self):
        self.report("running", "--progress", "42", "--used", "5", "--limit", "10").check_returncode()
        value = json.loads(self.path.read_text(encoding="utf-8"))
        self.assertEqual((value["state"], value["progress"], value["limit"]), ("running", 42, 10))
        self.assertNotEqual(self.report("running", "--progress", "101").returncode, 0)
        self.assertEqual(json.loads(self.path.read_text(encoding="utf-8")), value)
        self.report("clear").check_returncode()
        self.assertFalse(self.path.exists())

    def test_event_privacy(self):
        self.report(event={"hook_event_name": "Unknown"}).check_returncode()
        self.assertFalse(self.path.exists())
        for event, state in [({"type": "agent-turn-complete"}, "done"),
                             ({"hook_event_name": "PermissionRequest"}, "waiting")]:
            self.report(event=dict(event, prompt="private content")).check_returncode()
            raw = self.path.read_text(encoding="utf-8")
            self.assertNotIn("private content", raw)
            self.assertEqual(json.loads(raw)["state"], state)


if __name__ == "__main__":
    unittest.main()
