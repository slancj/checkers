# Checkers Engine Architecture & Training Design (Rust)

High-performance, from-scratch **Rust** English Draughts engine engineered to satisfy [SPEC.md](./SPEC.md) cleanly within every rule and excel under a `2.0s` per-move wall-clock limit.

---

## 1. Crate Layout & Build Profile

```text
checkers/
├── Cargo.toml
├── SPEC.md
├── ARCHITECTURE.md
├── nets/
│   └── nnue.bin                # Self-trained quantized weights embedded via include_bytes!
├── src/
│   ├── main.rs                 # CLI entrypoint, mode dispatch (uci/cli, perft, bench, datagen)
│   ├── board.rs                # 35-bit ghost-bit bitboards, Zobrist hashing, 3-fold & 80-ply state
│   ├── movegen.rs              # Branchless quiet moves, recursive multi-jumps, root PDN formatting
│   ├── hce.rs                  # Gen 0 bootstrap handcrafted evaluation (bridge, dog-hole, runaways)
│   ├── nnue.rs                 # Dual-perspective incremental AVX2/SIMD NNUE ((128->256)x2 -> 8)
│   ├── tt.rs                   # Lockless 4-entry bucketed Transposition Table (AtomicU64 XOR)
│   ├── search.rs               # Iterative deepening, PVS, Q-search, pruning, extensions, Lazy SMP
│   ├── protocol.rs             # Mini-UCI stdin/stdout loop (uci/isready/newgame/position/go/quit)
│   └── datagen.rs              # Multi-threaded self-play & endgame-oversampled dataset generator
└── tools/
    ├── train_nnue.py           # PyTorch trainer on scrawnyboi -> exports quantized i16 nnue.bin
    └── sprt.py                 # Automated 3-move ballot referee + SPRT Elo verification harness
```

### Release & Compilation Flags
- **`Cargo.toml`:** `opt-level = 3`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`.
- **Target CPU:** Build with `RUSTFLAGS="-C target-cpu=native"` for AVX2/BMI2 (`tzcnt`/`popcnt`) codegen.
- **PGO (Final Competition Binary):** Profile-Guided Optimization (`cargo-pgo`) on a 30-second middlegame/endgame bench for a free ~5–10% NPS boost.
- **Zero Runtime File Dependencies:** Embed `nets/nnue.bin` at compile time via `include_bytes!("../nets/nnue.bin")` into a `#[repr(C, align(64))]` buffer so the engine ships as a single self-contained binary.

---

## 2. Board Representation: 35-Bit "Ghost-Bit" Bitboards

Pack the 32 dark squares into **35 bits of a `u64`** (`bits 0..=34`) by inserting **1 permanently-zero ghost bit after every 2 rows** (at bit indices `8`, `17`, and `26`):

```text
Row 0 (PDN  1– 4):  bits  0,  1,  2,  3   (b8, d8, f8, h8)
Row 1 (PDN  5– 8):  bits  4,  5,  6,  7   (a7, c7, e7, g7)
                    bit   8  [GHOST = 0]
Row 2 (PDN  9–12):  bits  9, 10, 11, 12   (b6, d6, f6, h6)
Row 3 (PDN 13–16):  bits 13, 14, 15, 16   (a5, c5, e5, g5)
                    bit  17  [GHOST = 0]
Row 4 (PDN 17–20):  bits 18, 19, 20, 21   (b4, d4, f4, h4)
Row 5 (PDN 21–24):  bits 22, 23, 24, 25   (a3, c3, e3, g3)
                    bit  26  [GHOST = 0]
Row 6 (PDN 25–28):  bits 27, 28, 29, 30   (b2, d2, f2, h2)
Row 7 (PDN 29–32):  bits 31, 32, 33, 34   (a1, c1, e1, g1)
```

### Verified Constants & Uniform Shifts
```rust
pub const VALID_MASK:  u64 = 0x7FBF_DFEFF; // bits 0..=34 minus {8, 17, 26}
pub const BLACK_START: u64 = 0x0000_01EFF; // PDN 1..=12
pub const WHITE_START: u64 = 0x7FBC_00000; // PDN 21..=32
pub const PROMO_BLACK: u64 = 0x7800_00000; // PDN 29..=32 (bits 31..=34)
pub const PROMO_WHITE: u64 = 0x0000_0000F; // PDN 1..=4   (bits 0..=3)
```
- **Every diagonal step on the entire board** uses identical branchless shifts with zero edge masks:
  - Down-Left: `<< 4` (Jump `<< 8`) | Down-Right: `<< 5` (Jump `<< 10`)
  - Up-Right:  `>> 4` (Jump `>> 8`) | Up-Left:    `>> 5` (Jump `>> 10`)
