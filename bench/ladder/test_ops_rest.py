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


class OpsRounds(unittest.TestCase):
    def bench(self, **kw):
        """bench_ops on one arm with a fake ops_agent run: returns the cell,
        each round's --rep-offset and publish.json."""
        import json
        import tempfile
        offsets = []
        self.asked = []

        def fake_run(cmd, env, timeout, tag):
            dest = Path(cmd[cmd.index('--out') + 1])
            self.asked.append(cmd[cmd.index('--ops') + 1])
            reps = int(cmd[cmd.index('--reps') + 1])
            first = int(cmd[cmd.index('--rep-offset') + 1])
            offsets.append(first)
            seed = int(cmd[cmd.index('--rest-seed') + 1])
            doc = {'ops': {op: {'runs_ms': [float(first + i) for i in range(reps)], 'ok': True,
                                'calls': 1, 'rest_offsets_ms': [
                                    round(x * 1000, 3) for x in
                                    ops_agent.rest_offsets(seed, op, first + reps)[first:]]}
                           for op in self.asked[-1].split(',')}}
            (dest / f'ops-{cmd[cmd.index("--tag") + 1]}.json').write_text(json.dumps(doc))
            return 0, 0, 0, b'{}'
        with tempfile.TemporaryDirectory() as d, \
                patch.dict('os.environ', {'LADDER_REST_SEED': '17'}), \
                patch('shutil.which', return_value=None), \
                patch.object(ladder, 'run_once', side_effect=fake_run), \
                patch.object(ladder, 'kill_stray_chrome'), patch.object(ladder, 'kill_agent_daemons'):
            results, _ = ladder.bench_ops({'nv-serve': {}}, {}, Path(d), 'test', {},
                                          {'navigera'}, **kw)
            ladder.write_publish_json(Path(d), {}, {}, 1, 'test', ops_results=results)
            doc = json.loads((Path(d) / 'publish.json').read_text())
        return results['navigera']['cells']['goto'], offsets, doc

    def test_default_is_two_rounds_of_five(self):
        self.assertEqual(ladder.OPS_ROUNDS, 2)
        cell, offsets, doc = self.bench()
        self.assertEqual(offsets, [0, 5])
        self.assertEqual(cell['reps'], 10)
        self.assertTrue(cell['complete'])
        self.assertEqual(doc['ops_rest']['rounds'], 2)
        self.assertEqual(doc['ops_rest']['reps_per_round'], 5)
        self.assertEqual(doc['ops_rest']['offsets_ms']['goto'],
                         [round(x * 1000, 3) for x in ops_agent.rest_offsets(17, 'goto', 10)])

    def test_more_rounds_extend_the_same_reps(self):
        two, _, doc2 = self.bench()
        six, offsets, doc6 = self.bench(rounds=6)
        self.assertEqual(offsets, [0, 5, 10, 15, 20, 25])
        self.assertEqual(six['reps'], 30)
        self.assertTrue(six['complete'])
        self.assertEqual(six['runs_ms'][:10], two['runs_ms'])
        self.assertEqual(doc6['ops_rest']['rounds'], 6)
        # Rep k rests the same whatever the rounds.
        offs6 = doc6['ops_rest']['offsets_ms']['goto']
        self.assertEqual(len(offs6), 30)
        self.assertEqual(offs6[:10], doc2['ops_rest']['offsets_ms']['goto'])

    def test_rounds_bound(self):
        import argparse
        import subprocess
        self.assertEqual(ladder.ops_rounds_arg('1'), (1, 5))
        self.assertEqual(ladder.ops_rounds_arg('24x20'), (24, 20))
        for bad in ('0', '-1', '2.5', 'six', '', 'x5', '3x', '3x0', '0x5', '1x2x3', '99999'):
            with self.assertRaises(argparse.ArgumentTypeError, msg=bad) as e:
                ladder.ops_rounds_arg(bad)
            self.assertIn('RxN', str(e.exception))
        few = ('click-after-read', 'click-other')
        for rounds, reps, cells, why in (
                (12, 5, ladder.OPS, None), (13, 5, ladder.OPS, 'at most 12 rounds'),
                (2, 6, ladder.OPS, '--ops-cells'), (24, 20, few, None), (40, 31, few, None),
                (41, 5, few, 'at most 40 rounds'), (5, 41, few, '40 reps a round'),
                (40, 32, few, '2560 reps per arm')):
            got = ladder.ops_size_error(rounds, reps, cells)
            if why is None:
                self.assertIsNone(got, (rounds, reps))
            else:
                self.assertIn(why, got)
        # The CLI refuses it before it needs a browser or a binary.
        r = subprocess.run([sys.executable, str(HERE / 'ladder.py'), '--out-dir', '/nonexistent',
                            '--check-args', '--ops-rounds', '13'],
                           capture_output=True, text=True, timeout=60)
        self.assertEqual(r.returncode, 2)
        self.assertIn('--ops-rounds 13x5', r.stderr)
        self.assertIn('at most 12 rounds', r.stderr)

    def test_cells_arg(self):
        import argparse
        self.assertEqual(ladder.ops_cells_arg(''), ladder.OPS)
        # The round's own order, whatever order they are named in.
        self.assertEqual(ladder.ops_cells_arg('click-other, fill'), ('fill', 'click-other'))
        with self.assertRaises(argparse.ArgumentTypeError) as e:
            ladder.ops_cells_arg('fill,clik')
        self.assertIn('no op named clik', str(e.exception))

    def test_the_two_scripts_name_the_same_ops(self):
        self.assertEqual(ladder.OPS, ops_agent.OPS)

    def test_a_narrowed_run_measures_only_its_cells(self):
        cell, offsets, doc = self.bench(rounds=3, reps=20, ops=('goto', 'click-other'))
        self.assertEqual(self.asked, ['goto,click-other'] * 3)
        self.assertEqual(offsets, [0, 20, 40])
        self.assertEqual(cell['reps'], 60)
        self.assertTrue(cell['complete'])
        self.assertEqual(len(cell['round_ms']), 3)
        self.assertEqual(doc['ops_rest']['reps_per_round'], 20)
        self.assertTrue(doc['ops'][0]['ok'])
        cells = doc['ops'][0]['cells']
        self.assertTrue(cells['click-other']['complete'])
        self.assertEqual(cells['fill']['not_run'], 'not in --ops-cells')
        self.assertFalse(cells['fill']['complete'])
        self.assertEqual(cells['fill']['runs_ms'], [])
        self.assertNotIn('errors', cells['fill'])

    def test_ops_agent_runs_the_named_ops_in_order(self):
        import json
        import tempfile
        ran = []

        def run_op(self, op, reps, seed=0, first=0):
            ran.append(op)
            return {'runs_ms': [1.0] * reps, 'median_ms': 1.0, 'calls': 1, 'ok': True}
        with tempfile.TemporaryDirectory() as d, \
                patch.dict('os.environ', {'LADDER_BASE': 'http://127.0.0.1:1'}), \
                patch.object(ops_agent, 'FIXTURES', Path(d)), patch.object(ops_agent, 'preflight'), \
                patch.object(ops_agent.Tool, 'start'), patch.object(ops_agent.Tool, 'close'), \
                patch.object(ops_agent.Tool, 'run_op', run_op), patch('builtins.print'):
            (Path(d) / 'expected.json').write_text('{}')
            argv = ['ops_agent.py', '--tool', 'nv', '--reps', '3', '--out', d]
            with patch.object(sys, 'argv', argv + ['--ops', 'click-other,fill']):
                self.assertEqual(ops_agent.main(), 0)
            self.assertEqual(ran, ['fill', 'click-other'])
            doc = json.loads((Path(d) / 'ops-nv.json').read_text())
            self.assertEqual(sorted(doc['ops']), ['click-other', 'fill'])
            ran.clear()
            with patch.object(sys, 'argv', argv):
                self.assertEqual(ops_agent.main(), 0)
            self.assertEqual(ran, list(ladder.OPS))
            with patch.object(sys, 'argv', argv + ['--ops', 'clik']), patch('sys.stderr'), \
                    self.assertRaises(SystemExit):
                ops_agent.main()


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


