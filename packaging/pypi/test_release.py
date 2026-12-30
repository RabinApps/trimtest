import re
import unittest
from pathlib import Path

WORKFLOW = Path(__file__).resolve().parents[2] / ".github" / "workflows" / "release.yml"


def job(name):
    """The text of one job in release.yml."""
    match = re.search(rf"^  {name}:\n(.*?)(?=^  \S|\Z)", WORKFLOW.read_text(encoding="utf-8"), re.M | re.S)
    return match.group(1) if match else ""


class ReleaseTest(unittest.TestCase):
    def test_the_macos_and_windows_wheels_are_installed_before_anything_is_published(self):
        build = job("build")
        step = re.search(r"- name: The PyPI wheel of this archive installs and runs\n(.*?)(?=^      - )", build, re.M | re.S)
        self.assertIsNotNone(step)
        self.assertIn("packaging/pypi/build.py", step.group(1))
        self.assertIn("--version", step.group(1))
        # The condition names the targets whose runner is of the wheel's own platform.
        for target, runner in (
            ("aarch64-apple-darwin", "macos-latest"),
            ("x86_64-pc-windows-msvc", "windows-latest"),
            ("aarch64-pc-windows-msvc", "windows-11-arm"),
        ):
            self.assertIn(f"{{ target: {target}, os: {runner} }}", build)
        self.assertIn("if: runner.os == 'Windows' || matrix.target == 'aarch64-apple-darwin'", step.group(1))
        self.assertIn("needs: build", job("publish"))


if __name__ == "__main__":
    unittest.main()
