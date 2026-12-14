# Project Status & Continuation Plan

## Current State (Verified)
- **Engine (`src/`):**
  - 35-bit ghost-bit bitboard ([board.rs](src/board.rs)), branchless + recursive multi-jump movegen with packed `Move(u64)` + `MaybeUninit` move list ([movegen.rs](src/movegen.rs)), `perft(1..=11)` verified (~102M nps at depth 11, +59% vs pre-upgrade 64M).
  - Gen 0 HCE with tapered MG/EG PSTs, Bridge/Oreo/Triangle structures, dog-hole, cramps, trapped corners, safe mobility, wing balance, tempo runaways, opposition parity, and endgame mop-up ([hce.rs](src/hce.rs), 180° symmetry fuzz-tested).
  - Lockless 4-bucket XOR TT with prefetching, fractional depth, generation-tagged probes, move-preserving stores, and incremental `men_hash` ([tt.rs](src/tt.rs)).
  - PVS search with fractional plies, CorrHist (`men_corr`/`mat_corr`), ETC, ProbCut, Singular/Multi-Cut/Negative Extensions, Razoring, LMP, log-table LMR, 2-ply continuation history, qsearch TB probing, Lazy SMP (`--threads N` / `setoption Threads`, default 1), and EGTB integration ([search.rs](src/search.rs)).
  - Pure-Rust WDL + DTC Endgame Tablebase generator, 4 KB RLE storage, & prober — **2..=6 WDL + 2..=5 DTC complete on scrawnyboi** (151 MB RAM; when `tb.max_pieces >= 6` the Cake EGDB is not opened) ([tb.rs](src/tb.rs), [egdb.rs](src/egdb.rs)).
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
  - **Gen2 — datagen RUNNING (scrawnyboi tmux `nnue_gen2`), not yet trained:** Gen1 teacher (`--nnue nets/gen1.bin`), 5M positions @15k nodes, seed 2, started 2026-12-13 22:41 EST. Train on gen1+gen2 (λ=0.60) on beefyboi when done, then SPRT-gate vs Gen1.
  - Unlogged artifacts (local `nets/`, gitignored, never gated): `gen1_local_epoch12.bin` (`4a064e9b…`, aborted local run killed at epoch 12 before moving training to beefyboi) and pipeline smoke nets (`smoke{,2,3}.bin`).

## Next Steps
1. **Stage 1 graduation check:** Post-upgrade score vs SimpleCheckers is **80.5% / +246 Elo** — at the `>80%` / `+250 Elo` target boundary. Re-run `./tools/bench_simplech.sh` with a different seed (or 200 games) to confirm before moving to Stage 2/3 opponents.
2. **Self-Play Datagen & NNUE (`(128 -> 256) x 2 -> 8` `SCReLU`, per [ARCHITECTURE.md](ARCHITECTURE.md)):
   - Implement `src/nnue.rs` (dual-perspective incremental AVX2/scalar accumulator) + wire into `search.rs`.
   - Implement `src/datagen.rs` (multi-threaded quiet-only + 6-piece TB / endgame-oversampled dataset generator).
   - Implement `tools/train_nnue.py` (PyTorch trainer -> quantized `i16` `nets/nnue.bin` embedded via `include_bytes!`).
   - Run 5–8 self-play + SPRT-gated training generations on `scrawnyboi`.
3. **Final Competition Binary:**
   - Lazy SMP implemented (`--threads 4` = +77.7 Elo at 100ms/move); keep default `1` unless multi-threading is confirmed permitted for the match.
   - Finalize PGO build (`cargo-pgo`) and benchmark against Stage 2/3 opponents.
