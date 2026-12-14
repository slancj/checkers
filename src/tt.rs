use std::sync::atomic::{AtomicU64, Ordering};

use crate::board::{bit_to_sq32, sq32_to_bit, Board, Color, PROMO_BLACK, PROMO_WHITE};
use crate::movegen::Move;

pub const BOUND_EXACT: u8 = 1;
pub const BOUND_LOWER: u8 = 2;
pub const BOUND_UPPER: u8 = 3;
pub const EVAL_NONE: i16 = i16::MIN;

// Compile-time deterministic Zobrist keys via splitmix64
const fn splitmix64(mut x: u64) -> (u64, u64) {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    (x, z ^ (z >> 31))
}

struct ZobristKeys {
    pieces: [[u64; 32]; 4], // 0: B man, 1: B king, 2: W man, 3: W king
    stm: u64,
}

const ZOBRIST: ZobristKeys = {
    let mut state = 0xD1B5_4A32_D192_ED03u64;
    let mut pieces = [[0u64; 32]; 4];
    let mut p = 0;
    while p < 4 {
        let mut sq = 0;
        while sq < 32 {
            let (next_state, val) = splitmix64(state);
            state = next_state;
            pieces[p][sq] = val;
            sq += 1;
        }
        p += 1;
    }
    let (_, stm) = splitmix64(state);
    ZobristKeys { pieces, stm }
};

/// Full Zobrist hash of a board state
pub fn compute_hash(board: &Board) -> u64 {
    let mut h = 0u64;

    let mut m = board.black & !board.kings;
    while m != 0 {
        let bit = m.trailing_zeros() as u8;
        m &= m - 1;
        h ^= ZOBRIST.pieces[0][bit_to_sq32(bit)];
    }

    let mut k = board.black & board.kings;
    while k != 0 {
        let bit = k.trailing_zeros() as u8;
        k &= k - 1;
        h ^= ZOBRIST.pieces[1][bit_to_sq32(bit)];
    }

    let mut m = board.white & !board.kings;
    while m != 0 {
        let bit = m.trailing_zeros() as u8;
        m &= m - 1;
        h ^= ZOBRIST.pieces[2][bit_to_sq32(bit)];
    }

    let mut k = board.white & board.kings;
    while k != 0 {
        let bit = k.trailing_zeros() as u8;
        k &= k - 1;
        h ^= ZOBRIST.pieces[3][bit_to_sq32(bit)];
    }

    if board.stm == Color::White {
        h ^= ZOBRIST.stm;
    }
    h
}

/// Fast incremental Zobrist update for applying `mv` to `board`
#[inline]
pub fn next_hash(mut h: u64, board: &Board, mv: Move) -> u64 {
    let from_mask = 1u64 << mv.from();
    let to_mask = 1u64 << mv.to();
    let was_king = (board.kings & from_mask) != 0;
    let promo_mask = match board.stm {
        Color::Black => PROMO_BLACK,
        Color::White => PROMO_WHITE,
    };
    let now_king = was_king || (to_mask & promo_mask) != 0;

    let (man_idx, king_idx, opp_man_idx, opp_king_idx) = match board.stm {
        Color::Black => (0, 1, 2, 3),
        Color::White => (2, 3, 0, 1),
    };

    h ^= ZOBRIST.pieces[if was_king { king_idx } else { man_idx }][bit_to_sq32(mv.from())];
    h ^= ZOBRIST.pieces[if now_king { king_idx } else { man_idx }][bit_to_sq32(mv.to())];

    let mut cap = mv.captured();
    while cap != 0 {
        let bit = cap.trailing_zeros() as u8;
        cap &= cap - 1;
        let cap_is_king = (board.kings & (1u64 << bit)) != 0;
        let idx = if cap_is_king {
            opp_king_idx
        } else {
            opp_man_idx
        };
        h ^= ZOBRIST.pieces[idx][bit_to_sq32(bit)];
    }

    h ^ ZOBRIST.stm
}

/// Men-only Zobrist hash (for Static Eval Correction History)
pub fn compute_men_hash(board: &Board) -> u64 {
    let mut h = 0u64;
    let mut m = board.black & !board.kings;
    while m != 0 {
        let bit = m.trailing_zeros() as u8;
        m &= m - 1;
        h ^= ZOBRIST.pieces[0][bit_to_sq32(bit)];
    }
    let mut m = board.white & !board.kings;
    while m != 0 {
        let bit = m.trailing_zeros() as u8;
        m &= m - 1;
        h ^= ZOBRIST.pieces[2][bit_to_sq32(bit)];
    }
    h
}