class SnapshotFirst(unittest.TestCase):
    """snapshot-first: per rep a fresh page_a at a URL of its own (untimed
    goto and rest), then the snapshot op's own timed call and checks."""
    SNAP = '- heading "Search results" [level=1]\n- button "Search"\n' + '- generic\n' * 40

    def nv(self, keep_document=False, keep_url=False):
        t = tool('nv')
        page = {'seen': False, 'search': ''}

        def cli(argv, env, op, **kw):
            if argv[3] == 'goto':
                if not keep_document:
                    page['seen'] = False
                if not keep_url:
                    page['search'] = argv[4].partition('page_a.html')[2]
            t.log('timed' if op in ops_agent.OPS else op, op, 1.0, True, ' '.join(argv[3:]))
            return 1.0, self.SNAP if argv[3] == 'ax' else ''

        def eval_value(expr):
            self.assertEqual(expr, ops_agent.SNAP_FIRST_STATE)
            new = 0 if page['seen'] else 1
            page['seen'] = True
            return f"{new}|{page['search']}"
        t.cli, t.eval_value = cli, eval_value
        return t

    def test_goto_untimed_then_the_snapshot_timed(self):
        t = self.nv()
        with patch.object(ops_agent.time, 'sleep'):
            cell = t.run_op('snapshot-first', 3)
        self.assertTrue(cell['ok'], cell)
        self.assertEqual(cell['detail'], f'{len(self.SNAP.encode())} bytes')
        self.assertEqual([(c['kind'], c['detail']) for c in t.calls[:2]],
                         [('setup', 'goto http://fixture/page_a.html?first=0'), ('timed', 'ax')])
        self.assertEqual([c['kind'] for c in t.calls].count('timed'), 3)

    def test_every_rep_of_every_round_loads_a_url_of_its_own(self):
        # A reload of the URL the last read read lets a tool that keeps its
        # last read print it again: no two reps of the cell share one.
        urls = []
        for rep_offset in (0, 5):
            t = self.nv()
            with patch.object(ops_agent.time, 'sleep'):
                self.assertTrue(t.run_op('snapshot-first', 5, 0, rep_offset)['ok'])
            urls += [c['detail'] for c in t.calls if c['detail'].startswith('goto ')]
        self.assertEqual(urls, [f'goto http://fixture/page_a.html?first={i}' for i in range(10)])

    def test_a_page_at_another_url_fails_the_rep(self):
        t = self.nv(keep_url=True)
        with patch.object(ops_agent.time, 'sleep'):
            cell = t.run_op('snapshot-first', 1)
        self.assertFalse(cell['ok'])
        self.assertIn('?first=0', cell['errors'][0])

    def test_a_document_seen_before_fails_the_rep(self):
        t = self.nv(keep_document=True)
        with patch.object(ops_agent.time, 'sleep'):
            cell = t.run_op('snapshot-first', 2)
        self.assertFalse(cell['ok'])
        self.assertEqual(len(cell['runs_ms']), 1)
        self.assertIn('new document', cell['errors'][0])

    def test_library_without_a_snapshot_api_is_not_run(self):
        for code in ('ppff', 'wdioff'):
            cell = tool(code).run_op('snapshot-first', 10)
            self.assertIsNone(cell['median_ms'])
            self.assertIn('snapshot API', cell['not_run'])

    def test_library_snapshot_timed_goto_setup(self):
        t = tool('pwff-node')
        with patch.object(t, 'library_call', return_value=(2.0, self.SNAP)) as call, \
                patch.object(t, 'eval_value', return_value='1|?first=0'), \
                patch.object(ops_agent.time, 'sleep'):
            self.assertEqual(t.op_snapshot_first(0), (2.0, 1, f'{len(self.SNAP.encode())} bytes'))
        self.assertEqual([(c.args, c.kwargs) for c in call.call_args_list],
                         [(('goto',), {'url': 'http://fixture/page_a.html?first=0', 'phase': 'setup'}),
                          (('snapshot',), {})])

    def test_next_to_click_first_before_the_page_c_ops(self):
        self.assertIn('snapshot-first', ops_agent.OWN_REST_OPS)
        self.assertEqual(ladder.OPS, ops_agent.OPS)
        i = ops_agent.OPS.index('snapshot-first')
        self.assertEqual(ops_agent.OPS[i - 1], 'click-first')
        self.assertTrue(all(ops_agent.OPS.index(op) > i for op in ops_agent.LARGE_OPS))



