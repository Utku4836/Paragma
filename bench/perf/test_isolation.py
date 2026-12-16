"""Synthetic probes of the actual child environments; no network or real keys."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
from isolation import child_env
from run import Bench
from quality import env_for


class Isolation(unittest.TestCase):
    def test_only_fixture_settings_reach_subprocesses(self):
        sentinel = "non-secret-test-marker"
        keys = ("PARAGMA_PROJECT", "PARAGMA_DECIDE_FAKE", "GEMINI_API_KEY", "OPENROUTER_API_KEY",
                "PARAGMA_HOME", "PARAGMA_AUTONOMY", "PARAGMA_DECIDE_URL", "HTTP_PROXY",
                "HOME", "GIT_CONFIG_GLOBAL", "UNRELATED_FUTURE_KEY")
        fake = dict.fromkeys(keys, sentinel)
        fake["PATH"] = os.environ.get("PATH", os.defpath)
        with tempfile.TemporaryDirectory() as tmp, patch.object(os, "environ", fake):
            b = Bench(sys.executable, tmp, 1, 1, None)
            for env in (child_env(tmp), b.env(tmp), b.env(tmp, PARAGMA_AUTONOMY="dry"), env_for(tmp, "fixture")):
                self.assertEqual(env["HOME"], tmp)
                self.assertEqual(env["PARAGMA_HOME"], tmp)
                self.assertEqual(env["PARAGMA_NO_SYNC"], "1")
                self.assertEqual(env["PARAGMA_DECIDE_URL"], "http://127.0.0.1:1/decisions")
                self.assertNotIn(sentinel, env.values())
                subprocess.run([sys.executable, "-I", "-c",
                                "import os, sys; sys.exit(sys.argv[1] in os.environ.values())", sentinel],
                               cwd=tmp, env=env, check=True)
            self.assertEqual(b.env(tmp)["PARAGMA_AUTONOMY"], "off")
            self.assertEqual(b.env(tmp, PARAGMA_AUTONOMY="dry")["PARAGMA_AUTONOMY"], "dry")

    def test_refuse_non_fixture_credentials_before_running_any_command(self):
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "manifest.json").touch()
            Path(tmp, "home").mkdir()
            Path(tmp, "home", "paragma.env").write_text("placeholder", encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "without provider credentials"):
                Bench("no-command", tmp, 1, 1, tmp).setup()


if __name__ == "__main__":
    unittest.main()
