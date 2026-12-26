# IMD panel: ax snapshot vs screenshot

Replication of the IMD Explorer panel published 2026-12-25
(explorer.imd.fun job 14ac2db3-5601-407e-a7de-0a1d047bcd42):
12 public pages, 22 records, 71 required fields, usually the first
two records per page in default rendered order. A record counts only
if every field matches the published key.

Arms, both navigera 0.22.0 driving Chrome headless shell:

- `ax`: one reader call per page with the default `ax` snapshot.
- `screenshot`: viewport frames, up to 4 per page; the reader may
  request a scroll-down frame instead of answering.

Reader model: DeepSeek-V4.1-Flash-1214 via DeepInfra, serialized
calls, cumulative spend cap enforced between calls. `capture.py` is
the no-model stage (sizes, field presence in the tree, star-rating
DOM probe); `run.py` is the paid stage, manual dispatch only.