class Snapshot(unittest.TestCase):
    """snapshot: per rep the status line written (untimed) and a rest, then
    the timed read: never the page the last read read."""
    SNAP = SnapshotFirst.SNAP

    def test_each_rep_reads_a_page_changed_since_the_last_read(self):
        t = tool('nv')
        order = []

        def cli(argv, env, op, **kw):
            order.append((op, ' '.join(argv[3:])))
            return 1.0, self.SNAP if argv[3] == 'ax' else '1'
        t.cli = cli
        sleeps = []
        with patch.object(ops_agent.time, 'sleep', sleeps.append):
            cell = t.run_op('snapshot', 3, 0, 5)
        self.assertTrue(cell['ok'], cell)
        marks = [d for op, d in order if op == 'verify']
        self.assertEqual(len(marks), 3)
        for i, mark in enumerate(marks):
            self.assertIn(f"textContent='read {5 + i}'", mark)
        self.assertEqual([op for op, _ in order], ['verify', 'snapshot'] * 3)
        # The reset's rest before each timed read, nothing more.
        self.assertEqual(len(sleeps), 3)
        self.assertTrue(all(ops_agent.SETUP_REST_S <= s < ops_agent.SETUP_REST_S + 1 / 60 for s in sleeps))


class SnapshotAgain(unittest.TestCase):
    """snapshot-again: per rep a fresh page_a (untimed goto), the tool's own
    first snapshot untimed and a rest, then the snapshot op's own timed call
    and checks."""
    SNAP = SnapshotFirst.SNAP

    def nv(self, keep_document=False):
        t = tool('nv')
        page = {'seen': False}

        def cli(argv, env, op, **kw):
            if argv[3] == 'goto' and not keep_document:
                page['seen'] = False
            t.log('timed' if op in ops_agent.OPS else op, op, 1.0, True, ' '.join(argv[3:]))
            return 1.0, self.SNAP if argv[3] == 'ax' else ''

        def eval_value(expr):
            self.assertEqual(expr, ops_agent.SNAP_AGAIN_STATE)
            new = 0 if page['seen'] else 1
            page['seen'] = True
            return new
        t.cli, t.eval_value = cli, eval_value
        return t

    def test_goto_and_first_snapshot_untimed_then_the_second_timed(self):
        t = self.nv()
        with patch.object(ops_agent.time, 'sleep'):
            cell = t.run_op('snapshot-again', 3)
        self.assertTrue(cell['ok'], cell)
        self.assertEqual(cell['detail'], f'{len(self.SNAP.encode())} bytes')
        self.assertEqual([(c['kind'], c['detail']) for c in t.calls],
                         [('setup', 'goto http://fixture/page_a.html'), ('setup', 'ax'),
                          ('timed', 'ax')] * 3)

    def test_a_rest_between_the_two_reads(self):
        t = self.nv()
        order = []
        cli = t.cli
        t.cli = lambda argv, env, op, **kw: (order.append(argv[3]), cli(argv, env, op, **kw))[1]
        with patch.object(ops_agent.time, 'sleep', side_effect=lambda s: order.append('rest')):
            t.op_snapshot_again(0)
        self.assertEqual(order, ['goto', 'rest', 'ax', 'rest', 'ax'])

    def test_a_document_seen_before_fails_the_rep(self):
        t = self.nv(keep_document=True)
        with patch.object(ops_agent.time, 'sleep'):
            cell = t.run_op('snapshot-again', 2)
        self.assertFalse(cell['ok'])
        self.assertEqual(len(cell['runs_ms']), 1)
        self.assertIn('new document', cell['errors'][0])

    def test_a_failed_first_read_fails_the_rep(self):
        t = self.nv()
        cli = t.cli
        def bad_first(argv, env, op, **kw):
            ms, out = cli(argv, env, op, **kw)
            return ms, ('- generic\n' if op == 'setup' and argv[3] == 'ax' else out)
        t.cli = bad_first
        with patch.object(ops_agent.time, 'sleep'):
            cell = t.run_op('snapshot-again', 2)
        self.assertFalse(cell['ok'])
        self.assertEqual(cell['runs_ms'], [])
        self.assertEqual(len(cell['errors']), 2)

    def test_library_without_a_snapshot_api_is_not_run(self):
        for code in ('ppff', 'wdioff'):
            cell = tool(code).run_op('snapshot-again', 10)
            self.assertIsNone(cell['median_ms'])
            self.assertIn('snapshot API', cell['not_run'])

    def test_library_first_snapshot_setup_second_timed(self):
        t = tool('pwff-node')
        with patch.object(t, 'library_call', return_value=(2.0, self.SNAP)) as call, \
                patch.object(t, 'eval_value', return_value=1), \
                patch.object(ops_agent.time, 'sleep'):
            self.assertEqual(t.op_snapshot_again(0), (2.0, 1, f'{len(self.SNAP.encode())} bytes'))
        self.assertEqual([(c.args, c.kwargs) for c in call.call_args_list],
                         [(('goto',), {'url': 'http://fixture/page_a.html', 'phase': 'setup'}),
                          (('snapshot',), {'phase': 'setup'}),
                          (('snapshot',), {})])

    def test_after_snapshot_first_before_the_page_c_ops(self):
        self.assertIn('snapshot-again', ops_agent.OWN_REST_OPS)
        self.assertEqual(ladder.OPS, ops_agent.OPS)
        i = ops_agent.OPS.index('snapshot-again')
        self.assertEqual(ops_agent.OPS[i - 1], 'snapshot-first')
        self.assertTrue(all(ops_agent.OPS.index(op) > i for op in ops_agent.LARGE_OPS))


