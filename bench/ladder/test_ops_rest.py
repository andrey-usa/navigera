"""The ops stage's rest offsets: in [0, 1/60 s), the same for every tool,
reproducible from the seed; and the cells' mean and one-frame share. No
browser or tool needed."""
import importlib.util
from pathlib import Path
import sys
from types import SimpleNamespace
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE / 'contenders'))
import ops_agent
spec = importlib.util.spec_from_file_location('ladder', HERE / 'ladder.py')
ladder = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ladder)


def tool(code):
    args = SimpleNamespace(tool=code, engine='chrome', tag='', session='test',
                           navigera='/bin/navigera', chrome='/bin/chrome', own_browser=False)
    return ops_agent.Tool(args, 'http://fixture', {}, Path('/tmp'))


def run(t, op, seed, rep_offset, reps=5):
    """run_op with a fake op whose timed call follows the op's own rest (or
    none): returns the cell and every sleep before each timed call."""
    sleeps, seen = [], []

    def fake(self, rep):
        if op in ops_agent.OWN_REST_OPS:
            self.rest(ops_agent.SETUP_REST_S)
        seen.append(list(sleeps))
        sleeps.clear()
        return 20.0 + rep, 1, ''
    with patch.dict(ops_agent.Tool.OP_METHODS, {op: fake}), \
            patch.object(ops_agent.time, 'sleep', sleeps.append):
        cell = t.run_op(op, reps, seed, rep_offset)
    return cell, seen


class RestOffsets(unittest.TestCase):
    def test_in_one_frame_and_reproducible_from_the_seed(self):
        for op in ops_agent.OPS:
            offs = ops_agent.rest_offsets(45950542045, op, 10)
            self.assertEqual(len(offs), 10)
            self.assertTrue(all(0 <= x < 1 / 60 for x in offs), offs)
            self.assertEqual(offs, ops_agent.rest_offsets(45950542045, op, 10))
            self.assertNotEqual(offs, ops_agent.rest_offsets(7, op, 10))
        # A prefix: round 1 draws the cell's first 5, round 2 the next 5.
        self.assertEqual(ops_agent.rest_offsets(3, 'click', 5), ops_agent.rest_offsets(3, 'click', 10)[:5])
        # Spread over the frame, not a fixed phase.
        offs = ops_agent.rest_offsets(1, 'screenshot-720', 1000)
        self.assertLess(min(offs), 0.001)
        self.assertGreater(max(offs), 1 / 60 - 0.001)

    def test_every_tool_meets_the_same_offsets(self):
        for op in ('screenshot-720', 'screenshot', 'click', 'goto'):
            cells = {}
            for code in ('nv', 'ab', 'cdmcp', 'pwmcp'):
                r1, s1 = run(tool(code), op, 11, 0)
                r2, s2 = run(tool(code), op, 11, 5)
                cells[code] = (r1['rest_offsets_ms'] + r2['rest_offsets_ms'], s1 + s2)
            want = [round(x * 1000, 3) for x in ops_agent.rest_offsets(11, op, 10)]
            for code, (offs, sleeps) in cells.items():
                self.assertEqual(offs, want, (op, code))
                # The sleep before each timed call is the rest plus the offset
                # (or the offset alone for an op with no rest of its own).
                base = ops_agent.SETUP_REST_S if op in ops_agent.OWN_REST_OPS else 0.0
                self.assertEqual([round((s[-1] - base) * 1000, 3) for s in sleeps], want, (op, code))

    def test_no_offset_left_for_the_next_op(self):
        t = tool('nv')
        run(t, 'click', 5, 0)
        self.assertEqual(t.jitter_s, 0.0)


