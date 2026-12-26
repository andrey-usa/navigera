#!/usr/bin/env python3
"""gen_readme.py on a small run: what wins, what loses, what ties, and what it refuses."""
import copy
import tempfile
import unittest
from pathlib import Path

import gen_readme as g


def driver(name, session, evals, memory=400):
    stage = {"median_wall_s": session, "runs_wall_s": [session] * 3}
    return {"name": name, "cold": stage, "realworld": stage, "browse": stage, "eval": {"runs_mean_ms": evals, "mean_ms": min(evals)},
            "session": {**stage, "driver_rss_mb": 8, "browser_pss_mb": memory}}


def agent(name, first, step, size=30000):
    return {"name": name, "first_page_ms": first, "step_ms": step, "wall_s": 1.0, "snapshot_bytes": size, "calls": 14, "steps": []}


def arm(name, build=None, **ms):
    cells = {op.replace("_", "-"): cell if isinstance(cell, dict) else {"median_ms": cell, "mean_ms": cell, "calls": 1}
             for op, cell in ms.items()}
    return {"name": name, "cells": cells, "browser_info": [{"browser_build": build, "binary_version": "Mozilla Firefox 162.0.2"}] if build else [{}]}


RUN = {
    "run_id": "7", "generated_utc": "2026-01-02T03:04:05Z", "reps": 3, "agent_reps": 9, "runner": "ubuntu-24.04, image 1",
    "env": "Env: AMD EPYC 7763 64-Core Processor — 4 vCPU · Chrome: Google Chrome 158.0.1",
    "versions": {"chrome": "Google Chrome 158.0.1", "go-rod": "v0.116.2", "agent-browser": "0.45.0", "puppeteer-core": "26.3.0"},
    "contenders": [driver("nv-serve", 0.55, [0.46, 0.50, 0.52]), driver("gorod", 0.70, [0.43, 0.42, 0.44]),
                   driver("nv-lightpanda", 0.11, [0.5], memory=34), driver("nv-moli", 0.63, [0.5], memory=155)],
    "agent_cli": [agent("navigera", 310, 25), agent("agent-browser", 730, 24.8)],
    "parallel": [{"name": "navigera", "runs": [{"n": 1, "pss_mb": 332}, {"n": 8, "pss_mb": 636}]},
                 {"name": "agent-browser", "runs": [{"n": 1, "pss_mb": 495}, {"n": 8, "pss_mb": 2227}]}],
    "ops": [arm("navigera", click=8.1, fill=4.6, click_submit=6.2, click_after_read=9.9, snapshot=5.0),
            arm("agent-browser", click=7.8, fill=4.65, click_submit=6.4, click_after_read=7.2, snapshot=41.1),
            arm("navigera Firefox", "runner Firefox", fill=3.9, snapshot=15.5),
            arm("Puppeteer Firefox BiDi API", "runner Firefox", fill=47.5, snapshot={"not_run": "no such API"})],
}


HOME = '<p>Fastest of nine tools in <a href="x">1 of 1 timed calls</a>.</p>'


class GenReadme(unittest.TestCase):
    def pages(self, doc=RUN, home=HOME):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / "docs/concepts").mkdir(parents=True)
            (root / "docs-site/home").mkdir(parents=True)
            (root / "docs-site/home/index.html").write_text(home)
            (root / "README.md").write_text("# x\n\nFastest of nine tools in [1 of 1 timed calls](x).\n\n## Benchmarks\n\nold\n\n## Next\n\nkept\n")
            for name in ("lightpanda", "obscura-moli"):
                (root / f"docs/concepts/{name}.md").write_text("Before.\n\nIn the benchmark session old ([run 1](x)).\n\nAfter.\n")
            return {f: (root / f).read_text() for f in g.write(g.Run(doc), root)}

    def lost(self, pages):
        rows = [x for x in pages["docs/losses.md"].splitlines() if x.startswith("| ") and not x.startswith("| Measure")]
        return [x.split(" | ")[0][2:] for x in rows]

    def test_a_measure_another_tool_won_by_more_than_two_percent_is_a_loss(self):
        self.assertEqual(self.lost(self.pages()), ["One eval from your own program", "Click a button", "Click after reading the page"])

    def test_times_are_medians(self):
        self.assertIn("| One eval from your own program | go-rod, 0.43 ms | 0.50 ms |", self.pages()["docs/losses.md"])

    def test_a_difference_within_two_percent_is_a_tie_and_both_are_bold(self):
        pages = self.pages()
        self.assertIn("| Each step after that | **25 ms** | **agent-browser, 25 ms** |", pages["docs/benchmarks.md"])
        self.assertIn("| Fill a field | **4.6** | **4.7** |", pages["docs/operations.md"])

    def test_a_call_a_tool_cannot_make_is_a_dash_and_says_so(self):
        page = self.pages()["docs/operations.md"]
        self.assertIn("| Read the whole page | **15.5** | — |", page)
        self.assertIn("Puppeteer can't read a page as an outline", page)

    def test_a_call_with_reps_missing_is_neither_ranked_nor_hidden(self):
        doc = copy.deepcopy(RUN)
        doc["ops"][1]["cells"]["click"].update(incomplete=True, reps=7, expected_reps=10)
        pages = self.pages(doc)
        self.assertIn("| Click a button | **8.1** | 7 of 10 worked |", pages["docs/operations.md"])
        self.assertNotIn("Click a button", self.lost(pages))

    def test_the_readme_counts_the_losses_and_keeps_its_other_sections(self):
        readme = self.pages()["README.md"]
        self.assertIn("Other tools did better on 3 measures on Chrome.", readme)
        self.assertTrue(readme.startswith("# x\n") and readme.endswith("\n## Next\n\nkept\n"), readme)
        self.assertNotIn("old", readme)

    def test_the_calls_navigera_won_are_counted_without_ties_and_losses(self):
        # Won: a submit and a read. A tie: fill. Lost: the two clicks.
        pages = self.pages()
        self.assertIn("Fastest of two tools in [2 of 5 timed calls](x).", pages["README.md"])
        self.assertEqual(pages["docs-site/home/index.html"],
                         '<p>Fastest of two tools in <a href="x">2 of 5 timed calls</a>.</p>')

    def test_a_page_without_the_count_is_refused_by_name(self):
        with self.assertRaisesRegex(SystemExit, "index.html has 0 sentences"):
            self.pages(home="<p>Fast.</p>")

    def test_a_browsers_page_gets_its_own_figures_alone(self):
        pages = self.pages()
        self.assertIn("In the benchmark session, with one tab, Lightpanda used 34 MB of memory and navigera finished in 0.11 s "
                      f"([run 7]({g.REPO}/actions/runs/7)).\n\nAfter.", pages["docs/concepts/lightpanda.md"])
        self.assertNotIn("Moli", pages["docs/concepts/lightpanda.md"])
        for page in ("docs/benchmarks.md", "docs/operations.md", "docs/losses.md", "README.md"):
            self.assertNotIn("Lightpanda", pages[page])

    def test_a_run_of_some_stages_is_refused_with_the_stage_it_lacks(self):
        with self.assertRaisesRegex(SystemExit, "no `parallel` stage"):
            self.pages({**RUN, "parallel": []})


if __name__ == "__main__":
    unittest.main()