- **Exact 180° Rotational Symmetry:** `bit -> 34 - bit` (even maps ghost bits to ghost bits).
- **Board State (`Copy`, cache-compact):** `black: u64`, `white: u64`, `kings: u64`, `stm: Color`, `halfmove_clock: u8`, `zobrist: u64`.

### Move Generation & Rule Compliance
- **Mandatory Captures:** Detect jump capability branchlessly via `(((empty >> 4) & opp) >> 4) & down_movers` (and the 3 symmetric directions). Quiet moves are only generated when all 4 jump masks are zero.
- **Recursive Multi-Jump Edge Cases:**
  1. Clear the jumping piece's origin bit before recursing so a King may legally complete a **4-jump diamond loop** back to its starting square.
  2. Remove each jumped enemy piece from `opp` during recursion so no piece is jumped twice.
  3. **Promotion Immediately Ends the Turn:** If a non-King lands on `PROMO_BLACK` / `PROMO_WHITE`, emit the move and `return` immediately without continuing as a King.
- **Fast Internal `Move` vs. Protocol PDN:**
  - Inside search, represent moves compactly as `(from: u8, to: u8, captured: u64)` (or packed `u64`), deduplicating identical king-loop endpoints.
  - Convert `bit ↔ 1..=32 PDN` and reconstruct explicit multi-jump intermediate squares (`11x18x25`) **strictly at the CLI root** (`position ... moves` and `go movetime`).
- **Perft Validation Gate & Torture Tests (Required Before Search):**
  Verify exact English Draughts node counts from the starting position up to depth 11 (`1: 7`, `2: 49`, `3: 302`, `4: 1_469`, `5: 7_361`, `6: 36_768`, `7: 179_740`, `8: 845_931`, `9: 3_963_680`, `10: 18_391_564`, `11: 85_242_128`—depth 11 is the highest depth before duplicate king-loop capture paths appear at depth 12), plus unit tests for promotion-stops-jump, 4-jump king loops, mandatory captures, **stalemate on ply 80** (returns Win/Loss, not Draw), and **non-consecutive 3-fold repetition** (triggers Draw).

---

## 3. Search Engine

Under a `2.0s` per-move wall-clock limit and English Draughts' low branching factor (~2.8), search depth and precision dominate playing strength:

1. **Iterative Deepening + Aspiration Windows + PVS (NegaScout):**
   - Start aspiration window at `±20 cp`, widening exponentially on fail-high/fail-low.
   - Search the first move with a full window and subsequent moves with a zero-window (`[-alpha - 1, -alpha]`), re-searching on fail-high.
2. **Captures-Only Quiescence Search (Checkers-Specific):**
   - At `depth <= 0`, **never stand pat when captures exist** (captures are mandatory!). Expand all legal captures until quiet, then return `evaluate()`.
   - Keep Q-search strictly captures-only (handle promotion tactics via search extensions rather than quiet Q-search moves).
3. **Extensions (Huge Elo Boost in Draughts):**
   - **Single-Reply Extension:** Extend by `+1` ply whenever `legal_moves.len() == 1` (common on forced capture chains), **capped at `8–12` total extensions per branch** (or by max ply) to prevent rare forced-capture cycles from exploding search time or overflowing the stack.
   - **7th-Rank / Promotion Extension:** Extend by `+0.5` to `+1` ply when a man advances to the 7th rank or promotes to a King.
4. **Pruning (Checkers-Safe — No Null-Move Pruning):**
   - **Skip NMP:** Zugzwang and tempo (*"the move"*) are pervasive in Checkers, making NMP error-prone.
   - Instead use **Reverse Futility Pruning (RFP / Static Null Move)**, **Futility Pruning**, **ProbCut**, **Internal Iterative Reductions (IIR)**, and **Gentle LMR** (quiet moves only, after move index 3, at `depth >= 3`).
5. **Move Ordering:**
   - *Quiet nodes:* `TT move → Promotions → Killer moves (2/ply) → Countermove heuristic → History heuristic (with gravity decay)`.
   - *Capture nodes:* `TT move → promotion > kings_captured > total_pieces_captured`.
