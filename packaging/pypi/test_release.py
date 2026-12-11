import re
import unittest
from pathlib import Path

WORKFLOW = Path(__file__).resolve().parents[2] / ".github" / "workflows" / "release.yml"


def job(name):
    """The text of one job in release.yml."""
    match = re.search(rf"^  {name}:\n(.*?)(?=^  \S|\Z)", WORKFLOW.read_text(encoding="utf-8"), re.M | re.S)
    return match.group(1) if match else ""


class ReleaseTest(unittest.TestCase):
    def test_the_macos_and_windows_wheels_are_installed_before_publishing(self):
        install = job("pypi-install")
        for runner in ("macos-latest", "windows-latest", "windows-11-arm"):
            self.assertIn(runner, install)
        self.assertIn("pypi-wheels", install)
        self.assertIn("--version", install)
        self.assertRegex(job("pypi"), r"needs: \[[^\]]*\bpypi-install\b")


if __name__ == "__main__":
    unittest.main()
