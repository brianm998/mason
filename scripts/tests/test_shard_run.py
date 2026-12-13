# SPDX-License-Identifier: GPL-3.0-or-later
"""test-shard.py run(): a leftover child of a finished executable does not hold the shard."""
import importlib.util
import os
import subprocess
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("test_shard", os.path.join(HERE, "..", "test-shard.py"))
shard = importlib.util.module_from_spec(spec)
spec.loader.exec_module(shard)


def alive(pid):
    try:
        os.kill(pid, 0)
    except OSError:
        return False
    return True


class RunTest(unittest.TestCase):
    def test_leftover_sleep_is_killed_and_named(self):
        import tempfile
        with tempfile.TemporaryDirectory() as d:
            pidfile = os.path.join(d, "pid")
            script = f"echo ok; sleep 600 & echo $! > {pidfile}; exit 0"
            status, out = shard.run(["sh", "-c", script], d, dict(os.environ), drain=0.3)
            with open(pidfile) as f:
                pid = int(f.read())
            self.assertEqual(status, 0)
            self.assertIn("ok\n", out)
            self.assertIn(f"left running after sh: pid {pid} `sleep 600`", out)
            for _ in range(100):
                if not alive(pid):
                    break
                subprocess.run(["sleep", "0.1"])
            self.assertFalse(alive(pid))

    def test_clean_exit_names_nothing(self):
        status, out = shard.run(["sh", "-c", "echo fine; exit 4"], ".", dict(os.environ))
        self.assertEqual((status, out), (4, "fine\n"))


if __name__ == "__main__":
    unittest.main()
