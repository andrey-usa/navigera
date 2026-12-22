"""One CLI call's time (cli_agent.run): the wait for its exit blocks, so
Python's poll sleeps are in no cell; output, input, failures and the limit.
No browser or tool needed."""
import os
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE / 'contenders'))
import cli_agent

ENV = dict(os.environ)


def py(code):
    return [sys.executable, '-c', code]


class Run(unittest.TestCase):
    def test_a_process_that_outlives_its_pipes_is_not_polled_for(self):
        # Its pipes close 50 ms before it exits: a first poll always misses.
        code = 'import os, time; print("x", flush=True); os.close(1); os.close(2); time.sleep(0.05)'
        with patch('time.sleep', side_effect=AssertionError('the wait polls')):
            ms, out = cli_agent.run(py(code), ENV)
        self.assertEqual(out, 'x\n')
        self.assertGreaterEqual(ms, 50)

    def test_output_input_and_directory(self):
        ms, out = cli_agent.run(py('import os, sys; print(os.getcwd(), sys.stdin.read())'), ENV, cwd='/', stdin='in')
        self.assertEqual(out, '/ in\n')
        self.assertGreater(ms, 0)

    def test_a_failed_call_says_what_it_printed(self):
        with self.assertRaisesRegex(RuntimeError, r'exited 3\nstdout: o\n\nstderr: e'):
            cli_agent.run(py('import sys; print("o"); print("e", file=sys.stderr); sys.exit(3)'), ENV)

    def test_a_call_past_the_limit_is_killed(self):
        with patch.object(cli_agent, 'CALL_MAX_S', 0.3), \
                self.assertRaisesRegex(RuntimeError, r'still running after 0.3 s: killed'):
            cli_agent.run(py('import time; time.sleep(60)'), ENV)

    def test_a_missing_program_leaves_no_timer(self):
        import threading
        before = threading.active_count()
        with self.assertRaises(FileNotFoundError):
            cli_agent.run(['/no/such/program'], ENV)
        for t in threading.enumerate():
            if isinstance(t, threading.Timer):
                t.join(5)
        self.assertLessEqual(threading.active_count(), before)


if __name__ == '__main__':
    unittest.main()
