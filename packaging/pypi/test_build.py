# python3 -m unittest discover -s packaging/pypi -v
import base64
import csv
import hashlib
import io
import struct
import subprocess
import sys
import tarfile
import tempfile
import unittest
import zipfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
BUILD = HERE / "build.py"
LICENSE = (HERE.parent.parent / "LICENSE").read_bytes()


def elf(machine, interpreter=False):
    """A 64-bit little-endian ELF header with one program header: PT_LOAD, or PT_INTERP for a dynamic binary."""
    ident = b"\x7fELF\x02\x01\x01" + bytes(9)
    header = struct.pack("<HHIQQQIHHHHHH", 2, machine, 1, 0, 64, 0, 0, 64, 56, 1, 0, 0, 0)
    return ident + header + struct.pack("<IIQQQQQQ", 3 if interpreter else 1, 5, 0, 0, 0, 0, 0, 0)


def macho(cputype, minos, command=0x32):
    """A thin 64-bit Mach-O header with a LC_BUILD_VERSION (0x32) or LC_VERSION_MIN_MACOSX (0x24) command."""
    version = (minos[0] << 16) | (minos[1] << 8)
    if command == 0x32:
        load = struct.pack("<IIIIII", 0x32, 24, 1, version, version, 0)
    else:
        load = struct.pack("<IIII", command, 16, version, version)
    return struct.pack("<IIIIIIII", 0xFEEDFACF, cputype, 0, 2, 1, len(load), 0, 0) + load


def pe(machine):
    return b"MZ" + bytes(58) + struct.pack("<I", 64) + b"PE\0\0" + struct.pack("<H", machine) + bytes(18)


BINARIES = {
    "aarch64-apple-darwin": macho(0x0100000C, (11, 0)),
    "x86_64-apple-darwin": macho(0x01000007, (10, 12), command=0x24),
    "aarch64-unknown-linux-musl": elf(0xB7),
    "x86_64-unknown-linux-musl": elf(0x3E),
    "aarch64-pc-windows-msvc": pe(0xAA64),
    "x86_64-pc-windows-msvc": pe(0x8664),
}

TAGS = {
    "macosx_11_0_arm64": "aarch64-apple-darwin",
    "macosx_10_12_x86_64": "x86_64-apple-darwin",
    "manylinux_2_17_aarch64.manylinux2014_aarch64.musllinux_1_1_aarch64": "aarch64-unknown-linux-musl",
    "manylinux_2_17_x86_64.manylinux2014_x86_64.musllinux_1_1_x86_64": "x86_64-unknown-linux-musl",
    "win_arm64": "aarch64-pc-windows-msvc",
    "win_amd64": "x86_64-pc-windows-msvc",
}


def archive(directory, target, binary, separator="/"):
    """One release archive and its .sha256, as release.yml lays them out."""
    name = f"trimtest-{target}"
    if "windows" in target:
        path = directory / f"{name}.zip"
        with zipfile.ZipFile(path, "w") as z:
            z.writestr(f"{name}{separator}trimtest.exe", binary)
    else:
        path = directory / f"{name}.tar.gz"
        with tarfile.open(path, "w:gz") as t:
            info = tarfile.TarInfo(f"{name}/trimtest")
            info.size = len(binary)
            t.addfile(info, io.BytesIO(binary))
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    (directory / f"{path.name}.sha256").write_text(f"{digest}  {path.name}\n")
    return path


class BuildTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dist = Path(tmp.name) / "dist"
        self.out = Path(tmp.name) / "out"
        self.dist.mkdir()

    def release(self, **override):
        for target, binary in BINARIES.items():
            archive(self.dist, target, override.get(target.replace("-", "_"), binary))

    def build(self, *extra, version="1.2.3"):
        command = [sys.executable, str(BUILD), str(self.dist), version, str(self.out), *extra]
        return subprocess.run(command, capture_output=True, text=True)

    def wheels(self):
        return sorted(p.name for p in self.out.glob("*.whl"))

    def refuses(self, message, *extra, **kwargs):
        result = self.build(*extra, **kwargs)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertRegex(result.stderr, message)
        self.assertEqual(self.wheels(), [])

    def test_one_wheel_per_platform_holding_that_archives_binary(self):
        self.release()
        result = self.build()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.wheels(), sorted(f"trimtest-1.2.3-py3-none-{tag}.whl" for tag in TAGS))
        for tag, target in TAGS.items():
            exe = "trimtest.exe" if "windows" in target else "trimtest"
            with zipfile.ZipFile(self.out / f"trimtest-1.2.3-py3-none-{tag}.whl") as wheel:
                script = f"trimtest-1.2.3.data/scripts/{exe}"
                self.assertEqual(wheel.read(script), BINARIES[target])
                self.assertEqual(wheel.getinfo(script).external_attr >> 16, 0o100755)

    def test_metadata(self):
        self.release()
        self.assertEqual(self.build().returncode, 0)
        tag = "manylinux_2_17_x86_64.manylinux2014_x86_64.musllinux_1_1_x86_64"
        with zipfile.ZipFile(self.out / f"trimtest-1.2.3-py3-none-{tag}.whl") as wheel:
            info = "trimtest-1.2.3.dist-info"
            declared = wheel.read(f"{info}/WHEEL").decode().splitlines()
            self.assertIn("Wheel-Version: 1.0", declared)
            self.assertIn("Root-Is-Purelib: false", declared)
            self.assertEqual(
                [line for line in declared if line.startswith("Tag:")],
                [f"Tag: py3-none-{platform}" for platform in tag.split(".")],
            )
            metadata = wheel.read(f"{info}/METADATA").decode()
            headers, _, body = metadata.partition("\n\n")
            for header in (
                "Metadata-Version: 2.4",
                "Name: trimtest",
                "Version: 1.2.3",
                "License-Expression: Apache-2.0",
                "License-File: LICENSE",
                "Requires-Python: >=3.8",
                "Description-Content-Type: text/markdown",
            ):
                self.assertIn(header, headers.splitlines())
            self.assertIn("uvx trimtest", body)
            self.assertEqual(wheel.read(f"{info}/licenses/LICENSE"), LICENSE)

            rows = {row[0]: row[1:] for row in csv.reader(io.StringIO(wheel.read(f"{info}/RECORD").decode()))}
            self.assertEqual(sorted(rows), sorted(wheel.namelist()))
            self.assertEqual(rows.pop(f"{info}/RECORD"), ["", ""])
            for name, (digest, size) in rows.items():
                data = wheel.read(name)
                expected = base64.urlsafe_b64encode(hashlib.sha256(data).digest()).rstrip(b"=").decode()
                self.assertEqual((digest, size), (f"sha256={expected}", str(len(data))), name)

    def test_the_project_page_points_to_the_repository_issues_site_and_sponsorship(self):
        self.release()
        self.assertEqual(self.build().returncode, 0)
        tag = "manylinux_2_17_x86_64.manylinux2014_x86_64.musllinux_1_1_x86_64"
        with zipfile.ZipFile(self.out / f"trimtest-1.2.3-py3-none-{tag}.whl") as wheel:
            metadata = wheel.read("trimtest-1.2.3.dist-info/METADATA").decode()
        headers, _, body = metadata.partition("\n\n")
        urls = dict(line[len("Project-URL: ") :].split(", ", 1) for line in headers.splitlines() if line.startswith("Project-URL: "))
        self.assertEqual(urls["Homepage"], "https://trimtest.dev")
        self.assertEqual(urls["Source"], "https://github.com/RabinApps/trimtest")
        self.assertEqual(urls["Issues"], "https://github.com/RabinApps/trimtest/issues")
        self.assertEqual(urls["Sponsor"], "https://trimtest.dev/project/support/")
        self.assertEqual(urls["Sponsor on GitHub"], "https://github.com/sponsors/RabinApps")
        self.assertIn("Sponsored by [SupDesk](https://supdesk.app)", body)

    def test_the_same_archives_give_the_same_wheels(self):
        self.release()
        self.assertEqual(self.build().returncode, 0)
        first = {p.name: p.read_bytes() for p in self.out.glob("*.whl")}
        self.assertEqual(self.build().returncode, 0)
        self.assertEqual(first, {p.name: p.read_bytes() for p in self.out.glob("*.whl")})

    def test_cargo_versions_become_pep_440(self):
        self.release()
        for cargo, python in {"0.1.8-dev": "0.1.8.dev0", "1.0.0-rc.1": "1.0.0rc1", "1.0.0-beta.2": "1.0.0b2"}.items():
            result = self.build(version=cargo)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue((self.out / f"trimtest-{python}-py3-none-win_amd64.whl").exists(), self.wheels())

    def test_an_unknown_version_form_is_refused(self):
        self.release()
        for version in ("v1.2.3", "1.2", "1.2.3-nightly", "1.2.3+build"):
            self.refuses("version", version=version)

    def test_a_release_missing_an_archive_is_not_packaged(self):
        self.release()
        (self.dist / "trimtest-x86_64-pc-windows-msvc.zip").unlink()
        self.refuses("missing release archive")

    def test_allow_missing_packages_those_present(self):
        archive(self.dist, "aarch64-apple-darwin", BINARIES["aarch64-apple-darwin"])
        result = self.build("--allow-missing")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.wheels(), ["trimtest-1.2.3-py3-none-macosx_11_0_arm64.whl"])

    def test_no_archives_at_all(self):
        self.refuses("no release archives", "--allow-missing")

    def test_a_tampered_archive_is_refused(self):
        self.release()
        (self.dist / "trimtest-x86_64-pc-windows-msvc.zip").write_bytes(b"tampered")
        self.refuses("checksum mismatch")

    def test_windows_zips_with_backslash_names_are_read(self):
        archive(self.dist, "x86_64-pc-windows-msvc", pe(0x8664), separator="\\")
        result = self.build("--allow-missing")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_a_dynamically_linked_linux_binary_is_not_tagged_for_every_libc(self):
        self.release(x86_64_unknown_linux_musl=elf(0x3E, interpreter=True))
        self.refuses("not statically linked")

    def test_a_binary_for_another_architecture_is_refused(self):
        for target, binary in (
            ("x86_64_unknown_linux_musl", elf(0xB7)),
            ("aarch64_apple_darwin", macho(0x01000007, (11, 0))),
            ("x86_64_pc_windows_msvc", pe(0xAA64)),
        ):
            self.release(**{target: binary})
            self.refuses("architecture")

    def test_a_macos_binary_newer_than_its_tag_is_refused(self):
        self.release(x86_64_apple_darwin=macho(0x01000007, (10, 15)))
        self.refuses("requires macOS 10.15")

    def test_a_file_that_is_not_the_platforms_executable_is_refused(self):
        for target in ("x86_64_unknown_linux_musl", "aarch64_apple_darwin", "x86_64_pc_windows_msvc"):
            self.release(**{target: b"#!/bin/sh\necho no\n"})
            self.refuses("not an? ")


if __name__ == "__main__":
    unittest.main()
