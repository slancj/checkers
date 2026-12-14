# Project Status & Continuation Plan

## Current State (Verified)
- **Engine (`src/`):**
  - 35-bit ghost-bit bitboard ([board.rs](src/board.rs)), branchless + recursive multi-jump movegen with packed `Move(u64)` + `MaybeUninit` move list ([movegen.rs](src/movegen.rs)), `perft(1..=11)` verified (~102M nps at depth 11, +59% vs pre-upgrade 64M).
  - Gen 0 HCE with tapered MG/EG PSTs, Bridge/Oreo/Triangle structures, dog-hole, cramps, trapped corners, safe mobility, wing balance, tempo runaways, opposition parity, and endgame mop-up ([hce.rs](src/hce.rs), 180° symmetry fuzz-tested).
  - **NNUE is the default evaluator** (`(4×128→256)×2+1→8` SCReLU, lazy incremental AVX2/scalar accumulators, opposition side-channel; Gen1 net embedded via `nets/nnue.bin` — see NNUE generations below). `--hce` forces Gen-0 HCE ([nnue.rs](src/nnue.rs)).
  - Lockless 4-bucket XOR TT with prefetching, fractional depth, generation-tagged probes, move-preserving stores, and incremental `men_hash` ([tt.rs](src/tt.rs)).
  - PVS search with fractional plies, CorrHist (`men_corr`/`mat_corr`), ETC, ProbCut, Singular/Multi-Cut/Negative Extensions, Razoring, LMP, log-table LMR, 2-ply continuation history, qsearch TB probing, Lazy SMP (`--threads N` / `setoption Threads`, default 1), and EGTB integration ([search.rs](src/search.rs)).
  - Pure-Rust WDL + DTC Endgame Tablebase generator, 4 KB RLE storage, & prober — **2..=6 WDL + 2..=5 DTC complete on scrawnyboi** (151 MB RAM) ([tb.rs](src/tb.rs)). Cake EGDB was removed entirely in `fdbbbc6` (pure-Rust TB only).
  - Mini-UCI CLI (lazy engine load on `isready`, per-command stdout locking) + interactive `--play` ([protocol.rs](src/protocol.rs), [main.rs](src/main.rs)).
- **Rules ([SPEC.md](SPEC.md)):**
  - Standard 8×8 English Draughts, `2.0s` max per move, Mini-UCI protocol.
  - **Tablebases are allowed.** From-scratch neural nets & engine code only.
- **Remote Servers:**
  - **Primary (`scrawnyboi@192.168.10.67`, 8-core Xeon W-2125, 62 GiB RAM, 2× Quadro RTX 4000):**
    - Deploy & build: `./tools/deploy_scrawnyboi.sh` (excludes `tb/`, `data/`, `nets/`).
    - Stage 1 opponent (`SimpleCheckers 1.15` Mini-UCI): `~/opponents/simplech_uci/simplech_uci`.
    - Automated 100-game benchmark: `./tools/bench_simplech.sh` (`sprt.py --no-sprt`).
    - **6-piece pure-Rust TB:** `egtb6` generation **DONE** — `~/checkers/tb/` holds complete 2..=6 WDL (2..=5 DTC). (Cake EGDB fully removed from the codebase in `fdbbbc6`.)
  - **Alternative (`beefyboi@192.168.10.69`, 8 cores, 123 GiB RAM, 2× Quadro RTX 4000):**
    - Use as a second SPRT/benchmark host (keep the local PC free): all tooling
      accepts it via the existing env/flags, e.g.
      `SCRAWNYBOI_HOST=beefyboi@192.168.10.69 ./tools/deploy_scrawnyboi.sh`,
      `SCRAWNYBOI_HOST=beefyboi@192.168.10.69 ./tools/bench_simplech.sh --concurrency 4`,
      or `ssh beefyboi@192.168.10.69 'cd ~/checkers && python3 -u tools/sprt.py ... --concurrency 4'`.
    - Repo lives at `~/checkers` (same deploy script, `--host beefyboi@192.168.10.69`);
      copy `tb/` (151 MB) and the SimpleCheckers opponent binary from scrawnyboi when benchmarking there.
    - **NNUE training host (never the local PC):** `~/nnue-venv` (uv-managed CPython 3.12.16,
      torch 2.15.0+cpu, numpy 2.5.5). GPUs on both remotes are occupied by strata
      (~7/8 GB each), so training is CPU-only — beefyboi's 8 cores run ~42 s/epoch on 5M
      positions. Run in tmux (`nnue_train1`), log to `~/checkers/data/train_gen<N>.log`
      (deploy rsync excludes `data/`, so the log survives deploys).
