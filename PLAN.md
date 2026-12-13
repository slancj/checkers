# Project Status & Continuation Plan

## Current State (Verified)
- **Engine (`src/`):**
  - 35-bit ghost-bit bitboard ([board.rs](src/board.rs)), branchless + recursive multi-jump movegen ([movegen.rs](src/movegen.rs)), `perft(1..=11)` verified.
  - Gen 0 HCE with opposition parity, runaway cones, and endgame mop-up ([hce.rs](src/hce.rs)).
  - Lockless 4-bucket XOR TT with prefetching & fractional depth ([tt.rs](src/tt.rs)).
  - PVS search with fractional plies, ProbCut, Singular Extensions, Razoring, LMP, `128×128` continuation history, and EGTB integration ([search.rs](src/search.rs)).
  - Pure-Rust WDL + DTC Endgame Tablebase generator, 4 KB RLE storage, & prober ([tb.rs](src/tb.rs)).
  - Mini-UCI CLI + interactive `--play` ([protocol.rs](src/protocol.rs), [main.rs](src/main.rs)).
- **Rules ([SPEC.md](SPEC.md)):**
  - Standard 8×8 English Draughts, `2.0s` max per move, Mini-UCI protocol.
  - **Tablebases are allowed.** From-scratch neural nets & engine code only.
- **Remote Server (`scrawnyboi@192.168.10.67`, 8-core Xeon W-2125, 62 GiB RAM):**
  - Deploy & build: `./tools/deploy_scrawnyboi.sh` (excludes `tb/` and `data/`).
  - Stage 1 opponent (`SimpleCheckers 1.15` Mini-UCI): `~/opponents/simplech_uci/simplech_uci`.
  - Automated 100-game benchmark: `./tools/bench_simplech.sh` (`sprt.py --no-sprt`).
  - **Active background job:** `tmux` session `egtb6` generating 6-piece WDL TB (`--gen-tb 6 --dtc 5` + `--verify-tb`), logging to `~/checkers/gen_tb6.log` -> `~/checkers/tb/`.
- **Benchmarks vs `SimpleCheckers 1.15` (100 games @ 100ms/move, 3-ply paired openings):**
  - Gen 0 HCE (no TB): **46 W – 45 D – 9 L** (**68.5%**, **+135.0 Elo**)
  - Gen 0 HCE + 5-piece WDL/DTC TB: **59 W – 35 D – 6 L** (**76.5%**, **+205.0 Elo**)
  - Gen 0 HCE + 6-piece Cake EGDB (pre-audit): **54 W – 36 D – 10 L** (**72.0%**, **+164.1 Elo**)
  - Gen 0 HCE + 6-piece Cake EGDB + 8-bug audit fix (stale-TT cutoffs, `Wdl::Loss` 40-move rule, root TB multi-jump filtering, 2-fold vs 3-fold repetition, singular/LMP `searched_moves`, per-color king history, TT move preservation, protocol locking): **60 W – 35 D – 5 L** (**77.5%**, **+214.8 Elo**, LLR +6.56) — `egtb6` generator paused via SIGSTOP during the match to keep CPUs free.

## Next Steps
1. **Finish & Benchmark 6-Piece TB (on `scrawnyboi`):**
   - Check `ssh scrawnyboi@192.168.10.67 'tail -n 20 ~/checkers/gen_tb6.log'` for `DONE`.
   - Run `./tools/bench_simplech.sh --skip-deploy` (or deploy if local code changed) to measure 6-piece TB Elo (Stage 1 graduation target: `>80%` / `+250 Elo`).
2. **Self-Play Datagen & NNUE (`(128 -> 256) x 2 -> 8` `SCReLU`, per [ARCHITECTURE.md](ARCHITECTURE.md)):**
   - Implement `src/nnue.rs` (dual-perspective incremental AVX2/scalar accumulator) + wire into `search.rs`.
   - Implement `src/datagen.rs` (multi-threaded quiet-only + 6-piece TB / endgame-oversampled dataset generator).
   - Implement `tools/train_nnue.py` (PyTorch trainer -> quantized `i16` `nets/nnue.bin` embedded via `include_bytes!`).
   - Run 5–8 self-play + SPRT-gated training generations on `scrawnyboi`.
3. **Lazy SMP & Final Competition Binary:**
   - Add `--threads N` Lazy SMP support in `search.rs` / `main.rs` (default `1` unless multi-threading is confirmed permitted).
   - Finalize PGO build (`cargo-pgo`) and benchmark against Stage 2/3 opponents.