/// Fast incremental men-only Zobrist update
#[inline]
pub fn next_men_hash(mut h: u64, board: &Board, mv: Move) -> u64 {
    let from = mv.from();
    let to = mv.to();
    let from_mask = 1u64 << from;
    let to_mask = 1u64 << to;
    let was_king = (board.kings & from_mask) != 0;
    let (man_idx, opp_man_idx, promo_mask) = match board.stm {
        Color::Black => (0, 2, PROMO_BLACK),
        Color::White => (2, 0, PROMO_WHITE),
    };

    if !was_king {
        h ^= ZOBRIST.pieces[man_idx][bit_to_sq32(from)];
        if (to_mask & promo_mask) == 0 {
            h ^= ZOBRIST.pieces[man_idx][bit_to_sq32(to)];
        }
    }

    let mut cap_men = mv.captured() & !board.kings;
    while cap_men != 0 {
        let bit = cap_men.trailing_zeros() as u8;
        cap_men &= cap_men - 1;
        h ^= ZOBRIST.pieces[opp_man_idx][bit_to_sq32(bit)];
    }

    h
}

#[derive(Copy, Clone, Debug)]
pub struct TTProbe {
    pub score: i32,
    pub eval: i16,
    pub best_from: u8, // internal 35-bit index
    pub best_to: u8,   // internal 35-bit index
    pub cap_count: u8,
    pub has_move: bool,
    pub depth_frac: i32, // reconstructed fractional depth (16 = 1 ply)
    pub bound: u8,
    pub generation: u8,
}

#[repr(C)]
struct TTEntry {
    key_xor_data: AtomicU64,
    data: AtomicU64,
}

#[repr(C, align(64))]
struct TTBucket {
    entries: [TTEntry; 4],
}

pub struct TranspositionTable {
    buckets: Vec<TTBucket>,
    mask: usize,
    generation: u8, // 6-bit age in 1..=63
}

impl TranspositionTable {
    pub fn new_mb(mb: usize) -> Self {
        let bytes = mb.max(1) * 1024 * 1024;
        let raw_buckets = (bytes / std::mem::size_of::<TTBucket>()).max(1024);
        let num_buckets = if raw_buckets.is_power_of_two() {
            raw_buckets
        } else {
            (raw_buckets.next_power_of_two() >> 1).max(1024)
        };

        let mut buckets = Vec::with_capacity(num_buckets);
        for _ in 0..num_buckets {
            buckets.push(TTBucket {
                entries: [
                    TTEntry {
                        key_xor_data: AtomicU64::new(0),
                        data: AtomicU64::new(0),
                    },
                    TTEntry {
                        key_xor_data: AtomicU64::new(0),
                        data: AtomicU64::new(0),
                    },
                    TTEntry {
                        key_xor_data: AtomicU64::new(0),
                        data: AtomicU64::new(0),
                    },
                    TTEntry {
                        key_xor_data: AtomicU64::new(0),
                        data: AtomicU64::new(0),
                    },
                ],
            });
        }

        // Ask Linux for transparent huge pages on the (typically 256 MB) table:
        // fewer TLB misses on random probes. Best-effort; ignored on failure.
        #[cfg(target_os = "linux")]
        {
            extern "C" {
                fn madvise(addr: *mut std::ffi::c_void, len: usize, advice: std::ffi::c_int) -> std::ffi::c_int;
            }
            let len = num_buckets * std::mem::size_of::<TTBucket>();
            unsafe {
                madvise(buckets.as_ptr() as *mut std::ffi::c_void, len, 14 /* MADV_HUGEPAGE */);
            }
        }

        Self {
            buckets,
            mask: num_buckets - 1,
            generation: 1,
        }
    }

    #[inline]
    pub fn generation(&self) -> u8 {
        self.generation
    }

    /// Advance TT generation (1..=63). On wrap the counter returns to 1 WITHOUT clearing
    /// the table (a mid-game 256 MB memset would eat the move clock); returns `true` so
    /// the caller can invalidate the reused generation's bookkeeping (swindle bitmask).
    /// Full clears happen only in `new_game`, where no clock is running.
    pub fn new_generation(&mut self) -> bool {
        self.generation = (self.generation + 1) & 0x3F;
        if self.generation == 0 {
            self.generation = 1;
            return true;
        }
        false
    }