class ClickAfterRead(unittest.TestCase):
    """click-after-read: per rep click-submit's reset, the tool's own
    snapshot (untimed, checked) and a rest, then click-submit's timed click
    on #place and its checks."""
    SNAP = SnapshotFirst.SNAP

    def nv(self, placed=1):
        t = tool('nv')
        t.base = 'http://fixture'

        def cli(argv, env, op, **kw):
            t.log('timed' if op in ops_agent.OPS else op, op, 1.0, True, ' '.join(argv[3:]))
            return 1.0, self.SNAP if argv[3] == 'ax' else ''

        def eval_value(expr):
            t.log('verify', 'verify', 0.0, True, 'eval')
            return {ops_agent.PLACED: placed, ops_agent.STATUS: 'placed: ada x2',
                    ops_agent.URL: 'http://fixture/page_a.html'}.get(expr, 1)
        t.cli, t.eval_value = cli, eval_value
        return t

    def test_reset_then_read_untimed_then_the_click_timed(self):
        t = self.nv()
        with patch.object(ops_agent.time, 'sleep'):
            cell = t.run_op('click-after-read', 3)
        self.assertTrue(cell['ok'], cell)
        self.assertEqual([(c['kind'], c['detail']) for c in t.calls],
                         [('verify', 'eval'), ('setup', 'ax'), ('timed', 'click --selector #place'),
                          ('verify', 'eval'), ('verify', 'eval'), ('verify', 'eval')] * 3)

    def test_click_submit_is_the_same_click_without_the_read(self):
        t = self.nv()
        with patch.object(ops_agent.time, 'sleep'):
            cell = t.run_op('click-submit', 2)
        self.assertTrue(cell['ok'], cell)
        self.assertEqual([(c['kind'], c['detail']) for c in t.calls],
                         [('verify', 'eval'), ('timed', 'click --selector #place'),
                          ('verify', 'eval'), ('verify', 'eval'), ('verify', 'eval')] * 2)

    def test_a_rest_after_the_reset_and_after_the_read(self):
        t = self.nv()
        order = []
        cli, ev = t.cli, t.eval_value
        t.cli = lambda argv, env, op, **kw: (order.append(argv[3]), cli(argv, env, op, **kw))[1]
        t.eval_value = lambda expr: (order.append('eval'), ev(expr))[1]
        with patch.object(ops_agent.time, 'sleep', side_effect=lambda s: order.append('rest')):
            t.op_click_after_read(0)
        self.assertEqual(order, ['eval', 'rest', 'ax', 'rest', 'click', 'eval', 'eval', 'eval'])

    def test_a_failed_read_fails_the_rep_before_the_click(self):
        t = self.nv()
        cli = t.cli

        def bad_read(argv, env, op, **kw):
            ms, out = cli(argv, env, op, **kw)
            return ms, ('- generic\n' if argv[3] == 'ax' else out)
        t.cli = bad_read
        with patch.object(ops_agent.time, 'sleep'):
            cell = t.run_op('click-after-read', 2)
        self.assertFalse(cell['ok'])
        self.assertEqual(cell['runs_ms'], [])
        self.assertNotIn('timed', [c['kind'] for c in t.calls])

    def test_no_order_placed_fails_the_rep(self):
        t = self.nv(placed=0)
        with patch.object(ops_agent.time, 'sleep'):
            cell = t.run_op('click-after-read', 1)
        self.assertFalse(cell['ok'])
        self.assertIn('click-after-read verify: __placed 0', cell['errors'][0])

    def test_mcp_clicks_by_the_uid_of_the_snapshot_read(self):
        t = tool('cdmcp')
        t.base = 'http://fixture'
        snap = ('uid=1_0 RootWebArea\n  uid=1_1 heading "Search results"\n'
                '  uid=1_2 button "Search"\n  uid=1_9 button "Place order"\n' + '  uid=1_3 generic\n' * 10)
        sent = []

        def mcp_call(name, args, op='verify'):
            sent.append((name, args, op))
            return 1.0, snap if name == 'take_snapshot' else ''
        t.mcp = SimpleNamespace(schemas={})
        with patch.object(t, '_mcp_call', side_effect=mcp_call), \
                patch.object(t, 'setup'), patch.object(t, 'check_placed'), \
                patch.object(ops_agent.time, 'sleep'):
            self.assertEqual(t.op_click_after_read(0), (1.0, 1, ''))
        # One read, not a second snapshot to resolve the click's uid.
        self.assertEqual(sent, [('take_snapshot', {}, 'setup'),
                                ('click', {'uid': '1_9'}, 'click-after-read')])

    def test_library_read_setup_click_timed(self):
        t = tool('pwff-node')
        with patch.object(t, 'library_call', return_value=(2.0, self.SNAP)) as call, \
                patch.object(t, 'setup'), patch.object(t, 'check_placed'), \
                patch.object(ops_agent.time, 'sleep'):
            self.assertEqual(t.op_click_after_read(0), (2.0, 1, ''))
        self.assertEqual([(c.args, c.kwargs) for c in call.call_args_list],
                         [(('snapshot',), {'phase': 'setup'}),
                          (('click',), {'selector': '#place'})])

    def test_library_without_a_snapshot_api_is_not_run(self):
        for code in ('ppff', 'wdioff'):
            cell = tool(code).run_op('click-after-read', 10)
            self.assertIsNone(cell['median_ms'])
            self.assertIn('snapshot API', cell['not_run'])
            self.assertIn('no read before the click', cell['not_run'])

    def test_after_snapshot_again_before_the_page_c_ops(self):
        self.assertIn('click-after-read', ops_agent.OWN_REST_OPS)
        self.assertEqual(ladder.OPS, ops_agent.OPS)
        i = ops_agent.OPS.index('click-after-read')
        self.assertEqual(ops_agent.OPS[i - 1], 'snapshot-again')
        self.assertTrue(all(ops_agent.OPS.index(op) > i for op in ops_agent.LARGE_OPS))


