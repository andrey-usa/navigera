"""Firefox ops plumbing tests, without installed browsers or network."""
import importlib.util
import json
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE / 'contenders'))
import ops_agent
spec = importlib.util.spec_from_file_location('ladder', HERE / 'ladder.py')
ladder = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ladder)


def args(tool='nv', engine='firefox'):
    return SimpleNamespace(tool=tool, engine=engine, tag='', session='test',
                           navigera='/bin/navigera', chrome='/bin/chrome', own_browser=False)


class FirefoxOps(unittest.TestCase):
    def test_navigera_launch_selects_engine_and_binary(self):
        tool = ops_agent.Tool(args(), 'http://fixture', {}, Path('/tmp'))
        with patch.dict('os.environ', {'NAVIGERA_FIREFOX': '/bin/firefox'}), patch.object(tool, 'cli', return_value=(1, '')) as cli:
            tool.start()
        self.assertEqual(cli.call_args_list[0].args[0], ['/bin/navigera', '--session', 'test', 'start',
                                                       '--engine', 'firefox', '--executable', '/bin/firefox'])

    def test_navigera_start_opens_page_a_untimed_like_every_other_arm(self):
        # The goto op is "warm session, page already loaded": the browser's
        # first navigation belongs to setup, as in the other arms' starts.
        for engine in ('firefox', 'chrome'):
            tool = ops_agent.Tool(args(engine=engine), 'http://fixture', {}, Path('/tmp'))
            with patch.dict('os.environ', {'NAVIGERA_FIREFOX': '/bin/firefox'}), \
                    patch.object(tool, 'cli', return_value=(1, '')) as cli:
                tool.start()
            self.assertEqual(len(cli.call_args_list), 2, engine)
            self.assertEqual(cli.call_args_list[0].args[0][3], 'start', engine)
            self.assertEqual(cli.call_args_list[1].args[0],
                             ['/bin/navigera', '--session', 'test', 'goto', 'http://fixture/page_a.html'],
                             engine)
            self.assertEqual(cli.call_args_list[1].args[2], 'setup', engine)

    def test_navigera_on_vibiums_firefox_passes_that_binary(self):
        a = args()
        a.firefox = '/vibium/firefox'
        tool = ops_agent.Tool(a, 'http://fixture', {}, Path('/tmp'))
        with patch.dict('os.environ', {'NAVIGERA_FIREFOX': '/bin/firefox'}), patch.object(tool, 'cli', return_value=(1, '')) as cli:
            tool.start()
        self.assertEqual(cli.call_args_list[0].args[0][-2:], ['--executable', '/vibium/firefox'])

    def test_navigera_firefox_records_its_build_at_close_only(self):
        a = args()
        a.firefox = '/vibium/firefox'
        tool = ops_agent.Tool(a, 'http://fixture', {}, Path('/tmp'))
        ua = 'Mozilla/5.0 (X11; Linux x86_64; rv:159.0) Gecko/20100101 Firefox/159.0'
        version = SimpleNamespace(stdout='Mozilla Firefox 159.0.1\n', stderr='')
        env = {'NAVIGERA_FIREFOX': '/bin/firefox', 'VIBIUM_FIREFOX': '/vibium/firefox'}
        with patch.dict('os.environ', env), patch.object(tool, 'cli', return_value=(1, '')), \
                patch.object(tool, 'eval_value', return_value=ua) as ev, \
                patch.object(ops_agent.subprocess, 'run', return_value=version) as run:
            tool.start()
            self.assertEqual(tool.browser_info, {})
            ev.assert_not_called()
            tool.close()
        self.assertEqual(tool.browser_info, {'browser_build': 'Vibium managed Firefox',
                                             'browser': ua,
                                             'binary_version': 'Mozilla Firefox 159.0.1'})
        self.assertEqual(run.call_args.args[0], ['/vibium/firefox', '--version'])
        tool = ops_agent.Tool(args(), 'http://fixture', {}, Path('/tmp'))
        with patch.dict('os.environ', env), patch.object(tool, 'cli', return_value=(1, '')), \
                patch.object(tool, 'eval_value', return_value=ua), \
                patch.object(ops_agent.subprocess, 'run', return_value=version):
            tool.close()
        self.assertEqual(tool.browser_info['browser_build'], 'runner Firefox')

    def test_ladder_adds_navigera_on_vibiums_firefox_and_only_narrows_ops(self):
        seen = []

        def fake_run(cmd, env, timeout, tag):
            seen.append(cmd)
            dest = Path(cmd[cmd.index('--out') + 1])
            slug = cmd[cmd.index('--tag') + 1]
            (dest / f'ops-{slug}.json').write_text(json.dumps({'ops': {}}))
            return 0, 0, 0, b'{}'
        with tempfile.TemporaryDirectory() as d:
            ff = Path(d) / 'firefox'
            ff.write_text('')
            env = {'NAVIGERA_FIREFOX': '/bin/firefox', 'VIBIUM_FIREFOX': str(ff)}
            with patch.dict('os.environ', env), patch('shutil.which', return_value=None), \
                    patch.object(ladder, 'run_once', side_effect=fake_run), \
                    patch.object(ladder, 'kill_stray_chrome'), patch.object(ladder, 'kill_agent_daemons'):
                results, _ = ladder.bench_ops({'nv-serve': {}}, {}, Path(d), 'test', {})
                self.assertIn(ladder.NV_VIBIUM_FIREFOX, results)
                for label in ('navigera', 'navigera Firefox', 'Vibium Firefox API',
                              'Puppeteer Firefox BiDi API', 'WebdriverIO Firefox BiDi API'):
                    self.assertIn(label, results)
                cmd = next(c for c in seen if c[c.index('--tag') + 1] == 'navigera-firefox-vibium-build')
                self.assertEqual(cmd[cmd.index('--firefox') + 1], str(ff))
                old = next(c for c in seen if c[c.index('--tag') + 1] == 'navigera-firefox')
                self.assertNotIn('--firefox', old)
                seen.clear()
                only = {'navigera-firefox', 'navigera-firefox-vibium-build', 'vibium-firefox-api',
                        'puppeteer-firefox-bidi-api'}
                self.assertLessEqual(only, ladder.OPS_ARM_SLUGS)
                results, _ = ladder.bench_ops({'nv-serve': {}}, {}, Path(d), 'test', {}, only)
        self.assertEqual(set(results), {'navigera Firefox', ladder.NV_VIBIUM_FIREFOX,
                                        'Vibium Firefox API', 'Puppeteer Firefox BiDi API'})
        self.assertEqual({c[c.index('--tag') + 1] for c in seen}, only)

    def test_the_baseline_build_gets_a_firefox_ab_and_only_brings_its_aa(self):
        seen = []

        def fake_run(cmd, env, timeout, tag):
            seen.append(cmd)
            dest = Path(cmd[cmd.index('--out') + 1])
            slug = cmd[cmd.index('--tag') + 1]
            (dest / f'ops-{slug}.json').write_text(json.dumps({'ops': {}}))
            return 0, 0, 0, b'{}'

        def tag(slug):
            return next(c for c in seen if c[c.index('--tag') + 1] == slug)
        env = {'NAVIGERA_FIREFOX': '/bin/firefox', 'VIBIUM_FIREFOX': ''}
        binaries = {'nv-serve': '/build/head', 'nv-baseline': '/build/base'}
        with tempfile.TemporaryDirectory() as d, patch.dict('os.environ', env), \
                patch.dict(ladder.NAVIGERA_BINARY, binaries), patch('shutil.which', return_value=None), \
                patch.object(ladder, 'run_once', side_effect=fake_run), \
                patch.object(ladder, 'kill_stray_chrome'), patch.object(ladder, 'kill_agent_daemons'):
            contenders = {'nv-serve': [], 'nv-baseline': []}
            results, _ = ladder.bench_ops(contenders, {}, Path(d), 'test', {})
            for label in ('navigera', 'navigera (baseline)', ladder.AA_LABEL, 'navigera Firefox',
                          ladder.FF_BASELINE_LABEL, ladder.FF_AA_LABEL):
                self.assertIn(label, results)
            base, same = tag('navigera-firefox-baseline'), tag('navigera-firefox-a-a')
            for cmd, exe in ((base, '/build/base'), (same, '/build/head')):
                self.assertEqual(cmd[cmd.index('--engine') + 1], 'firefox')
                self.assertEqual(cmd[cmd.index('--navigera') + 1], exe)
            self.assertNotIn('--navigera', tag('navigera-firefox'))
            # The Chrome A/B's arms stay Chrome's.
            for slug, exe in (('navigera-baseline', '/build/base'), ('navigera-a-a', '/build/head')):
                self.assertNotIn('--engine', tag(slug))
                self.assertEqual(tag(slug)[tag(slug).index('--navigera') + 1], exe)
            seen.clear()
            only = {'navigera-firefox', 'navigera-firefox-baseline'}
            results, _ = ladder.bench_ops(contenders, {}, Path(d), 'test', {}, only)
            self.assertEqual(set(results), {'navigera Firefox', ladder.FF_BASELINE_LABEL,
                                            ladder.FF_AA_LABEL})
            self.assertEqual({c[c.index('--tag') + 1] for c in seen},
                             only | {'navigera-firefox-a-a'})
            # Without a baseline build there is no Firefox A/B.
            seen.clear()
            results, _ = ladder.bench_ops({'nv-serve': []}, {}, Path(d), 'test', {})
            self.assertIn('navigera Firefox', results)
            self.assertFalse({ladder.FF_BASELINE_LABEL, ladder.FF_AA_LABEL} & set(results))

    def test_no_vibium_firefox_is_skipped_with_the_reason(self):
        with tempfile.TemporaryDirectory() as d, patch.dict('os.environ', {'NAVIGERA_FIREFOX': '/bin/firefox', 'VIBIUM_FIREFOX': ''}), patch('shutil.which', return_value=None), patch.object(ladder, 'run_once', side_effect=RuntimeError('no')), patch.object(ladder, 'kill_stray_chrome'), patch.object(ladder, 'kill_agent_daemons'):
            results, _ = ladder.bench_ops({'nv-serve': {}}, {}, Path(d), 'test', {})
        self.assertNotIn(ladder.NV_VIBIUM_FIREFOX, results)
        self.assertIn('VIBIUM_FIREFOX', ladder.SKIPPED[ladder.NV_VIBIUM_FIREFOX])

    def test_vibium_uses_exact_css_not_description_or_model_lookup(self):
        source = (HERE / 'contenders' / 'firefox_library.mjs').read_text()
        self.assertIn('page.find({ css: selector }).fill(value)', source)
        self.assertIn('page.find({ css: selector }).click()', source)
        self.assertNotIn('page.find(selector)', source)

    def test_unsupported_is_never_zero_or_failure(self):
        for code in ('ppff', 'wdioff'):
            tool = ops_agent.Tool(args(code), 'http://fixture', {}, Path('/tmp'))
            result = tool.run_op('snapshot', 10)
            self.assertIsNone(result['median_ms'])
            self.assertEqual(result['runs_ms'], [])
            self.assertIn('snapshot API', result['not_run'])
            self.assertNotIn('errors', result)

    def test_library_fill_uses_same_reset_and_verification(self):
        tool = ops_agent.Tool(args('pwff-node'), 'http://fixture', {}, Path('/tmp'))
        with patch.object(tool, 'setup') as reset, patch.object(tool, 'library_call', return_value=(2, None)) as call, patch.object(tool, 'eval_value', return_value='widget'):
            self.assertEqual(tool.op_fill(0), (2, 1, ''))
            reset.assert_called_once()
            call.assert_called_once_with('fill', selector='#q', value='widget')

    def test_vibium_names_are_not_synthesized_from_dom(self):
        tool = ops_agent.Tool(args('vibiumff'), 'http://fixture', {}, Path('/tmp'))
        tree = {'role': 'document', 'children': [{'role': 'heading', 'level': 1},
                                               {'role': 'button'}, {'role': 'generic', 'name': 'x' * 100}]}
        with patch.object(tool, 'library_call', return_value=(2, json.dumps(tree))):
            with self.assertRaisesRegex(RuntimeError, 'heading'):
                tool.op_snapshot(0)
        tree['children'][0]['name'] = 'Search results'
        tree['children'][1]['name'] = 'Search'
        with patch.object(tool, 'library_call', return_value=(2, json.dumps(tree))):
            self.assertEqual(tool.op_snapshot(0)[0], 2)

    def test_publish_preserves_unsupported_reason_and_browser_build(self):
        cell = {'median_ms': None, 'runs_ms': [], 'ok': False,
                'not_run': 'no snapshot API', 'calls': 0}
        ops = {'test': {'ok': True, 'cells': {'snapshot': cell},
                        'browser_info': [{'browser': 'Firefox test'}]}}
        with tempfile.TemporaryDirectory() as d:
            ladder.write_publish_json(Path(d), {}, {}, 1, 'test', ops_results=ops)
            doc = json.loads((Path(d) / 'publish.json').read_text())
        self.assertEqual(doc['ops'][0]['cells']['snapshot']['not_run'], 'no snapshot API')
        self.assertIsNone(doc['ops'][0]['cells']['snapshot']['median_ms'])
        self.assertEqual(doc['ops'][0]['browser_info'][0]['browser'], 'Firefox test')

    def test_round_merge_preserves_not_run_and_browser_build(self):
        def fake_run(cmd, env, timeout, tag):
            dest = Path(cmd[cmd.index('--out') + 1])
            slug = cmd[cmd.index('--tag') + 1]
            doc = {'ops': {op: {'runs_ms': [3] * ladder.OPS_REPS_PER_ROUND,
                                'ok': True, 'calls': 1} for op in ladder.OPS},
                   'browser_info': {'browser': 'Firefox test', 'browser_build': 'test build'}}
            doc['ops']['snapshot'] = {'runs_ms': [], 'ok': False, 'calls': 0,
                                      'not_run': 'no snapshot API'}
            (dest / f'ops-{slug}.json').write_text(json.dumps(doc))
            return 0, 0, 0, b'{}'
        with tempfile.TemporaryDirectory() as d, patch.dict('os.environ', {'NAVIGERA_FIREFOX': '/bin/firefox'}), patch('shutil.which', return_value=None), patch.object(ladder, 'run_once', side_effect=fake_run), patch.object(ladder, 'kill_stray_chrome'), patch.object(ladder, 'kill_agent_daemons'):
            results, _ = ladder.bench_ops({'nv-serve': {}}, {}, Path(d), 'test', {})
        cell = results['navigera Firefox']['cells']['snapshot']
        self.assertIsNone(cell['median_ms'])
        self.assertEqual(cell['not_run'], 'no snapshot API')
        self.assertNotIn('errors', cell)
        self.assertFalse(cell['complete'])
        self.assertEqual(results['navigera Firefox']['browser_info'][0]['browser'], 'Firefox test')
        self.assertEqual(results['navigera Firefox']['cells']['fill']['reps'], 10)