6. **Lockless 4-Bucket Transposition Table (`256–512 MB`):**
   - Each entry stores `(key_xor_data: AtomicU64, data: AtomicU64)` packing `best_move`, `score`, `depth`, `bound`, and `generation: u8` (lockless Hyatts XOR trick for data-race-free multi-threading in safe Rust).
   - Increment `generation` on every `go movetime` and `newgame` (zeroing the table only on `u8` wraparound every 256 increments).
   - **Never store path-dependent draw scores** (3-fold repetition or `halfmove_clock >= 60`) in the TT to prevent cross-branch / cross-game draw pollution.
7. **Exact Check Order, 3-Fold Repetition & 80-Halfmove Draw Handling:**
   - **Check 2-fold repetition stack *before* probing the TT**, so a cached non-repeated score never hides a forced repetition draw.
   - **Check stalemate (`legal_moves.is_empty()`) *before* `halfmove_clock >= 80`**, so delivering stalemate on ply 80 is scored as a Win/Loss rather than a Draw.
   - Reset `halfmove_clock` on any capture **or** any non-King advance.
   - Maintain an inline Zobrist history stack since the last irreversible move. Inside search, treat a **2-fold repetition** (first repeat) as a draw (`draw_score`); enforce official **3-fold** and **80-halfmove** draws at the game state level.
   - **Smooth 40-Move Eval Decay:** For `halfmove_clock > 30`, scale static eval smoothly toward `0` (e.g., `eval = eval * (85 - clock) / 55`) so the engine avoids shuffling winning endgames into the 40-move horizon cliff.
8. **Lazy SMP Multi-Threading (Configurable):**
   - Runtime flag `--threads N` sharing the lockless TT with slight depth/aspiration diversity across helpers (+100–150 Elo). Default to `1` thread unless multi-threading is confirmed permitted for the match.

---

## 4. Evaluation: Dual-Perspective Phase-Bucketed Incremental NNUE

### Network Architecture: `(128 → 256) × 2 → 8`
- **Input (`128` binary features per perspective):**
  - `32 dense squares (0..=31) × 4 piece types` (`own_man`, `own_king`, `opp_man`, `opp_king`).
  - **Exact 180° Rotation for White's Perspective:** Map square `sq -> 31 - sq` and swap colors. *(Never use a vertical flip, which warps single corners into double corners.)*
- **Dual Incremental Accumulators (`acc[BLACK]`, `acc[WHITE]`):**
  - Maintain **two** `#[repr(align(64))] [i16; 256]` accumulators on the search stack, sharing the single `128 × 256` feature weight matrix.
  - Why dual accumulators? Because side-to-move flips every ply, a single rotated accumulator would require a full recompute on every move. Maintaining both lets `make_move` incrementally update only the **1–3 changed pieces** in `acc[BLACK]` and their `31 - sq` mirrors in `acc[WHITE]` (pushing a stack copy on `make_move` gives zero-cost `unmake_move` with zero floating/rounding drift).
- **Output Head (`512 → 8` Phase Buckets with `SCReLU`):**
  - Concatenate `[SCReLU(acc[stm]), SCReLU(acc[opp])]` (where `SCReLU(x) = clamp(x, 0, QA)²`) so the output head sees **both** perspectives at almost zero extra cost.
  - Select output bucket safely via `bucket = (total_pieces - 1) / 3` (`0..=7` for `1..=24` pieces—never `total_pieces / 3`, which overflows at 24 pieces!).
- **Quantization & SIMD:**
  - Weights quantized to `i16` (`QA = 255`, `QB = 64`; total size `~75 KB`, fits entirely in L1/L2 cache).
  - Evaluate using `std::arch::x86_64` AVX2 intrinsics (`_mm256_add_epi16`, `_mm256_madd_epi16`) with an automatic portable scalar fallback.

### Self-Play Training Pipeline (on `scrawnyboi`, 100% From Scratch)
1. **Gen 0 Bootstrap HCE (`src/hce.rs`):**
   - Material (`Man = 100`, `King = 160`, scaling to `175` in endgames), piece-square tables (center `14, 15, 18, 19` & advancement), back-rank **Bridge** (`1 & 3` / `30 & 32`), **Dog-Hole** penalty, **Runaway Men** detection, and safe mobility.
