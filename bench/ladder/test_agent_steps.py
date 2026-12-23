"""The agent-tools table's two times: every tool's browser start is in the
first page, never in the time per step, whichever call starts it. No browser
or tool needed."""
from pathlib import Path
import sys
import unittest

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE / 'contenders')]
import cli_agent
import ladder
from agent_steps import EXTRA_OPS, first_page_ms, step_ms

SESSION = ('eval title', 'eval count', 'eval extract', 'snapshot', 'fill', 'click', 'eval visible',
           'screenshot', 'tab new', 'eval title b', 'eval rows')


def steps(before, each=10.0, after=()):
    return [{'op': o, 'ms': m} for o, m in [*before, *((op, each) for op in SESSION), *after]]


class Times(unittest.TestCase):
    def test_a_start_inside_the_first_navigation_is_not_charged_to_the_steps(self):
        # Run 50994580658: navigera starts in `start`, agent-browser in its
        # first `open`. A mean over every call but `start` read 21 against
        # 81 ms for sessions whose steps took 20 and 24.
        apart = steps([('start', 200.0), ('goto', 40.0)])
        inside = steps([('goto', 700.0)])
        self.assertEqual(step_ms(apart), 10.0)
        self.assertEqual(step_ms(inside), 10.0)
        self.assertEqual(first_page_ms(apart), 240.0)
        self.assertEqual(first_page_ms(inside), 700.0)

    def test_a_server_start_and_its_page_list_count_as_start(self):
        s = steps([('start', 212.0), ('list pages', 504.0), ('goto', 176.0)])
        self.assertEqual((first_page_ms(s), step_ms(s)), (892.0, 10.0))

    def test_the_end_and_the_extra_steps_are_in_neither(self):
        s = steps([('goto', 5.0)], after=[('snapshot b', 900.0), ('close', 900.0), ('exit', 900.0),
                                          ('start warm', 900.0), ('quit warm', 900.0)])
        self.assertEqual((first_page_ms(s), step_ms(s)), (5.0, 10.0))

    def test_batch_has_no_time_per_step(self):
        s = [{'op': 'start', 'ms': 200.0}, {'op': 'batch goto+evals', 'ms': 60.0}, {'op': 'snapshot', 'ms': 20.0}]
        self.assertEqual((first_page_ms(s), step_ms(s)), (None, None))

    def test_the_extra_steps_are_the_contenders_own(self):
        self.assertEqual(tuple(EXTRA_OPS), tuple(cli_agent.EXTRA_OPS))


class Medians(unittest.TestCase):
    def test_a_slow_session_moves_no_published_time(self):
        def run(each, wall):
            s = steps([('goto', each)], each)
            return {'ok': True, 'wall_s': wall, 'total_wall_s': wall, 'calls': 12, 'steps': s,
                    'first_page_ms': first_page_ms(s), 'step_ms': step_ms(s)}
        m = ladder.agent_medians([run(10.0, 1.0), run(500.0, 9.0), run(12.0, 1.2)])
        self.assertEqual((m['wall_s'], m['first_page_ms'], m['step_ms']), (1.2, 12.0, 12.0))
        self.assertEqual({s['ms'] for s in m['steps']}, {12.0})


if __name__ == '__main__':
    unittest.main()