def png(path, w, h):
    """A minimal valid RGB PNG of w x h."""
    import struct
    import zlib

    def chunk(t, data):
        return struct.pack('>I', len(data)) + t + data + struct.pack('>I', zlib.crc32(t + data))
    raw = b''.join(b'\0' + b'\0' * 3 * w for _ in range(h))
    path.write_bytes(b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', w, h, 8, 2, 0, 0, 0))
                     + chunk(b'IDAT', zlib.compress(raw)) + chunk(b'IEND', b''))


class Screenshot720(unittest.TestCase):
    def tool(self, d, viewport):
        tool = ops_agent.Tool(args('ab', 'chrome'), 'http://fixture', {}, Path(d))
        calls = []
        state = {'vp': viewport}

        def cli(argv, env, op, **kw):
            calls.append((op, argv[3:]))
            if argv[3:5] == ['set', 'viewport']:
                state['vp'] = (int(argv[5]), int(argv[6]))
            elif argv[3] == 'screenshot':
                png(Path(argv[4]), *state['vp'])
            return 1.5, ''
        tool.cli = cli
        tool.eval_value = lambda expr: f"{state['vp'][0]}x{state['vp'][1]}@1"
        return tool, calls, state

    def test_resizes_captures_at_720_and_undoes(self):
        with tempfile.TemporaryDirectory() as d, patch.object(ops_agent, 'SETUP_REST_S', 0):
            tool, calls, state = self.tool(d, (1440, 813))
            ms, n, detail = tool.op_screenshot_720(0)
            shot, = Path(d).glob('ops-shot720-*r0.png')
            size = shot.stat().st_size
        self.assertEqual((ms, n), (1.5, 1))
        self.assertIn('1280x720', detail)
        self.assertEqual(tool.shot_info, {'png': '1280x720', 'viewport': '1280x720', 'dpr': 1.0,
                                          'bytes': size})
        self.assertEqual([c[0] for c in calls], ['setup', 'screenshot', 'setup'])
        self.assertEqual(calls[0][1], ['set', 'viewport', '1280', '720'])
        self.assertEqual(calls[2][1], ['set', 'viewport', '1440', '813'])
        self.assertEqual(state['vp'], (1440, 813))

    def test_a_resize_that_misses_720_fails_the_rep_and_is_undone(self):
        with tempfile.TemporaryDirectory() as d, patch.object(ops_agent, 'SETUP_REST_S', 0):
            tool, calls, state = self.tool(d, (800, 600))
            real = tool.cli

            def short(argv, env, op, **kw):
                ms, out = real(argv, env, op, **kw)
                if argv[3:5] == ['set', 'viewport'] and argv[5] == '1280':
                    state['vp'] = (1280, 577)
                return ms, out
            tool.cli = short
            with self.assertRaisesRegex(RuntimeError, '1280x577 at the capture, expected 1280x720'):
                tool.op_screenshot_720(0)
        self.assertEqual(state['vp'], (800, 600))

    def test_cell_and_publish_carry_png_size_and_dpr(self):
        with tempfile.TemporaryDirectory() as d, patch.object(ops_agent, 'SETUP_REST_S', 0):
            tool, _, _ = self.tool(d, (1280, 577))
            cell = tool.run_op('screenshot', 2)
            self.assertEqual((cell['png'], cell['dpr']), (['1280x577'], [1.0]))
            ops = {'agent-browser': {'ok': True, 'cells': {'screenshot': {**cell, 'complete': True}}}}
            ladder.write_publish_json(Path(d), {}, {}, 1, 'test', ops_results=ops)
            doc = json.loads((Path(d) / 'publish.json').read_text())
        self.assertEqual(doc['ops'][0]['cells']['screenshot']['png'], ['1280x577'])
        self.assertEqual(doc['ops'][0]['cells']['screenshot']['dpr'], [1.0])
        self.assertIn('screenshot-720', ladder.OPS)
        self.assertEqual(ladder.OPS, ops_agent.OPS)

    def test_every_passing_rep_records_its_png_bytes(self):
        with tempfile.TemporaryDirectory() as d, patch.object(ops_agent, 'SETUP_REST_S', 0):
            tool, _, state = self.tool(d, (1440, 813))
            real = tool.cli
            sizes = iter([(1440, 813), (64, 32), (300, 200)])

            def varied(argv, env, op, **kw):
                # A viewport per rep, so each file differs and a size kept
                # from one rep only would show.
                if argv[3] == 'screenshot':
                    state['vp'] = next(sizes)
                return real(argv, env, op, **kw)
            tool.cli = varied
            cell = tool.run_op('screenshot', 3)
            want = [next(Path(d).glob(f'ops-shot-*r{i}.png')).stat().st_size for i in range(3)]
        self.assertEqual(len(set(want)), 3)
        self.assertEqual(cell['png_bytes'], want)
        self.assertTrue(all(type(b) is int for b in cell['png_bytes']))

    def test_two_rounds_merge_png_bytes_and_publish_the_median(self):
        merged = {'runs_ms': [], 'calls': 1, 'ok': True, 'errors': []}
        ladder.merge_ops_cell(merged, {'runs_ms': [17.0, 18.0], 'calls': 1, 'ok': True,
                                       'png': ['1280x720'], 'dpr': [1.0],
                                       'png_bytes': [50000, 51000]})
        ladder.merge_ops_cell(merged, {'runs_ms': [16.0, 19.0], 'calls': 1, 'ok': True,
                                       'png': ['1280x720'], 'dpr': [1.0],
                                       'png_bytes': [52000, 60000]})
        ladder.finish_ops_cell(merged, 4, [])
        self.assertEqual(merged['png_bytes'], [50000, 51000, 52000, 60000])
        self.assertEqual(merged['png_bytes_median'], 51500)
        self.assertEqual(merged['png'], ['1280x720'])
        self.assertTrue(merged['complete'])
        ops = {'Chrome DevTools MCP': {'ok': True, 'cells': {'screenshot-720': merged}}}
        with tempfile.TemporaryDirectory() as d:
            ladder.write_publish_json(Path(d), {}, {}, 1, 'test', ops_results=ops)
            doc = json.loads((Path(d) / 'publish.json').read_text())
        cell = doc['ops'][0]['cells']['screenshot-720']
        self.assertEqual(cell['png_bytes'], [50000, 51000, 52000, 60000])
        self.assertEqual(cell['png_bytes_median'], 51500)

    def test_cells_without_png_bytes_publish_none(self):
        merged = {'runs_ms': [], 'calls': 1, 'ok': True, 'errors': []}
        ladder.merge_ops_cell(merged, {'runs_ms': [3.0], 'calls': 1, 'ok': True})
        ladder.finish_ops_cell(merged, 1, [])
        self.assertNotIn('png_bytes', merged)
        self.assertNotIn('png_bytes_median', merged)


if __name__ == '__main__':
    unittest.main()