    /// Full table clear + generation reset to 1 (called from `new_game` only).
    pub fn clear_and_reset_generation(&mut self) {
        self.clear();
        self.generation = 1;
    }

    pub fn clear(&self) {
        for b in &self.buckets {
            for e in &b.entries {
                e.key_xor_data.store(0, Ordering::Relaxed);
                e.data.store(0, Ordering::Relaxed);
            }
        }
    }

    /// Issue a hardware cache prefetch for the TT bucket of `key` before `make_move`
    #[inline]
    pub fn prefetch(&self, key: u64) {
        #[cfg(target_arch = "x86_64")]
        unsafe {
            let ptr = self.buckets.as_ptr().add((key as usize) & self.mask) as *const i8;
            std::arch::x86_64::_mm_prefetch(ptr, std::arch::x86_64::_MM_HINT_T0);
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            let _ = key;
        }
    }

    #[inline]
    pub fn probe(&self, key: u64) -> Option<TTProbe> {
        let bucket = &self.buckets[(key as usize) & self.mask];
        for e in &bucket.entries {
            let kxd = e.key_xor_data.load(Ordering::Relaxed);
            let data = e.data.load(Ordering::Relaxed);
            if (kxd ^ data) == key {
                let bound = ((data >> 39) & 3) as u8;
                if bound != 0 {
                    let from32 = ((data >> 16) & 0x1F) as u8;
                    let to32 = ((data >> 21) & 0x1F) as u8;
                    let depth_q = ((data >> 31) & 0xFF) as i32;
                    let eval = ((data >> 47) & 0xFFFF) as u16 as i16;
                    return Some(TTProbe {
                        score: (data & 0xFFFF) as u16 as i16 as i32,
                        eval,
                        best_from: sq32_to_bit(from32),
                        best_to: sq32_to_bit(to32),
                        cap_count: ((data >> 26) & 0x0F) as u8,
                        has_move: ((data >> 30) & 1) != 0,
                        depth_frac: depth_q << 2,
                        bound,
                        generation: ((data >> 41) & 0x3F) as u8,
                    });
                }
            }
        }
        None
    }

