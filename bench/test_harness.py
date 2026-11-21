#!/usr/bin/env python3
"""Regression test for the bench harness: a timeout must kill descendants that started their own
session (swift-test -> xctest does), not just the process group. Run: python3 bench/test_harness.py"""
import os, signal, sys, tempfile, time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import bench


def alive(pid):
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False


def main():
    # Without the fix run() blocks forever on the orphaned child; fail instead of hanging.
    signal.signal(signal.SIGALRM, lambda *_: (_ for _ in ()).throw(SystemExit("FAIL: run() hung after the timeout")))
    signal.alarm(30)
    with tempfile.TemporaryDirectory() as d:
        pidfile = Path(d) / "grandchild.pid"
        # The child starts a grandchild in a NEW session that spins forever, then waits on it.
        script = (
            "import os, subprocess, sys\n"
            f"p = subprocess.Popen([sys.executable, '-c', 'import time\\nwhile True: time.sleep(0.1)'], start_new_session=True)\n"
            f"open({str(pidfile)!r}, 'w').write(str(p.pid))\n"
            "p.wait()\n"
        )
        t = time.time()
        rc, out, _ = bench.run([sys.executable, "-c", script], d, dict(os.environ), timeout=3)
        elapsed = time.time() - t
        assert rc == 124, f"expected the timeout code, got {rc}"
        assert elapsed < 15, f"run() should return soon after the timeout, took {elapsed:.0f}s"
        pid = int(pidfile.read_text())
        time.sleep(0.5)
        if alive(pid):
            os.kill(pid, 9)
            raise SystemExit("FAIL: the grandchild in its own session survived the timeout")
    print("ok: timeout kills grandchildren that started their own session")


if __name__ == "__main__":
    main()
