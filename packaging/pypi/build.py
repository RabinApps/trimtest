#!/usr/bin/env python3
"""Turn the release archives into PyPI wheels, one per platform:

    python3 packaging/pypi/build.py <archive-dir> <version> <out-dir> [--allow-missing]

Each wheel holds the `trimtest` binary of one archive as a script, so nothing is built or downloaded at install time.
Every archive must be present and match its .sha256, and its binary must be one the wheel's platform tags are true of.
--allow-missing, for trying this out locally, packages only those present. <version> is the crate version.
"""
import base64
import hashlib
import re
import struct
import sys
import tarfile
import zipfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent

# The Linux binaries are static (musl), so one wheel serves glibc and musl distributions alike. The macOS versions
# are rustc's minimum for each target.
PLATFORMS = [
    ("aarch64-apple-darwin", "macosx_11_0_arm64"),
    ("x86_64-apple-darwin", "macosx_10_12_x86_64"),
    ("aarch64-unknown-linux-musl", "manylinux_2_17_aarch64.manylinux2014_aarch64.musllinux_1_1_aarch64"),
    ("x86_64-unknown-linux-musl", "manylinux_2_17_x86_64.manylinux2014_x86_64.musllinux_1_1_x86_64"),
    ("aarch64-pc-windows-msvc", "win_arm64"),
    ("x86_64-pc-windows-msvc", "win_amd64"),
]

SUMMARY = "Run only the tests affected by a code change: test impact analysis for Python, JS/TS, Rust, Go, JVM, Swift, C/C++ and more."


class Refused(Exception):
    pass


def python_version(version):
    """The crate version in PEP 440 form."""
    match = re.fullmatch(r"(\d+\.\d+\.\d+)(?:-(dev|alpha|beta|rc)(?:\.(\d+))?)?", version)
    if not match:
        raise Refused(f"unsupported version {version!r}: expected X.Y.Z, optionally -dev, -alpha.N, -beta.N or -rc.N")
    release, kind, number = match.groups()
    if kind is None:
        return release
    suffix = {"dev": ".dev", "alpha": "a", "beta": "b", "rc": "rc"}[kind]
    return f"{release}{suffix}{number or 0}"


def check_linux(data, target):
    if data[:6] != b"\x7fELF\x02\x01":
        raise Refused(f"{target}: not a 64-bit ELF executable")
    if struct.unpack_from("<H", data, 18)[0] != {"x86_64": 0x3E, "aarch64": 0xB7}[target.split("-")[0]]:
        raise Refused(f"{target}: the binary is for another architecture")
    offset = struct.unpack_from("<Q", data, 32)[0]
    size, count = struct.unpack_from("<HH", data, 54)
    # PT_INTERP names a dynamic loader, which ties the binary to one libc.
    if any(struct.unpack_from("<I", data, offset + i * size)[0] == 3 for i in range(count)):
        raise Refused(f"{target}: not statically linked, so it cannot be tagged for both glibc and musl")


def check_macos(data, target, tag):
    if data[:4] != b"\xcf\xfa\xed\xfe":
        raise Refused(f"{target}: not a 64-bit Mach-O executable")
    if struct.unpack_from("<I", data, 4)[0] != {"x86_64": 0x01000007, "aarch64": 0x0100000C}[target.split("-")[0]]:
        raise Refused(f"{target}: the binary is for another architecture")
    count = struct.unpack_from("<I", data, 16)[0]
    offset, minimum = 32, None
    for _ in range(count):
        command, size = struct.unpack_from("<II", data, offset)
        if command == 0x32:  # LC_BUILD_VERSION
            minimum = struct.unpack_from("<I", data, offset + 12)[0]
        elif command == 0x24:  # LC_VERSION_MIN_MACOSX
            minimum = struct.unpack_from("<I", data, offset + 8)[0]
        offset += size
    if minimum is None:
        raise Refused(f"{target}: not a macOS executable: it names no minimum version")
    needs = (minimum >> 16, (minimum >> 8) & 0xFF)
    _, major, minor, _ = tag.split("_", 3)
    if needs > (int(major), int(minor)):
        raise Refused(f"{target}: the binary requires macOS {needs[0]}.{needs[1]}, newer than the tag {tag}")


def check_windows(data, target):
    if data[:2] != b"MZ":
        raise Refused(f"{target}: not a Windows executable")
    offset = struct.unpack_from("<I", data, 60)[0]
    if data[offset : offset + 4] != b"PE\0\0":
        raise Refused(f"{target}: not a Windows executable")
    if struct.unpack_from("<H", data, offset + 4)[0] != {"x86_64": 0x8664, "aarch64": 0xAA64}[target.split("-")[0]]:
        raise Refused(f"{target}: the binary is for another architecture")


