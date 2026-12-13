# Engineering Process, Struggles, & Fixes

A concise log of the real bugs, gotchas, and fixes encountered while building, benchmarking, and porting tablebases for this engine.

---

## 1. Search & Tablebase Integration Struggles

### A. Tablebase Draw Blindness (Dropped +135 Elo -> +11.6 Elo)
- **Symptom:** Adding the 5-piece TB caused the 100-game score against `SimpleCheckers 1.15` to collapse from `W:13 D:15 L:2` (at game 30) to `W:3 D:25 L:2`, with almost every game ending in `Draw by 3-fold repetition`.
- **Root Cause:**
  1. Returning a flat `0` (`self.draw_score(ply)`) on `Wdl::Draw` threw away material/positional advantages (`3v2` theoretical draws that squeeze out wins against weaker opponents).
  2. Inside drawn `<= 5`-piece endgames, every safe root move returned `0` at `ply = 1`, causing the engine to stop searching and shuffle into 3-fold repetition.
  3. A fixed `- 50ms` clock margin halved the `100ms` benchmark budget.
- **Fix ([src/search.rs](src/search.rs)):**
  - Return a bounded swindle score `(hce::evaluate(board) / 6).clamp(-80, 80)` on `Wdl::Draw` when cutting off.
  - Set `tb_cut_draws = false` when the root itself is a TB draw so search keeps pressing for traps while `root_allowed` prevents blundering into a loss.
  - Use a proportional margin `(effective_ms / 10).clamp(12, 50)`.

### B. DTC Promotion-Delay Loop
- **Symptom:** In winning 5-piece games *with men* (`9-13 21-17 6-9`, ply 79–87), `pick_tb_dtc_move` repeated `29-25 <-> 25-29` into a 3-fold draw while reporting `score cp 12000` (`depth 1`).
- **Root Cause:** Distance-to-Conversion (`DTC`) measures plies to the *next* capture/promotion/mate and resets to `0` on promotion. A 7th-rank man (`26-30`) entered a 28-ply post-promotion win (`child_dtc = 28`), whereas shuffling a king (`29-25`) kept the promotion 1 move away (`child_dtc = 2`), so `pick_tb_dtc_move` infinitely delayed promoting.
- **Fix ([src/search.rs](src/search.rs)):**
  - Restrict instant `<1ms` `pick_tb_dtc_move` to **all-king** slices (`men_u8 == 0`).
  - For winning endgames with men (or 6-piece wins), filter `root_allowed` to `Wdl::Win` moves and only trigger in-search `TB_WIN` cutoffs after an actual capture or promotion (`total_pieces < root_pieces || total_men < root_men`).

### C. `finds_winning_endgame_cleanly` Test Failure After HCE Upgrade
- **Symptom:** After adding `SYS_EVEN_ROWS` opposition parity (`±10 cp`) and deeper search, the old `1K vs 1M` test (`[10]` vs `[18]`) scored `<= 50 cp` (49 cp static, 0 cp draw at depth 8+ once the man promoted).
- **Fix:** Updated the unit test in [src/search.rs](src/search.rs) to a true winning `2K vs 1K` endgame (`[10, 15]` vs `[28]`).

---

## 2. `SimpleCheckers 1.15` Opponent Harness Struggles

- **MSVC `.c` compiled as C++:** Martin Fierz's `simplech.c` uses C++ references (`move2 &move`) and `bool` inside a `.c` file; compiling with `g++ -x c++ -O3` + `#undef LOG_TIME_MGMT` + minimal `Windows.h` shim solved it.
- **`info string` parser collision:** `simplech_uci` initially printed `info string best:... depth 8, ...`, which broke `ui.py`'s `int(toks[i+1])` parser on `"8,"`. Fixed by emitting only `bestmove <pdn>`.
- **SPRT early-stop on wide bounds:** Passing `--elo1 5000` to `sprt.py` caused `LLR` to hit `-4.00` at game 4 and abort. Added `--no-sprt` to [tools/sprt.py](tools/sprt.py) and automated everything in [tools/bench_simplech.sh](tools/bench_simplech.sh).

---

## 3. Pure-Rust 6-Piece Generation & `scrawnyboi` Persistence

- **Time & CPU contention:** 2–5 piece WDL+DTC generated in `88.35s` (`70.18 MB` RAM), but 6-piece middle slices (`95M–232M` positions × 40–60 retrograde passes) take `~1.5–2.5 hours`.
- **Persistence:** Moved 6-piece generation into `tmux` session `egtb6` on `scrawnyboi` (each `.egtb` slice saves on completion and skips on resume), and excluded `tb/` and `egdb_data/` in [tools/deploy_scrawnyboi.sh](tools/deploy_scrawnyboi.sh) so `rsync --delete` never wipes remote databases.

---

## 4. Porting `egdb_8x8` (Cake 6-Piece) to Linux & Rust

Detailed steps are in [EGDB_PORT.md](EGDB_PORT.md); the key gotchas were:
1. **HTTP vs HTTPS:** `http://www.fierz.ch/db6.zip` was intercepted by a network filter (`Linewize`), while `https://www.fierz.ch/db6.zip` downloaded cleanly (`21.8 MB`).
2. **Uninitialized `DllMain` tables (biggest bug!):** Calling `cake_wld::egdb_open` directly skipped Windows `DllMain`, leaving `bitcount_table` all-zeros. Every position looked like 0 pieces (`(bm + bk) == 0`), causing `egdb` to return `Loss` for Black and `Win` for White regardless of the board. Calling `initbicoef()`, `init_reverse()`, and `init_bitcount()` once via `std::call_once` in [vendor/egdb/egdb_ffi.cpp](vendor/egdb/egdb_ffi.cpp) fixed it immediately (**500/500** 5-piece cross-check pass).
3. **Missing `db2`–`db4` files & `\` paths:** `db6.zip` only includes `db5` and `db6`. Switched `\` to `/` in `egdb_cake.cpp` and gated `db<N>.cpr` registration on `access(..., F_OK) == 0` so `db5`/`db6` load cleanly alongside `src/tb.rs` (2–5p).
4. **Opponent-capture exclusion:** Cake WLD does not store valid values when either side has a pending capture, so [src/egdb.rs](src/egdb.rs) guards `probe_quiet_wdl` with `has_opp_captures`.