class ClickOther(unittest.TestCase):
    """click-other: on page_d, the tool's own click on #share, a reset and
    the tool's own snapshot (all untimed, checked), then the timed click on
    #save: the last click was never on the timed click's element."""
    SNAP = SnapshotFirst.SNAP

    def nv(self, other='share: done|1|/page_d.html'):
        t = tool('nv')
        t.base = 'http://fixture'
        states = []

        def cli(argv, env, op, **kw):
            t.log('timed' if op in ops_agent.OPS else op, op, 1.0, True, ' '.join(argv[3:]))
            if argv[3] == 'click':
                states.append(other if argv[5] == '#share' else 'save: done|1|/page_d.html')
            return 1.0, self.SNAP if argv[3] == 'ax' else ''

        def eval_value(expr):
            t.log('verify', 'verify', 0.0, True, expr)
            return states[-1] if expr == ops_agent.OTHER_STATE else 1
        t.cli, t.eval_value = cli, eval_value
        return t

    def test_the_other_button_untimed_a_read_then_this_one_timed(self):
        t = self.nv()
        with patch.object(ops_agent.time, 'sleep'):
            cell = t.run_op('click-other', 2)
        self.assertEqual(cell['runs_ms'], [1.0, 1.0], cell)
        reset = ('verify', f'(() => {{ {t.OTHER_RESET}; return 1 }})()')
        rep = [reset, ('setup', 'click --selector #share'), ('verify', ops_agent.OTHER_STATE),
               reset, ('setup', 'ax'), ('timed', 'click --selector #save'),
               ('verify', ops_agent.OTHER_STATE)]
        calls = [(c['kind'], c['detail']) for c in t.calls]
        self.assertEqual(calls[:15], [('setup', 'goto http://fixture/page_d.html')] + rep * 2)
        self.assertEqual({c['op'] for c in t.calls if c['kind'] == 'timed'}, {'click-other'})
        # Then back to page_a, for the ops after it.
        self.assertEqual(calls[15], ('setup', 'goto http://fixture/page_a.html'))

    def test_a_click_that_did_not_land_once_fails_the_rep_before_the_timed_one(self):
        for state in ('|0|/page_d.html', 'share: done|2|/page_d.html', 'share: done|1|/page_a.html'):
            t = self.nv(other=state)
            with patch.object(ops_agent.time, 'sleep'):
                cell = t.run_op('click-other', 1)
            self.assertFalse(cell['ok'])
            self.assertIn(f'click-other setup: page state {state!r}', cell['errors'][0])
            self.assertNotIn('timed', [c['kind'] for c in t.calls])

    def test_mcp_clicks_by_the_uid_of_the_last_snapshot(self):
        t = tool('cdmcp')
        sent, reads = [], []

        def mcp_call(name, args, op='verify'):
            if name == 'take_snapshot':
                # Every snapshot numbers the page anew.
                reads.append(op)
                n = len(reads)
                return 1.0, (f'uid={n}_0 RootWebArea\n  uid={n}_1 heading "Search results"\n'
                             f'  uid={n}_2 button "Search"\n  uid={n}_7 button "Save list"\n'
                             f'  uid={n}_8 button "Share list"\n' + f'  uid={n}_3 generic\n' * 10)
            sent.append((name, args, op))
            return 1.0, ''
        t.mcp = SimpleNamespace(schemas={})
        with patch.object(t, '_mcp_call', side_effect=mcp_call), \
                patch.object(t, 'setup'), patch.object(t, 'check_other'), \
                patch.object(t, 'goto_setup'), patch.object(ops_agent.time, 'sleep'):
            self.assertEqual(t.op_click_other(0), (1.0, 1, ''))
        self.assertEqual(sent, [('click', {'uid': '1_8'}, 'setup'),
                                ('click', {'uid': '2_7'}, 'click-other')])

    def test_library_other_click_and_read_setup_click_timed(self):
        t = tool('pwff-node')
        with patch.object(t, 'library_call', return_value=(2.0, self.SNAP)) as call, \
                patch.object(t, 'setup'), patch.object(t, 'check_other'), \
                patch.object(t, 'goto_setup'), patch.object(ops_agent.time, 'sleep'):
            self.assertEqual(t.op_click_other(0), (2.0, 1, ''))
        self.assertEqual([(c.args, c.kwargs) for c in call.call_args_list],
                         [(('click',), {'selector': '#share', 'phase': 'setup'}),
                          (('snapshot',), {'phase': 'setup'}),
                          (('click',), {'selector': '#save'})])

    def test_library_without_a_snapshot_api_is_not_run(self):
        for code in ('ppff', 'wdioff'):
            cell = tool(code).run_op('click-other', 10)
            self.assertIsNone(cell['median_ms'])
            self.assertIn('no read before the click', cell['not_run'])

    def test_after_click_after_read_before_the_page_c_ops(self):
        self.assertIn('click-other', ops_agent.OWN_REST_OPS)
        self.assertEqual(ladder.OPS, ops_agent.OPS)
        i = ops_agent.OPS.index('click-other')
        self.assertEqual(ops_agent.OPS[i - 1], 'click-after-read')
        self.assertTrue(all(ops_agent.OPS.index(op) > i for op in ops_agent.LARGE_OPS))

    def test_the_page_has_two_buttons_without_listeners_of_their_own(self):
        import gen_fixtures
        page = gen_fixtures.gen_page_d()
        self.assertIn('<button id="save" type="button">Save list</button>', page)
        self.assertIn('<button id="share" type="button">Share list</button>', page)
        self.assertIn("getElementById('acts').addEventListener('click'", page)
        for own in ("getElementById('save')", "getElementById('share')", 'onclick'):
            self.assertNotIn(own, page)