def binary(archive, target):
    """The executable inside a release archive, checked against the archive's .sha256."""
    want = Path(f"{archive}.sha256").read_text().split()[0].lower()
    got = hashlib.sha256(archive.read_bytes()).hexdigest()
    if want != got:
        raise Refused(f"checksum mismatch for {archive}: expected {want}, got {got}")
    name = f"trimtest-{target}"
    if archive.suffix == ".zip":
        with zipfile.ZipFile(archive) as z:
            # Some Windows zip tools write backslashes.
            members = {entry.replace("\\", "/"): entry for entry in z.namelist()}
            return z.read(members[f"{name}/trimtest.exe"])
    with tarfile.open(archive) as t:
        return t.extractfile(f"{name}/trimtest").read()


def metadata(version):
    headers = [
        "Metadata-Version: 2.4",
        "Name: trimtest",
        f"Version: {version}",
        f"Summary: {SUMMARY}",
        "Keywords: testing,test-selection,test-impact-analysis,affected-tests,pytest,ci,monorepo,coverage",
        "License-Expression: Apache-2.0",
        "License-File: LICENSE",
        "Classifier: Development Status :: 4 - Beta",
        "Classifier: Environment :: Console",
        "Classifier: Intended Audience :: Developers",
        "Classifier: Operating System :: MacOS",
        "Classifier: Operating System :: Microsoft :: Windows",
        "Classifier: Operating System :: POSIX :: Linux",
        "Classifier: Programming Language :: Rust",
        "Classifier: Topic :: Software Development :: Testing",
        "Requires-Python: >=3.8",
        "Project-URL: Homepage, https://trimtest.dev",
        "Project-URL: Documentation, https://trimtest.dev",
        "Project-URL: Source, https://github.com/RabinApps/trimtest",
        "Project-URL: Issues, https://github.com/RabinApps/trimtest/issues",
        "Project-URL: Sponsor, https://trimtest.dev/project/support/",
        "Project-URL: Sponsor on GitHub, https://github.com/sponsors/RabinApps",
        "Project-URL: Changelog, https://trimtest.dev/trust/changelog/",
        "Description-Content-Type: text/markdown",
    ]
    return "\n".join(headers) + "\n\n" + (HERE / "README.md").read_text(encoding="utf-8")


def write_wheel(out, version, tag, exe, data):
    data_dir, info = f"trimtest-{version}.data", f"trimtest-{version}.dist-info"
    wheel = ["Wheel-Version: 1.0", "Generator: trimtest packaging/pypi/build.py", "Root-Is-Purelib: false"]
    wheel += [f"Tag: py3-none-{platform}" for platform in tag.split(".")]
    files = [
        (f"{data_dir}/scripts/{exe}", data, 0o755),
        (f"{info}/METADATA", metadata(version).encode(), 0o644),
        (f"{info}/WHEEL", ("\n".join(wheel) + "\n").encode(), 0o644),
        (f"{info}/licenses/LICENSE", (REPO / "LICENSE").read_bytes(), 0o644),
    ]
    record = []
    for name, content, _ in files:
        digest = base64.urlsafe_b64encode(hashlib.sha256(content).digest()).rstrip(b"=").decode()
        record.append(f"{name},sha256={digest},{len(content)}")
    record.append(f"{info}/RECORD,,")
    files.append((f"{info}/RECORD", ("\n".join(record) + "\n").encode(), 0o644))

    path = out / f"trimtest-{version}-py3-none-{tag}.whl"
    with zipfile.ZipFile(path, "w") as z:
        for name, content, mode in files:
            # A fixed date, so the same archives always give the same wheel.
            entry = zipfile.ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
            entry.external_attr = (0o100000 | mode) << 16
            entry.compress_type = zipfile.ZIP_DEFLATED
            z.writestr(entry, content)
    return path


def build(archives, version, out, allow_missing):
    version = python_version(version)
    # Everything is read and checked before anything is written, so a refusal leaves no wheels behind.
    found = []
    for target, tag in PLATFORMS:
        windows = "windows" in target
        archive = archives / f"trimtest-{target}.{'zip' if windows else 'tar.gz'}"
        if not archive.exists():
            if allow_missing:
                continue
            raise Refused(f"missing release archive {archive}")
        data = binary(archive, target)
        if windows:
            check_windows(data, target)
        elif "apple" in target:
            check_macos(data, target, tag)
        else:
            check_linux(data, target)
        found.append((tag, "trimtest.exe" if windows else "trimtest", data))
    if not found:
        raise Refused(f"no release archives in {archives}")
    out.mkdir(parents=True, exist_ok=True)
    return [write_wheel(out, version, tag, exe, data) for tag, exe, data in found]


def main(argv):
    args = [a for a in argv if a != "--allow-missing"]
    if len(args) != 3:
        print("usage: build.py <archive-dir> <version> <out-dir> [--allow-missing]", file=sys.stderr)
        return 2
    try:
        wheels = build(Path(args[0]), args[1], Path(args[2]), "--allow-missing" in argv)
    except Refused as refusal:
        print(f"error: {refusal}", file=sys.stderr)
        return 1
    for wheel in wheels:
        print(f"built {wheel}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
