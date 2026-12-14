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
| 2026-12-13 | (6-bug bundle, uncommitted) vs a46fb83 | Head-to-head full bundle | 46* | 100ms | 101 | 11 | 14 | 21 | 39.1% | −76.8 | −1.29 | *Killed at 46/200: Bugs #1/#3/#4/#5 widened search (depth 15 vs 17 @2s startpos). Only Bug #6 (swindle_gens) kept. |
| 2026-12-13 | bf1546a + LMR flip vs bf1546a | Solo SPRT: LMR `has_captures(&next)` r += → r −= ONE_PLY/2 | 182* | 100ms | 101 | 39 | 90 | 53 | 46.2% | −26.8 | −2.95 | *SPRT FAILED at 182 games (concurrency 4, local). Flip rejected; baseline LMR kept. |
| 2026-12-13 | 370180d + ETC6 vs 370180d | Solo SPRT: ETC threshold depth≥3 → depth≥6 plies | 200 | 100ms | 101 | 49 | 95 | 56 | 48.3% | −12.2 | −1.95 | Full 200g on beefyboi (concurrency 4). Negative point estimate; rejected, ETC stays at depth≥3. |
| 2026-12-13 | gen1 net `65e7f8a4` vs HCE | Solo SPRT: Gen1 NNUE (embedded) vs HCE | 70* | 100ms | 101 | 31 | 30 | 9 | 65.7% | +113.0 | +2.96 | *SPRT PASSED at 70 games (beefyboi, concurrency 4). Gen1: 20 epochs on 5,008,419 HCE-teacher positions (K=70, val 0.002053). Promoted to default embedded net. |
| 2026-12-14 | gen2A net `07e7d2c5` vs gen1 | Solo SPRT: Gen2 Stage A (embedded) vs Gen1 | 74* | 100ms | 101 | 28 | 38 | 8 | 63.5% | +96.3 | +3.01 | *SPRT PASSED at 74 games (scrawnyboi, concurrency 4). Stage A: 16 epochs on gen1+gen2 (10,013,288 pos, λ0.60, K=200 auto-fit, val 0.003703). |
| 2026-12-14 | gen2B net `25dbab9b` vs gen1 | Solo SPRT: Gen2 Stage B (embedded) vs Gen1 | 100* | 100ms | 101 | 29 | 61 | 10 | 59.5% | +66.8 | +3.13 | *SPRT PASSED at 100 games (scrawnyboi, concurrency 4). Stage B: fine-tune gen2-only from Stage A (`--resume`, λ0.65, lr 3e-4, 6 epochs, val 0.003061). |
| 2026-12-14 | gen2A vs gen2B | Solo SPRT: Gen2 Stage A vs Stage B | 198* | 100ms | 101 | 41 | 118 | 39 | 50.5% | +3.5 | −0.91 | *Inconclusive dead-even at 198 games (last pair lost to SSH interruption; cannot change verdict). Stage B promoted on tiebreak: better val + pure NNUE-teacher fine-tune (cleaner Gen3 teacher). |

Perft speed: 64M nps (pre-upgrade) → 102M nps (packed Move + MaybeUninit MoveList) at depth 11.

## Auto-appended runs (bench_simplech.sh)

<!-- rows appended by bench_simplech.sh below -->
| Date | Commit | Match | Games | Movetime | Seed | W | D | L | Score % | Elo | LLR | Notes |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 2026-12-13 | 2d4dc18 | vs SimpleCheckers 1.15 | 100 | 100ms | 42 | 76 | 22 | 2 | 87.0% | +330.2 | +13.34 | auto (bench_simplech.sh) |
| 2026-12-14 | 5505807 | vs SimpleCheckers 1.15 | 100 | 100ms | 42 | 83 | 14 | 3 | 90.0% | +381.7 | +15.27 | auto (bench_simplech.sh) |