class GotoLater(unittest.TestCase):
    """goto-later: goto's call and check as the round's last op."""

    def test_last_op_of_a_round(self):
        import tempfile
        self.assertEqual(ladder.OPS, ops_agent.OPS)
        self.assertEqual(ops_agent.OPS[-1], 'goto-later')
        self.assertEqual(ops_agent.OPS[0], 'goto')
        self.assertNotIn('goto-later', ops_agent.OWN_REST_OPS)
        self.assertNotIn('goto-later', ops_agent.LARGE_OPS)
        # main runs the round in OPS order: goto-later after every other op.
        order = []

        def fake_run_op(self, op, reps, seed=0, rep_offset=0):
            order.append(op)
            return {'runs_ms': [1.0] * reps, 'median_ms': 1.0, 'calls': 1, 'ok': True}
        with tempfile.TemporaryDirectory() as d, \
                tempfile.TemporaryDirectory() as fixtures, \
                patch.object(ops_agent, 'FIXTURES', Path(fixtures)), \
                patch.object(sys, 'argv', ['ops_agent.py', '--tool', 'nv', '--reps', '5',
                                           '--out', d, '--navigera', '/bin/navigera']), \
                patch.dict('os.environ', {'LADDER_BASE': 'http://fixture'}), \
                patch.object(ops_agent, 'preflight'), \
                patch.object(ops_agent.Tool, 'start'), patch.object(ops_agent.Tool, 'close'), \
                patch.object(ops_agent.Tool, 'run_op', fake_run_op):
            (Path(fixtures) / 'expected.json').write_text('{}')
            self.assertEqual(ops_agent.main(), 0)
        self.assertEqual(order, list(ops_agent.OPS))
        self.assertEqual(order[-1], 'goto-later')
        self.assertEqual(order.count('goto-later'), 1)

    def test_same_call_and_check_as_goto(self):
        calls = {}
        for op in ('goto', 'goto-later'):
            t = tool('nv')
            t.expected = {'title_a': 'Listing'}
            with patch.object(ops_agent, 'run', return_value=(3.0, '')) as run_, \
                    patch.object(t, 'eval_value', return_value='Listing'):
                self.assertEqual(t.OP_METHODS[op](t, 0), (3.0, 1, ''))
            calls[op] = run_.call_args.args[0]
            self.assertEqual([c['op'] for c in t.calls if c['kind'] == 'timed'], [op])
        self.assertEqual(calls['goto'], calls['goto-later'])
        self.assertEqual(calls['goto'][-2:], ['goto', 'http://fixture/page_a.html'])

    def test_library_sends_goto(self):
        t = tool('pwff-node')
        t.expected = {'title_a': 'Listing'}
        with patch.object(t, 'library_call', return_value=(2.0, None)) as call, \
                patch.object(t, 'eval_value', return_value='Listing'):
            self.assertEqual(t.op_goto_later(0), (2.0, 1, ''))
        self.assertEqual([(c.args, c.kwargs) for c in call.call_args_list],
                         [(('goto',), {'url': 'http://fixture/page_a.html',
                                       'log_as': 'goto-later'})])

    def test_a_wrong_title_fails_the_rep(self):
        t = tool('nv')
        t.expected = {'title_a': 'Listing'}
        with patch.object(ops_agent, 'run', return_value=(3.0, '')), \
                patch.object(t, 'eval_value', return_value='Other'):
            with self.assertRaisesRegex(RuntimeError, 'goto-later verify'):
                t.op_goto_later(0)

    def test_draws_gotos_rest_offsets(self):
        goto, _ = run(tool('nv'), 'goto', 23, 5)
        later, sleeps = run(tool('nv'), 'goto-later', 23, 5)
        self.assertEqual(later['rest_offsets_ms'], goto['rest_offsets_ms'])
        self.assertEqual(later['rest_offsets_ms'],
                         [round(x * 1000, 3) for x in ops_agent.rest_offsets(23, 'goto', 10)[5:]])
        # No rest of its own, as goto: the offset alone before each call.
        self.assertEqual([round(s[-1] * 1000, 3) for s in sleeps], later['rest_offsets_ms'])

    def test_tables_name_the_two_apart(self):
        self.assertEqual(ladder.op_name('goto'), '`goto` (first after launch)')
        self.assertEqual(ladder.op_name('goto-later'), '`goto-later` (later in the session)')
        self.assertEqual(ladder.op_name('click'), '`click`')
        verdicts = ladder.ab_verdict(
            {label: {'cells': {op: {'round_ms': [5.0, 5.1, 4.9, 5.0]} for op in ladder.OPS}}
             for label in ('navigera', 'navigera (baseline)', ladder.AA_LABEL)})
        self.assertEqual(verdicts[-1]['op'], 'goto-later')
        text = '\n'.join(ladder.ab_verdict_lines({'Chrome': verdicts}))
        self.assertIn('| `goto-later` (later in the session) |', text)
        self.assertIn('| `goto` (first after launch) |', text)


if __name__ == '__main__':
    unittest.main()