- **Benchmarks vs `SimpleCheckers 1.15` (100 games @ 100ms/move, 3-ply paired openings; full structured log in [BENCHMARKS.md](BENCHMARKS.md), auto-appended by `bench_simplech.sh`):**
  - Gen 0 HCE (no TB): **46 W – 45 D – 9 L** (**68.5%**, **+135.0 Elo**)
  - Gen 0 HCE + 5-piece WDL/DTC TB: **59 W – 35 D – 6 L** (**76.5%**, **+205.0 Elo**)
  - Gen 0 HCE + 6-piece Cake EGDB (pre-audit): **54 W – 36 D – 10 L** (**72.0%**, **+164.1 Elo**)
  - Gen 0 HCE + 6-piece Cake EGDB + 8-bug audit fix (stale-TT cutoffs, `Wdl::Loss` 40-move rule, root TB multi-jump filtering, 2-fold vs 3-fold repetition, singular/LMP `searched_moves`, per-color king history, TT move preservation, protocol locking): **60 W – 35 D – 5 L** (**77.5%**, **+214.8 Elo**, LLR +6.56) — `egtb6` generator paused via SIGSTOP during the match to keep CPUs free.
  - Post-upgrade bundle (packed moves, tapered HCE, CorrHist/ETC/log-LMR/cont_hist2, Lazy SMP default-off) + complete pure-Rust 6-piece TB: **64 W – 33 D – 3 L** (**80.5%**, **+246.3 Elo**, LLR +8.52). Note the pure-Rust 6-piece TB finished generating between the previous run and this one, so part of the delta is TB coverage (Cake WDL-only → pure WDL+DTC).
  - Head-to-head, upgrade bundle vs post-audit binary (identical complete pure-Rust TB, 100g @100ms, seed 42): **29 W – 46 D – 25 L** (**+13.9 Elo**, LLR +0.15 — positive but inconclusive at 100 games).
  - Lazy SMP, same binary `--threads 4` vs `--threads 1` (100g @100ms, seed 42): **36 W – 50 D – 14 L** (**+77.7 Elo**, LLR +1.90).
- **NNUE generations** (SPRT rows in [BENCHMARKS.md](BENCHMARKS.md); `.pt` checkpoints and train logs live on beefyboi under `~/checkers/data/`, not in git):
  - **Gen1 — DONE, current default (`nets/nnue.bin`, committed `bee9ccc`):** SHA256 `65e7f8a4288c2aaf07dc87db11540d7b95ce07aa5ad9431d8b83ac3f009df459`; 20 epochs on 5,008,419 HCE-teacher positions (beefyboi CPU, K=70, final val 0.002053); SPRT vs HCE **PASSED +113.0 Elo** (31W–30D–9L @70g, LLR +2.96).
  - **Gen2 — DONE, current default (Stage B, `nets/nnue.bin`):** Stage B SHA256 `25dbab9bea9f7171c7a136732878e6997a882e94359052409ba0057451ccd9d7`; datagen 5,004,869 Gen1-teacher positions (seed 2). Stage A (16ep on gen1+gen2, λ0.60, K=200, val 0.003703, net `07e7d2c5…`) SPRT **+96.3 Elo**, Stage B (gen2-only fine-tune from A, λ0.65, lr 3e-4, val 0.003061) SPRT **+66.8 Elo**, A-vs-B dead-even +3.5 @198g — B promoted on val/teacher-purity tiebreak. Stage A net retained locally as `nets/gen2_stageA.bin` (gitignored).
  - Unlogged artifacts (local `nets/`, gitignored, never gated): `gen1_local_epoch12.bin` (`4a064e9b…`, aborted local run killed at epoch 12 before moving training to beefyboi) and pipeline smoke nets (`smoke{,2,3}.bin`).