    #[inline]
    #[allow(clippy::too_many_arguments)]
    pub fn store(
        &self,
        key: u64,
        score: i32,
        static_eval: i16,
        best_move: Option<Move>,
        depth_frac: i32,
        bound: u8,
    ) {
        let bucket = &self.buckets[(key as usize) & self.mask];
        let clamped_score = score.clamp(i16::MIN as i32 + 1, i16::MAX as i32) as i16 as u16 as u64;
        let (has_mv, from32, to32, cap_cnt) = match best_move {
            Some(m) => (
                1u64,
                (bit_to_sq32(m.from()) as u64) & 0x1F,
                (bit_to_sq32(m.to()) as u64) & 0x1F,
                (m.captured().count_ones() as u64) & 0x0F,
            ),
            None => (0u64, 0u64, 0u64, 0u64),
        };
        let depth_q = ((depth_frac.max(0) >> 2).min(255)) as u64;
        let eval_bits = (static_eval as u16) as u64;

        // Exact 63-bit packing (zero overlaps):
        // 0..16 score | 16..21 from32 | 21..26 to32 | 26..30 cap_cnt | 30 has_mv
        // 31..39 depth_q | 39..41 bound | 41..47 gen | 47..63 eval
        let new_data = clamped_score
            | (from32 << 16)
            | (to32 << 21)
            | (cap_cnt << 26)
            | (has_mv << 30)
            | (depth_q << 31)
            | (((bound as u64) & 3) << 39)
            | (((self.generation as u64) & 0x3F) << 41)
            | (eval_bits << 47);

        let mut final_data = new_data;
        let mut replace_idx = 0usize;
        let mut worst_priority = i32::MAX;

        for (i, e) in bucket.entries.iter().enumerate() {
            let kxd = e.key_xor_data.load(Ordering::Relaxed);
            let old_data = e.data.load(Ordering::Relaxed);
            let old_bound = ((old_data >> 39) & 3) as u8;

            if old_bound == 0 {
                replace_idx = i;
                break;
            }

            let old_depth_q = ((old_data >> 31) & 0xFF) as i32;
            let old_gen = ((old_data >> 41) & 0x3F) as u8;

            if (kxd ^ old_data) == key {
                let old_is_exact = old_bound == BOUND_EXACT;
                let can_replace = bound == BOUND_EXACT
                    || old_gen != self.generation
                    || (!old_is_exact && (depth_q as i32) + 4 >= old_depth_q)
                    || (depth_q as i32) >= old_depth_q;
                if can_replace {
                    // Preserve existing best_move if new update has none or is a fail-low
                    const MOVE_MASK: u64 = 0x7FFF << 16; // bits 16..31 (from32|to32|cap_cnt|has_mv)
                    if (best_move.is_none() || bound == BOUND_UPPER)
                        && ((old_data >> 30) & 1) != 0
                    {
                        final_data = (final_data & !MOVE_MASK) | (old_data & MOVE_MASK);
                    }
                    replace_idx = i;
                } else {
                    return;
                }
                break;
            }

            let age = (self.generation.wrapping_sub(old_gen) & 0x3F) as i32;
            let priority = old_depth_q - age * 16;
            if priority < worst_priority {
                worst_priority = priority;
                replace_idx = i;
            }
        }

        let target = &bucket.entries[replace_idx];
        target.data.store(final_data, Ordering::Relaxed);
        target.key_xor_data.store(key ^ final_data, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::pdn_to_bit;
    use crate::movegen::generate_moves;

    fn verify_incremental(board: &Board, hash: u64, men_hash: u64, depth: u8) {
        assert_eq!(hash, compute_hash(board));
        assert_eq!(men_hash, compute_men_hash(board));
        if depth == 0 {
            return;
        }
        let moves = generate_moves(board);
        for &mv in moves.as_slice() {
            let next = board.make_move(mv);
            let nh = next_hash(hash, board, mv);
            let nmh = next_men_hash(men_hash, board, mv);
            verify_incremental(&next, nh, nmh, depth - 1);
        }
    }

    #[test]
    fn incremental_zobrist_and_men_hash_match_full_recompute() {
        let b = Board::new();
        verify_incremental(&b, compute_hash(&b), compute_men_hash(&b), 5);
    }

    #[test]
    fn incremental_zobrist_handles_king_diamond_loop() {
        let mask_of = |pdns: &[u8]| -> u64 {
            pdns.iter().fold(0u64, |acc, &p| acc | (1u64 << pdn_to_bit(p)))
        };
        let b = Board {
            black: mask_of(&[10]),
            white: mask_of(&[15, 23, 22, 14]),
            kings: mask_of(&[10]),
            stm: Color::Black,
            halfmove_clock: 0,
        };
        let h = compute_hash(&b);
        let mh = compute_men_hash(&b);
        for &mv in generate_moves(&b).as_slice() {
            let next = b.make_move(mv);
            assert_eq!(next_hash(h, &b, mv), compute_hash(&next));
            assert_eq!(next_men_hash(mh, &b, mv), compute_men_hash(&next));
        }
    }

    #[test]
    fn tt_store_probe_roundtrip() {
        let tt = TranspositionTable::new_mb(1);
        let key = 0x1234_5678_9ABC_DEF0;
        let mv = Move::new(10, 14, 0);
        tt.store(key, -125, 42, Some(mv), 9 * 16, BOUND_EXACT);
        let hit = tt.probe(key).expect("expected TT hit");
        assert_eq!(hit.score, -125);
        assert_eq!(hit.eval, 42);
        assert_eq!(hit.depth_frac, 9 * 16);
        assert_eq!(hit.bound, BOUND_EXACT);
        assert!(hit.has_move);
        assert_eq!(hit.best_from, 10);
        assert_eq!(hit.best_to, 14);
        assert_eq!(hit.generation, tt.generation());
    }

    #[test]
    fn tt_store_preserves_best_move_on_none_upper_update() {
        let tt = TranspositionTable::new_mb(1);
        let key = 0xDEAD_BEEF_CAFE_F00D;
        let mv = Move::new(10, 14, 0);
        tt.store(key, 120, 30, Some(mv), 8 * 16, BOUND_EXACT);
        // Fail-low update with no move must not wipe the discovered best move.
        tt.store(key, -60, EVAL_NONE, None, 8 * 16, BOUND_UPPER);
        let hit = tt.probe(key).expect("expected TT hit");
        assert_eq!(hit.bound, BOUND_UPPER);
        assert!(hit.has_move);
        assert_eq!(hit.best_from, 10);
        assert_eq!(hit.best_to, 14);
    }
}
