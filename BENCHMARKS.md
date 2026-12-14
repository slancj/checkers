# Benchmark Log

Structured record of all engine-vs-engine matches (100 games @ 100ms/move, paired random
3-ply openings, seed 42, unless noted). Elo/LLR are sprt.py estimates. `bench_simplech.sh`
appends a row to the auto-appended table at the bottom after each run — keep that section last.

| Date | Commit (new engine) | Match | Games | Movetime | Seed | W | D | L | Score % | Elo | LLR | Notes |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| pre-2026-12-12 | — | vs SimpleCheckers 1.15 | 100 | 100ms | 42 | 46 | 45 | 9 | 68.5% | +135.0 | — | Gen 0 HCE, no TB (baseline) |
| pre-2026-12-12 | — | vs SimpleCheckers 1.15 | 100 | 100ms | 42 | 59 | 35 | 6 | 76.5% | +205.0 | — | Gen 0 HCE + 5-piece pure-Rust WDL/DTC TB |
| pre-2026-12-12 | 00c55d4 | vs SimpleCheckers 1.15 | 100 | 100ms | 42 | 54 | 36 | 10 | 72.0% | +164.1 | +4.04 | + Cake 6-piece EGDB (pre-audit); drop later explained by stale-TT/TB bugs + 40-move Loss cutoff |
| 2026-12-13 | 65baac6 | vs SimpleCheckers 1.15 | 100 | 100ms | 42 | 60 | 35 | 5 | 77.5% | +214.8 | +6.56 | 8-bug audit fix + Cake 6p (egtb6 paused via SIGSTOP during match) |
| 2026-12-13 | 953cf63 | vs SimpleCheckers 1.15 | 100 | 100ms | 42 | 64 | 33 | 3 | 80.5% | +246.3 | +8.52 | Upgrade bundle (packed moves, tapered HCE, CorrHist/ETC/log-LMR, SMP off) + complete pure-Rust 2..=6 TB (finished between runs; part of delta is TB coverage) |
| 2026-12-13 | 953cf63 vs 7d04401 | Head-to-head new vs post-audit | 100 | 100ms | 42 | 29 | 46 | 25 | 52.0% | +13.9 | +0.15 | Identical complete pure-Rust TB both sides; positive but inconclusive |
| 2026-12-13 | 953cf63 | `--threads 4` vs `--threads 1` | 100 | 100ms | 42 | 36 | 50 | 14 | 61.0% | +77.7 | +1.90 | Same binary, Lazy SMP gain at 100ms/move |

Perft speed: 64M nps (pre-upgrade) → 102M nps (packed Move + MaybeUninit MoveList) at depth 11.

## Auto-appended runs (bench_simplech.sh)

<!-- rows appended by bench_simplech.sh below -->
| Date | Commit | Match | Games | Movetime | Seed | W | D | L | Score % | Elo | LLR | Notes |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
