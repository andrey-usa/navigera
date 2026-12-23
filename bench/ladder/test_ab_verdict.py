"""The ops A/B verdict: a change is called only outside what the same
build differs from itself by in the run (the A/A arm). No browser or tool
needed."""
import importlib.util
from pathlib import Path
import random
import unittest

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location('ladder', HERE / 'ladder.py')
ladder = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ladder)


def arms(head, base, aa, rounds=12, sd=0.5, seed=1, aa_sd=None):
    rng = random.Random(seed)

    def arm(shift, sd):
        return {'cells': {op: {'round_ms': [10 + shift + rng.gauss(0, sd) for _ in range(rounds)]}
                          for op in ladder.OPS}}
    return {'navigera': arm(head, sd), 'navigera (baseline)': arm(base, sd),
            ladder.AA_LABEL: arm(aa, sd if aa_sd is None else aa_sd)}


def verdicts(results):
    return {v['verdict'] for v in ladder.ab_verdict(results)}


class Verdict(unittest.TestCase):
    def test_identical_arms_are_rarely_called_a_change(self):
        # A 95% A/A interval leaves out 0 about one time in twenty, which
        # says "not judged". A change is still called on identical arms
        # now and then: 17 of 3,200 ops (0.5%) over seeds 0-199 at 16 ops;
        # seeds 0-4 showed none at 15 ops and one at 16. So the bound is
        # on the rate, over enough ops to measure it.
        got = [v['verdict'] for seed in range(40)
               for v in ladder.ab_verdict(arms(0, 0, 0, seed=seed))]
        self.assertIn('no change resolved', got)
        called = sum(v in ('faster', 'slower') for v in got)
        self.assertLessEqual(called, len(got) // 100, called)

    def test_a_clear_shift_is_called_in_its_direction(self):
        # Each op's A/A interval is a 95% one: about one op in twenty leaves
        # out 0 by chance and is not judged, so the count of such ops moves
        # with the number of ops. Every other op is called, in the shift's
        # direction.
        slot = 'not judged: the A/A differs from itself (a slot bias)'
        for shift, want in (((0, 3, 0), 'faster'), ((3, 0, 3), 'slower')):
            got = [v['verdict'] for v in ladder.ab_verdict(arms(*shift))]
            self.assertLessEqual(set(got), {want, slot})
            self.assertGreaterEqual(got.count(want), len(ladder.OPS) - 2)

    def test_a_shift_inside_a_noisy_aa_is_not_called(self):
        # The same build swings by several ms against itself: a 1 ms A/B
        # is inside that.
        for seed in range(5):
            self.assertNotIn('faster', verdicts(arms(0, 1, 0, aa_sd=6, seed=seed)))

    def test_a_shifted_aa_is_a_slot_bias_and_nothing_is_called(self):
        # The build reads 3 ms apart in the baseline's slot (a label or
        # position effect): the run cannot judge a build in that slot.
        self.assertEqual(verdicts(arms(0, 1, 3)), {'not judged: the A/A differs from itself (a slot bias)'})

    def test_the_same_data_give_the_same_interval(self):
        a = ladder.ab_verdict(arms(0, 1, 0))
        self.assertEqual(a, ladder.ab_verdict(arms(0, 1, 0)))

    def test_too_few_rounds_or_no_aa_is_not_judged(self):
        two = arms(0, 3, 0, rounds=2)
        self.assertTrue(all(v.startswith('not judged') for v in verdicts(two)))
        no_aa = arms(0, 3, 0)
        no_aa.pop(ladder.AA_LABEL)
        self.assertEqual(ladder.ab_verdict(no_aa), [])

    def test_an_op_left_out_of_the_run_has_no_verdict(self):
        # --ops-cells: the cells not run get no row, and the others the
        # verdict they have in a run of every op.
        r = arms(0, 3, 0)
        want = {v['op']: v for v in ladder.ab_verdict(r)}
        for arm in r.values():
            arm['cells']['goto'] = {'round_ms': [], 'not_run': 'not in --ops-cells'}
        got = {v['op']: v for v in ladder.ab_verdict(r)}
        self.assertNotIn('goto', got)
        want.pop('goto')
        self.assertEqual(got, want)

    def test_the_aa_arm_has_a_file_safe_slug(self):
        # The slug names the arm's transcript file: a '/' there lost the
        # A/A arm's whole transcript.
        slug = ladder.ops_slug(ladder.AA_LABEL)
        self.assertNotIn('/', slug)
        self.assertIn(slug, ladder.OPS_ARM_SLUGS)

    def test_a_failed_round_is_left_out_of_the_pairs(self):
        r = arms(0, 3, 0)
        for arm in r.values():
            arm['cells']['goto']['round_ms'][4] = None
        v = next(v for v in ladder.ab_verdict(r) if v['op'] == 'goto')
        self.assertEqual(v['rounds'], 11)


def firefox(results):
    """The same three arms, named as the Firefox A/B's are."""
    _, head, base, aa = ladder.AB_ARMS[1]
    return {head: results['navigera'], base: results['navigera (baseline)'],
            aa: results[ladder.AA_LABEL]}


def complete(ms):
    return {'cells': {op: {'complete': True, 'median_ms': ms, 'mean_ms': ms} for op in ladder.OPS}}


class FirefoxVerdict(unittest.TestCase):
    def test_the_firefox_arms_are_judged_by_the_same_rules(self):
        _, head, base, aa = ladder.AB_ARMS[1]
        for shift in ((0, 3, 0), (3, 0, 3), (0, 1, 3), (0, 0, 0)):
            chrome = arms(*shift)
            self.assertEqual(ladder.ab_verdict(firefox(chrome), head, base, aa),
                             ladder.ab_verdict(chrome))

    def test_each_engine_is_judged_only_from_its_own_arms(self):
        # A Chrome A/B in the results says nothing about Firefox, and back.
        _, head, base, aa = ladder.AB_ARMS[1]
        self.assertEqual(ladder.ab_verdict(firefox(arms(0, 3, 0)), 'navigera'), [])
        self.assertEqual(ladder.ab_verdict(arms(0, 3, 0), head, base, aa), [])
        both = {**arms(0, 3, 0), **firefox(arms(3, 0, 3))}
        slot = 'not judged: the A/A differs from itself (a slot bias)'
        self.assertEqual(verdicts(both) - {slot}, {'faster'})
        self.assertEqual({v['verdict'] for v in ladder.ab_verdict(both, head, base, aa)} - {slot},
                         {'slower'})

    def test_the_firefox_arms_have_file_safe_slugs_named_in_only(self):
        for _, head, base, aa in ladder.AB_ARMS:
            for label in (head, base, aa):
                slug = ladder.ops_slug(label)
                self.assertNotIn('/', slug)
                self.assertIn(slug, ladder.OPS_ARM_SLUGS)
        self.assertEqual(ladder.ops_slug(ladder.FF_BASELINE_LABEL), 'navigera-firefox-baseline')
        self.assertEqual(ladder.ops_slug(ladder.FF_AA_LABEL), 'navigera-firefox-a-a')

    def test_the_table_shows_each_engines_ab_apart(self):
        _, head, base, aa = ladder.AB_ARMS[1]
        chrome = ladder.ab_verdict(arms(0, 3, 0))
        ff = ladder.ab_verdict(firefox(arms(3, 0, 3)), head, base, aa)
        text = '\n'.join(ladder.ab_verdict_lines({'Chrome': chrome, 'Firefox': ff}))
        self.assertIn('### ops A/B on Chrome', text)
        self.assertIn('### ops A/B on Firefox: `navigera Firefox` - `navigera Firefox (baseline)`', text)
        chrome_part, ff_part = text.split('### ops A/B on Firefox')
        self.assertEqual(chrome_part.count('| `goto` (first after launch) |'), 1)
        self.assertEqual(ff_part.count('| `goto` (first after launch) |'), 1)
        self.assertEqual(ff_part.count('| `goto-later` (later in the session) |'), 1)
        self.assertNotIn('slower', chrome_part)
        self.assertNotIn('faster', ff_part)
        only_ff = '\n'.join(ladder.ab_verdict_lines({'Firefox': ff}))
        self.assertNotIn('on Chrome', only_ff)
        self.assertEqual(ladder.ab_verdict_lines({}), [])

    def test_the_baseline_and_aa_arms_are_never_counted_as_losses(self):
        # Faster yardsticks beside a slower navigera: no loss, while a real
        # rival on the same engine still is one.
        results = {'navigera': complete(10), 'navigera (baseline)': complete(5),
                   ladder.AA_LABEL: complete(5), 'navigera Firefox': complete(10),
                   ladder.FF_BASELINE_LABEL: complete(5), ladder.FF_AA_LABEL: complete(5)}
        text = '\n'.join(ladder.ops_loss_lines(results, list(results)))
        self.assertNotIn('(baseline)', text)
        self.assertNotIn('(A/A)', text)
        self.assertEqual(text.count('- None measured.'), 2)
        results['Vibium Firefox API'] = complete(7)
        text = '\n'.join(ladder.ops_loss_lines(results, list(results)))
        self.assertIn('Vibium Firefox API 7.0 ms vs 10.0 ms', text)
        self.assertNotIn('(baseline)', text)


if __name__ == '__main__':
    unittest.main()