2. **Self-Play Data Generation Rules (`src/datagen.rs`):**
   - **Fixed node budget (`10,000–25,000` nodes per move):** Use a fixed node count instead of fixed depth so worker threads stay evenly paced on tactical positions while automatically searching `16–22+` plies deep in simple endgames.
   - **Quiet positions only:** Save positions only when no capture is pending AND the best move is quiet.
   - **Strong labels:** Label each saved position with its **full Alpha-Beta search score** (not shallow Q-search eval), blended with the final game result:
     $$\text{target} = \lambda \cdot \sigma(\text{score} / K) + (1 - \lambda) \cdot \text{WDL}$$
     (e.g., $\lambda = 0.75$ for Gen 1, $\lambda = 0.50$ for Gen 2–8, $K \approx 150$).
   - **Opening diversity:** Sample from 150+ randomized 3-move openings plus occasional random early plies (`4–6` plies).
   - **Endgame oversampling (and optional tablebase probing):** Mix 15–20% synthetic 4-to-10-piece endgame starts (`2v1`, `3v2`, `4v3`, king+man races) deep-labeled at `depth 14–18` (or WDL/DTZ tablebase labels) so endgame heads learn double-corner driving and clean `+1` conversions.
3. **Iterate 5–8 Generations (`tools/train_nnue.py`):**
   - Train `(128 → 256) × 2 → 8` (`SCReLU`) in PyTorch on `scrawnyboi` (~2–5 min/gen using AdamW + cosine LR schedule), quantize to `i16`, export `nets/nnue.bin`, and verify every generation gains Elo via SPRT before generating the next dataset.

---

## 5. Match-Play, Time Management & Protocol

1. **Time Management (`go movetime <ms>`):**
   - Use `std::time::Instant`, checking elapsed time every `1,024` nodes, with a hard stop at `time_ms.saturating_sub(60)` (always guaranteeing at least depth 1 completes so a legal move is always printed).
   - **Forced Single-Move TT Warmup:** Under fixed `2.0s/move` time control (no carryover!), when `legal_moves.len() == 1` in match mode, spend **`~600–1,000 ms`** searching that move anyway to pre-populate the TT for the next turn. (Expose a `--fast-forced` / `0 ms` flag strictly for `datagen` speed.)
   - Stop early only on a proven forced win/loss mate score.
2. **Stable Dynamic Contempt:**
   - Compute `draw_score` **once per `go movetime`** (never flip contempt mid-search to avoid aspiration/TT oscillations): e.g., `-15 cp` in opening/middlegame (`total_pieces >= 14`), fading linearly to `0` by `total_pieces <= 8` (or `0` / slightly positive if the previous turn's root eval showed us significantly behind).
3. **Strict Mini-UCI CLI Protocol (`src/protocol.rs`):**
   - Read line-by-line from `stdin` supporting `uci` (`id name ...` / `uciok`), `isready` (`readyok`), `newgame`, `position startpos [moves ...]`, `go movetime <ms>`, and `quit`.
   - Emit optional live `info depth <d> score cp <cp> nodes <n> pv ...` lines and always write `bestmove <move>\n` to `stdout`, immediately calling `stdout.flush()`.
   - Send any non-protocol debug diagnostics exclusively to `stderr`.
   - Cleanly join worker threads before printing `bestmove` and exit with code `0` on `quit`.
4. **Scientific Testing (`tools/sprt.py`):**
   - Run automated 200–400 game matches between engine versions over the Mini-UCI CLI protocol using paired randomized 3-move openings (both colors per opening, matching [SPEC.md](./SPEC.md)). Never keep a search or NNUE change that fails SPRT.

---

## 6. Implementation Milestones

1. **Milestone 1 — Core Rules & Harness:** 35-bit ghost-bit bitboard, recursive multi-jump movegen, `perft(1..=11)` + edge-case torture tests, Mini-UCI CLI protocol, and `tools/sprt.py` match runner.
2. **Milestone 2 — Search Engine & Gen 0 HCE:** PVS, aspiration windows, captures-only Q-search, lockless 4-bucket TT, capped extensions, RFP/Futility/ProbCut/LMR, exact-order 2-fold/3-fold & 80-halfmove decay, time management, and Gen 0 HCE.
3. **Milestone 3 — Self-Play Datagen & NNUE:** Dual-accumulator AVX2 NNUE in Rust, multi-threaded fixed-node `datagen` (quiet positions + deep-labeled endgame oversampling), and PyTorch `train_nnue.py` on `scrawnyboi`.
4. **Milestone 4 — Iterative Bootstrapping & Polish:** 5–8 NNUE training generations (SPRT-gated), contempt & search margin tuning, Lazy SMP verification, and PGO competition binary build.