class OpsCells(unittest.TestCase):
    def test_mean_beside_median_and_one_frame_share(self):
        cell = {'runs_ms': [17.0, 17.5, 31.0, 30.5, 17.2, 31.2, 16.9, 30.8, 17.1, 31.0],
                'calls': 1, 'ok': True, 'errors': []}
        ladder.finish_ops_cell(cell, 10, [], 'screenshot-720')
        self.assertEqual(cell['one_frame'], 5)
        self.assertEqual(cell['mean_ms'], 24.02)
        self.assertEqual(cell['median_ms'], 24.0)
        self.assertEqual(ladder.ops_rank_ms('screenshot-720', cell), 24.02)
        other = {'runs_ms': [5.0, 6.0, 7.0], 'calls': 1, 'ok': True, 'errors': []}
        ladder.finish_ops_cell(other, 3, [], 'click')
        self.assertNotIn('one_frame', other)
        self.assertEqual(ladder.ops_rank_ms('click', other), 6.0)


class ClickFirst(unittest.TestCase):
    """click-first: per rep a fresh page_a (untimed goto), the tool's own
    fill (untimed), click's reset, then the one timed click on #search."""

    def nv(self):
        t = tool('nv')
        t.expected = {'visible_after_filter_widget': 12}
        page = {'seen': False}

        def cli(argv, env, op, **kw):
            if argv[3] == 'goto':
                page['seen'] = False
            t.log('timed' if op in ops_agent.OPS else op, op, 1.0, True, ' '.join(argv[3:]))
            return 1.0, ''

        def eval_value(expr):
            if expr == ops_agent.FIRST_STATE:
                new = 0 if page['seen'] else 1
                page['seen'] = True
                return f'12|{new}'
            return 1
        t.cli, t.eval_value = cli, eval_value
        return t, page

    def test_order_and_only_the_click_timed(self):
        t, _ = self.nv()
        with patch.object(ops_agent.time, 'sleep'):
            cell = t.run_op('click-first', 3)
        self.assertTrue(cell['ok'], cell)
        self.assertEqual(len(cell['runs_ms']), 3)
        rep = [(c['kind'], c['detail']) for c in t.calls[:3]]
        self.assertEqual(rep, [('setup', 'goto http://fixture/page_a.html'),
                               ('setup', 'fill --selector #q --value widget'),
                               ('timed', 'click --selector #search')])
        self.assertEqual([c['kind'] for c in t.calls].count('timed'), 3)

    def test_a_document_seen_before_fails_the_rep(self):
        t, page = self.nv()
        real = t.cli

        def no_goto(argv, env, op, **kw):
            ms, out = real(argv, env, op, **kw)
            if argv[3] == 'goto':
                page['seen'] = True  # the old document stayed
            return ms, out
        t.cli = no_goto
        with patch.object(ops_agent.time, 'sleep'):
            cell = t.run_op('click-first', 2)
        self.assertFalse(cell['ok'])
        self.assertIn('new document', cell['errors'][0])

    def test_library_fill_is_setup_and_click_timed(self):
        t = tool('pwff-node')
        t.expected = {'visible_after_filter_widget': 12}
        with patch.object(t, 'library_call', return_value=(2.0, None)) as call, \
                patch.object(t, 'eval_value', return_value='12|1'), \
                patch.object(ops_agent.time, 'sleep'):
            self.assertEqual(t.op_click_first(0), (2.0, 1, ''))
        names = [(c.args, c.kwargs) for c in call.call_args_list]
        self.assertEqual(names[0], (('goto',), {'url': 'http://fixture/page_a.html', 'phase': 'setup'}))
        self.assertEqual(names[1], (('fill',), {'selector': '#q', 'value': 'widget', 'phase': 'setup'}))
        self.assertEqual(names[-1], (('click',), {'selector': '#search'}))

    def test_on_page_a_before_the_page_c_ops(self):
        self.assertIn('click-first', ops_agent.OWN_REST_OPS)
        self.assertIn('click-first', ladder.OPS)
        first = ops_agent.OPS.index('click-first')
        self.assertTrue(all(ops_agent.OPS.index(op) > first for op in ops_agent.LARGE_OPS))


if __name__ == '__main__':
    unittest.main()