## Next Steps
1. **Gen3 datagen prep + run:** implement datagen data-quality changes (50% quiet-ply subsample, ~15% imbalanced 7..=10pc starts incl. 5v3/6v4, 3-ply ballot starts; random-move WDL leak already fixed in `2d4dc18`), smoke-test, then generate ~15M positions @15–20k nodes on scrawnyboi with the Gen2B teacher. Train (consider HIDDEN=512 pairwise + EmbeddingBag/SWA per Roadmap below), SPRT-gate vs Gen2B, promote winner. Iterate generations likewise, always SPRT-gated.
2. **Gen1 confirmation bench vs SimpleCheckers — DONE:** 76W–22D–2L (**87.0%, +330.2 Elo**, seed 42, beefyboi), logged `3c1c40c` (was +246.3 Elo with HCE).
3. **Queued solo SPRTs (never bundle; baseline = current NNUE default):** ProbCut `len>1` guard; `root_contempt` retune (`static_root < -5 || pieces <= 8 → 0 else -10`); RFP/futility margins retuned for NNUE scale (current RFP 95·d / razoring 240·d are HCE-scale). Each: 200g @100ms, seed 101, beefyboi concurrency 4.
4. **Later candidates:** 2.0s/move LTC soak (clock safety, deep-search stability); Stage 2/3 opponents; PGO final build. Lazy SMP default stays `1` unless multi-threading is confirmed permitted.

## NNUE Roadmap (reviewed 2026-12-13; ranked, do NOT bundle changes)
Consensus: incremental quantized NNUE inside alpha-beta is the right paradigm for 2s/move CPU checkers (MCTS+CNN ~1000× slower/node; overlapping pattern tables need 100M+ positions). Current net is ~80–85% of the ceiling; the levers, in ROI order:

1. **Data > architecture until ~25M positions** (+60–120 Elo across Gen2→Gen4): mid-game random-move WDL leak fixed in `2d4dc18` (takes effect Gen3); subsample ~50% of quiet plies across 2× games (adjacent plies are ~95% identical); add ~15% imbalanced 7..=10-piece starts (5v3/6v4/5v4 — `random_endgame_board()` currently only ±1 counts); optionally add 3-ply ballot starts to match competition tiebreaks; train @20k nodes from Gen3 on.
2. **Gen3 architecture jump, after 10–20M positions** (+25–50 Elo): `HIDDEN 256→512` with **pairwise multiplication** (`clamp(a,0,1)*clamp(b,0,1)` on two accumulator halves — strict generalization of SCReLU at the same dot cost, ~544KB fits L2). Requires `nnue.rs` kernel + trainer + `CKNNUE02` format-version bump together; SPRT vs Gen2.
3. **Sparse trainer + SWA** (4–6× faster CPU epochs, +5–15 Elo): `nn.EmbeddingBag(512,H,mode="sum")` on ~14 active indices instead of dense `[B,512]` scatter (~97% zeros; beefyboi 42s/epoch → ~8–12s/epoch); average last 3–5 epoch weights before quantization (zero inference cost).
4. **Gated opposition** (+15–35 Elo at high scale): `opp_sign` currently enters linearly at the output (`out_opp[bucket]*opp_sign`), so "the move" is a fixed constant; learn `sigmoid(g·h)` gating so it scales 0 cp in open positions → ~200 cp in locked endgames. Deep head (`512→16→32→1` per bucket) only after 25M+ positions, SPRT separately.
5. **9 king-count buckets** `(min(own,2),min(opp,2))` (+10–20 Elo at 15M+ positions): 1 vs 2+ kings is a major phase shift; factorization keeps rare buckets strong; ≤4 transitions/game preserves incremental updates. Bundle with the Gen3 format bump, gated by SPRT.
6. **Post-NNUE search retuning** (+25–50 Elo): solo-SPRT each of RFP (95→~65–75·d), futility (→~80–90·d), ProbCut (+180→~130–150), `root_contempt` once K≈70 scale is stable. Already queued in Next Steps #3.

Discipline: one change family per generation, each generation SPRT-gated vs the previous; never bundle unverified search changes.
