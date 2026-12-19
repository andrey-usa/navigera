# Instruction counts and local timings

Some changes are smaller than CI's timing can resolve, so they were measured
with callgrind (instructions, the same on every run of the same build) or
timed on one machine. This folder has the scripts and the numbers; each
CHANGELOG entry that quotes one links here.

## How

- **Build:** the static musl release, as released, with line tables kept:

      CC_x86_64_unknown_linux_musl=musl-gcc CARGO_PROFILE_RELEASE_STRIP=false \
        CARGO_PROFILE_RELEASE_DEBUG=line-tables-only \
        cargo build --release --locked --bin navigera --target x86_64-unknown-linux-musl

- **Pages:** `python3 bench/ladder/gen_fixtures.py` writes the benchmark's
  `page_a.html` (with an order form), `page_b.html` and `page_c.html`
  (1.1 MB) to `bench/ladder/fixtures/`. `page_art.html` (a 400-node article)
  and `page_tiny.html` (six elements) are here.
- **`axprof.sh <exe> <dir> <n>`:** callgrind on the session server: `goto`
  the page (`PAGE`, default `page_a`), then `n` `ax` calls. Run with n=0 and
  n=20: one call = (summary at 20 - summary at 0) / 20.
- **`recheck.sh <exe> <fixtures dir> <dir>`:** the change report after a
  click. `chgprof.sh` runs three arms at n=0 and n=20: flow (`ax`, then a
  batch of fill, fill, click), control (the batch alone) and ax (the read
  alone); the change report = flow - control - ax per rep. Inclusive cost
  per function with `incsum.sh`, self cost per line with `cgdiff.py`.
- **`walltime.sh <exe> <page.html> [reps]`:** median wall time of the `ax`
  command, the first 5 of 40 dropped. One machine (2 cores); differences
  under about 2 ms do not resolve this way.

Instructions are per call of the session server (the `serve` process),
where the read is parsed and printed; Chrome's own work is not counted.

## ax on a Chrome page

Chrome 153, `page_a`, `axprof.sh`, instructions per `ax` call.

| change | commits | measured | before | after |
|---|---|---|---|---|
| the snapshot's numbers and lists read with less work | a4633a4 -> c7003b8 | the snapshot's read (`snap_from_raw`, inclusive) / whole `ax` | 9.85M / 34.45M | 7.72M / 32.41M |
| clickable lookups with the fast node-id hasher | c7003b8 -> e5fffbf | whole `ax` | 32.41M | 31.22M |
| the tree made by index, without node ids | 8f20df2 -> 41860b1 | the tree's printing (`render_source`, inclusive) / whole `ax` | 17.39M / 31.19M | 12.74M / 26.54M |
| a text with nothing to collapse read in place | 41860b1 -> 2a00897 | whole `ax` | 26.54M | 26.11M |
| each column of numbers read in one loop | 2a00897 -> b44d0bd | the snapshot's read / whole `ax` | 7.72M / 26.10M | 4.29M / 22.67M |

Each change prints the same tree as the build before it: `ax` on page_a,
page_b and page_c compared byte for byte (page_c's refs aside, which differ
from one session to the next on either build). 8f20df2 differs from e5fffbf
only in the benchmark, and was measured again as the next change's base.

## Small pages read from the snapshot

b44d0bd -> c3e051e, Chrome 153: a page of 800 DOM nodes or fewer is read
from Chrome's page snapshot instead of Chrome's accessibility tree.

| page | measured | before | after |
|---|---|---|---|
| page_art (400 nodes) | `walltime.sh`, median of 35 (local) | 23.68 ms | 6.60 ms |
| page_art | `axprof.sh` (`PAGE=page_art`), instructions per `ax` | 45.36M | 13.23M |
| page_tiny (six elements) | `walltime.sh` (local) | 3.29 ms | 2.22 ms |
| page_a (over 800 nodes: path unchanged) | `walltime.sh` (local) | 12.37 ms | 12.44 ms |

## The change report after a click

Chrome 158, `page_a`, `recheck.sh` (20 reps of `ax`, then fill, fill, click
in one batch), instructions per rep.

| change | commits | measured | before | after |
|---|---|---|---|---|
| each tree line read once, keyed with the standard hasher | c2d238f -> da121d8 | the tree comparison (`tree_change`, inclusive) / the whole change report | 5.86M / 24.56M | 3.84M / 22.56M |
