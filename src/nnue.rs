use std::fs;
use std::io;
use std::path::Path;

use crate::board::{bit_to_sq32, Board, Color, PROMO_BLACK, PROMO_WHITE, SYS_EVEN_ROWS};
use crate::movegen::Move;

pub const INPUT_BUCKETS: usize = 4;
pub const FEATS_PER_BUCKET: usize = 128; // 4 piece types * 32 squares
pub const INPUT_SIZE: usize = INPUT_BUCKETS * FEATS_PER_BUCKET; // 512
pub const HIDDEN: usize = 256;
pub const OUTPUT_BUCKETS: usize = 8;

pub const QA: i32 = 255;
pub const QB: i32 = 64;
pub const SCALE: i32 = 400;

const MAGIC: &[u8; 8] = b"CKNNUE01";
const VERSION: u32 = 1;

#[cfg(has_embedded_nnue)]
static EMBEDDED_BYTES: &[u8] = include_bytes!("../nets/nnue.bin");

#[repr(C, align(64))]
pub struct Network {
    pub ft_weights: [[i16; HIDDEN]; INPUT_SIZE],
    pub ft_biases: [i16; HIDDEN],
    pub out_weights: [[i16; HIDDEN * 2]; OUTPUT_BUCKETS], // [0..256 stm | 256..512 opp]
    pub out_biases: [i32; OUTPUT_BUCKETS],                // scaled by QA * QB
    pub out_opp_weights: [i32; OUTPUT_BUCKETS],           // scaled by QA * QB
}

#[repr(C, align(64))]
#[derive(Copy, Clone)]
pub struct Accumulator {
    pub v: [[i16; HIDDEN]; 2], // 0 = Black perspective, 1 = White perspective
    pub kb: [u8; 2],           // king-presence bucket per perspective
}

impl Default for Accumulator {
    fn default() -> Self {
        Self {
            v: [[0; HIDDEN]; 2],
            kb: [0; 2],
        }
    }
}

#[inline]
fn king_buckets(board: &Board) -> [u8; 2] {
    let has_bk = ((board.black & board.kings) != 0) as u8;
    let has_wk = ((board.white & board.kings) != 0) as u8;
    [(has_bk << 1) | has_wk, (has_wk << 1) | has_bk]
}

/// Feature indices `(black_persp_idx, white_persp_idx)` for a piece at internal `bit`.
#[inline]
fn feature_indices(kb: [u8; 2], bit: u8, piece_color: Color, is_king: bool) -> (usize, usize) {
    let sq = bit_to_sq32(bit);
    let rsq = 31 - sq;
    let (b_pt, w_pt) = match (piece_color, is_king) {
        (Color::Black, false) => (0usize, 2usize),
        (Color::Black, true) => (1usize, 3usize),
        (Color::White, false) => (2usize, 0usize),
        (Color::White, true) => (3usize, 1usize),
    };
    let b_idx = (kb[0] as usize) * FEATS_PER_BUCKET + b_pt * 32 + sq;
    let w_idx = (kb[1] as usize) * FEATS_PER_BUCKET + w_pt * 32 + rsq;
    (b_idx, w_idx)
}

impl Network {
    pub fn load_embedded() -> Option<Box<Self>> {
        #[cfg(has_embedded_nnue)]
        {
            Self::from_bytes(EMBEDDED_BYTES).ok()
        }
        #[cfg(not(has_embedded_nnue))]
        {
            None
        }
    }

    pub fn load_file(path: &Path) -> io::Result<Box<Self>> {
        let bytes = fs::read(path)?;
        Self::from_bytes(&bytes)
    }

    pub fn from_bytes(bytes: &[u8]) -> io::Result<Box<Self>> {
        let expected_len = 16
            + INPUT_SIZE * HIDDEN * 2
            + HIDDEN * 2
            + OUTPUT_BUCKETS * (HIDDEN * 2) * 2
            + OUTPUT_BUCKETS * 4
            + OUTPUT_BUCKETS * 4;
        if bytes.len() != expected_len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid NNUE size: got {}, expected {expected_len}", bytes.len()),
            ));
        }
        if &bytes[0..8] != MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid NNUE magic",
            ));
        }
        let ver = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
        let hid = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        if ver != VERSION || hid != HIDDEN {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unsupported NNUE header: ver={ver}, hidden={hid}"),
            ));
        }

        let mut net = Box::new(Self {
            ft_weights: [[0; HIDDEN]; INPUT_SIZE],
            ft_biases: [0; HIDDEN],
            out_weights: [[0; HIDDEN * 2]; OUTPUT_BUCKETS],
            out_biases: [0; OUTPUT_BUCKETS],
            out_opp_weights: [0; OUTPUT_BUCKETS],
        });

        let mut off = 16usize;
        let read_i16 = |b: &[u8], o: &mut usize| -> i16 {
            let v = i16::from_le_bytes([b[*o], b[*o + 1]]);
            *o += 2;
            v
        };
        let read_i32 = |b: &[u8], o: &mut usize| -> i32 {
            let v = i32::from_le_bytes([b[*o], b[*o + 1], b[*o + 2], b[*o + 3]]);
            *o += 4;
            v
        };

        for row in net.ft_weights.iter_mut() {
            for v in row.iter_mut() {
                *v = read_i16(bytes, &mut off);
            }
        }
        for v in net.ft_biases.iter_mut() {
            *v = read_i16(bytes, &mut off);
        }
        for row in net.out_weights.iter_mut() {
            for v in row.iter_mut() {
                *v = read_i16(bytes, &mut off);
            }
        }
        for v in net.out_biases.iter_mut() {
            *v = read_i32(bytes, &mut off);
        }
        for v in net.out_opp_weights.iter_mut() {
            *v = read_i32(bytes, &mut off);
        }

        Ok(net)
    }

    /// Evaluate a standalone board (used at root / swindle checks)
    #[inline]
    pub fn evaluate_board(&self, board: &Board) -> i32 {
        let mut acc = Accumulator::default();
        acc.refresh(self, board);
        self.evaluate(&acc, board)
    }

    /// Evaluate from an already-updated incremental `Accumulator`
    #[inline]
    pub fn evaluate(&self, acc: &Accumulator, board: &Board) -> i32 {
        let black_cnt = board.black.count_ones() as i32;
        let white_cnt = board.white.count_ones() as i32;
        let total_pieces = (black_cnt + white_cnt).max(1);
        let bucket = (((total_pieces - 1) / 3) as usize).min(OUTPUT_BUCKETS - 1);

        let stm_idx = board.stm as usize;
        let opp_idx = stm_idx ^ 1;
        let stm_acc = &acc.v[stm_idx];
        let opp_acc = &acc.v[opp_idx];
        let w = &self.out_weights[bucket];

        let dot = dot_screlu(stm_acc, opp_acc, w);

        let opp_sign = if black_cnt == white_cnt && total_pieces <= 16 {
            let stm_has_move =
                (((board.black | board.white) & SYS_EVEN_ROWS).count_ones() & 1) != 0;
            if stm_has_move { 1 } else { -1 }
        } else {
            0
        };

        let raw_q = (dot / QA as i64)
            + self.out_biases[bucket] as i64
            + opp_sign as i64 * self.out_opp_weights[bucket] as i64;
        let mut score = ((raw_q * SCALE as i64) / (QA * QB) as i64) as i32;

        // Match HCE's smooth 40-move draw decay
        if board.halfmove_clock > 32 {
            let scale = (84 - board.halfmove_clock as i32).max(4);
            score = (score * scale) / 52;
        }
        score
    }
}

impl Accumulator {
    /// Full accumulator recompute from `board`
    pub fn refresh(&mut self, net: &Network, board: &Board) {
        let kb = king_buckets(board);
        self.kb = kb;
        self.v[0] = net.ft_biases;
        self.v[1] = net.ft_biases;

        let mut add_mask = |mut mask: u64, color: Color, is_king: bool| {
            while mask != 0 {
                let bit = mask.trailing_zeros() as u8;
                mask &= mask - 1;
                let (bi, wi) = feature_indices(kb, bit, color, is_king);
                vec_add_inplace(&mut self.v[0], &net.ft_weights[bi]);
                vec_add_inplace(&mut self.v[1], &net.ft_weights[wi]);
            }
        };

        add_mask(board.black & !board.kings, Color::Black, false);
        add_mask(board.black & board.kings, Color::Black, true);
        add_mask(board.white & !board.kings, Color::White, false);
        add_mask(board.white & board.kings, Color::White, true);
    }

    /// Incremental update from `src` (`old_board`) -> `self` (`next_board`) via `mv`.
    /// Falls back to `refresh` only on the rare king-presence bucket transition (<2% of moves).
    #[inline]
    pub fn apply_move(
        &mut self,
        src: &Accumulator,
        net: &Network,
        old_board: &Board,
        next_board: &Board,
        mv: Move,
    ) {
        let new_kb = king_buckets(next_board);
        if new_kb != src.kb {
            self.refresh(net, next_board);
            return;
        }

        self.kb = new_kb;
        let from_mask = 1u64 << mv.from();
        let to_mask = 1u64 << mv.to();
        let was_king = (old_board.kings & from_mask) != 0;
        let promo_mask = match old_board.stm {
            Color::Black => PROMO_BLACK,
            Color::White => PROMO_WHITE,
        };
        let now_king = was_king || (to_mask & promo_mask) != 0;

        let (sub_b, sub_w) = feature_indices(new_kb, mv.from(), old_board.stm, was_king);
        let (add_b, add_w) = feature_indices(new_kb, mv.to(), old_board.stm, now_king);

        vec_sub_add(
            &mut self.v[0],
            &src.v[0],
            &net.ft_weights[sub_b],
            &net.ft_weights[add_b],
        );
        vec_sub_add(
            &mut self.v[1],
            &src.v[1],
            &net.ft_weights[sub_w],
            &net.ft_weights[add_w],
        );

        let mut cap = mv.captured();
        if cap != 0 {
            let opp = old_board.stm.opp();
            while cap != 0 {
                let bit = cap.trailing_zeros() as u8;
                cap &= cap - 1;
                let cap_king = (old_board.kings & (1u64 << bit)) != 0;
                let (cb, cw) = feature_indices(new_kb, bit, opp, cap_king);
                vec_sub_inplace(&mut self.v[0], &net.ft_weights[cb]);
                vec_sub_inplace(&mut self.v[1], &net.ft_weights[cw]);
            }
        }
    }
}

// ============================================================================
// SIMD (AVX2) + Portable Scalar Kernels (Guaranteed Bit-for-Bit Identical)
// ============================================================================

#[inline]
fn vec_add_inplace(dst: &mut [i16; HIDDEN], w: &[i16; HIDDEN]) {
    // Compile-time fast path when built with -C target-cpu=native on AVX2 hardware:
    // no runtime CPUID check, and LLVM can inline the AVX2 loop into callers.
    #[cfg(all(target_arch = "x86_64", target_feature = "avx2"))]
    {
        unsafe { vec_add_inplace_avx2(dst, w) };
        return;
    }
    #[cfg(all(target_arch = "x86_64", not(target_feature = "avx2")))]
    {
        if is_x86_feature_detected!("avx2") {
            unsafe { vec_add_inplace_avx2(dst, w) };
            return;
        }
    }
    for i in 0..HIDDEN {
        dst[i] = dst[i].wrapping_add(w[i]);
    }
}

#[inline]
fn vec_sub_inplace(dst: &mut [i16; HIDDEN], w: &[i16; HIDDEN]) {
    #[cfg(all(target_arch = "x86_64", target_feature = "avx2"))]
    {
        unsafe { vec_sub_inplace_avx2(dst, w) };
        return;
    }
    #[cfg(all(target_arch = "x86_64", not(target_feature = "avx2")))]
    {
        if is_x86_feature_detected!("avx2") {
            unsafe { vec_sub_inplace_avx2(dst, w) };
            return;
        }
    }
    for i in 0..HIDDEN {
        dst[i] = dst[i].wrapping_sub(w[i]);
    }
}

#[inline]
fn vec_sub_add(
    dst: &mut [i16; HIDDEN],
    src: &[i16; HIDDEN],
    sub_w: &[i16; HIDDEN],
    add_w: &[i16; HIDDEN],
) {
    #[cfg(all(target_arch = "x86_64", target_feature = "avx2"))]
    {
        unsafe { vec_sub_add_avx2(dst, src, sub_w, add_w) };
        return;
    }
    #[cfg(all(target_arch = "x86_64", not(target_feature = "avx2")))]
    {
        if is_x86_feature_detected!("avx2") {
            unsafe { vec_sub_add_avx2(dst, src, sub_w, add_w) };
            return;
        }
    }
    for i in 0..HIDDEN {
        dst[i] = src[i].wrapping_sub(sub_w[i]).wrapping_add(add_w[i]);
    }
}

#[inline]
fn dot_screlu(stm: &[i16; HIDDEN], opp: &[i16; HIDDEN], w: &[i16; HIDDEN * 2]) -> i64 {
    #[cfg(all(target_arch = "x86_64", target_feature = "avx2"))]
    {
        return unsafe { dot_screlu_avx2(stm, opp, w) };
    }
    #[cfg(all(target_arch = "x86_64", not(target_feature = "avx2")))]
    {
        if is_x86_feature_detected!("avx2") {
            return unsafe { dot_screlu_avx2(stm, opp, w) };
        }
    }
    dot_screlu_scalar(stm, opp, w)
}

#[inline]
fn dot_screlu_scalar(stm: &[i16; HIDDEN], opp: &[i16; HIDDEN], w: &[i16; HIDDEN * 2]) -> i64 {
    // i64 accumulation: worst case 512 * 255^2 * 127 = 4.22B overflows i32.
    let mut sum: i64 = 0;
    for i in 0..HIDDEN {
        let v = (stm[i] as i64).clamp(0, QA as i64);
        sum += (v * (w[i] as i64)) * v;
    }
    for i in 0..HIDDEN {
        let v = (opp[i] as i64).clamp(0, QA as i64);
        sum += (v * (w[HIDDEN + i] as i64)) * v;
    }
    sum
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn vec_add_inplace_avx2(dst: &mut [i16; HIDDEN], w: &[i16; HIDDEN]) {
    use std::arch::x86_64::*;
    let mut i = 0;
    while i < HIDDEN {
        let d = _mm256_loadu_si256(dst.as_ptr().add(i) as *const __m256i);
        let a = _mm256_loadu_si256(w.as_ptr().add(i) as *const __m256i);
        _mm256_storeu_si256(dst.as_mut_ptr().add(i) as *mut __m256i, _mm256_add_epi16(d, a));
        i += 16;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn vec_sub_inplace_avx2(dst: &mut [i16; HIDDEN], w: &[i16; HIDDEN]) {
    use std::arch::x86_64::*;
    let mut i = 0;
    while i < HIDDEN {
        let d = _mm256_loadu_si256(dst.as_ptr().add(i) as *const __m256i);
        let s = _mm256_loadu_si256(w.as_ptr().add(i) as *const __m256i);
        _mm256_storeu_si256(dst.as_mut_ptr().add(i) as *mut __m256i, _mm256_sub_epi16(d, s));
        i += 16;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn vec_sub_add_avx2(
    dst: &mut [i16; HIDDEN],
    src: &[i16; HIDDEN],
    sub_w: &[i16; HIDDEN],
    add_w: &[i16; HIDDEN],
) {
    use std::arch::x86_64::*;
    let mut i = 0;
    while i < HIDDEN {
        let s = _mm256_loadu_si256(src.as_ptr().add(i) as *const __m256i);
        let sw = _mm256_loadu_si256(sub_w.as_ptr().add(i) as *const __m256i);
        let aw = _mm256_loadu_si256(add_w.as_ptr().add(i) as *const __m256i);
        let res = _mm256_add_epi16(_mm256_sub_epi16(s, sw), aw);
        _mm256_storeu_si256(dst.as_mut_ptr().add(i) as *mut __m256i, res);
        i += 16;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn dot_screlu_avx2(
    stm: &[i16; HIDDEN],
    opp: &[i16; HIDDEN],
    w: &[i16; HIDDEN * 2],
) -> i64 {
    use std::arch::x86_64::*;
    let zero = _mm256_setzero_si256();
    let qa = _mm256_set1_epi16(QA as i16);
    let mut sum = _mm256_setzero_si256();

    let mut i = 0;
    while i < HIDDEN {
        let v = _mm256_loadu_si256(stm.as_ptr().add(i) as *const __m256i);
        let c = _mm256_min_epi16(_mm256_max_epi16(v, zero), qa);
        let wt = _mm256_loadu_si256(w.as_ptr().add(i) as *const __m256i);
        let cw = _mm256_mullo_epi16(c, wt); // |c*wt| <= 255*127 = 32385 < 32767
        sum = _mm256_add_epi32(sum, _mm256_madd_epi16(cw, c));
        i += 16;
    }

    let mut i = 0;
    while i < HIDDEN {
        let v = _mm256_loadu_si256(opp.as_ptr().add(i) as *const __m256i);
        let c = _mm256_min_epi16(_mm256_max_epi16(v, zero), qa);
        let wt = _mm256_loadu_si256(w.as_ptr().add(HIDDEN + i) as *const __m256i);
        let cw = _mm256_mullo_epi16(c, wt);
        sum = _mm256_add_epi32(sum, _mm256_madd_epi16(cw, c));
        i += 16;
    }

    // Horizontal sum in i64: the worst-case total (4.22B) exceeds i32::MAX.
    let lo128 = _mm256_castsi256_si128(sum);
    let hi128 = _mm256_extracti128_si256(sum, 1);
    let lo64 = _mm256_cvtepi32_epi64(lo128);
    let hi64 = _mm256_cvtepi32_epi64(hi128);
    let s = _mm256_add_epi64(lo64, hi64);
    let s128 = _mm_add_epi64(
        _mm256_castsi256_si128(s),
        _mm256_extracti128_si256(s, 1),
    );
    // lane 0 of s64 now holds the full total; extract it directly.
    let s64 = _mm_add_epi64(s128, _mm_unpackhi_epi64(s128, s128));
    _mm_cvtsi128_si64(s64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::VALID_MASK;
    use crate::movegen::generate_moves;
    use crate::tb::flip_board_180;

    fn random_net(seed: u64) -> Box<Network> {
        let mut s = seed;
        let mut next = || {
            s = s.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = s;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };
        let mut net = Box::new(Network {
            ft_weights: [[0; HIDDEN]; INPUT_SIZE],
            ft_biases: [0; HIDDEN],
            out_weights: [[0; HIDDEN * 2]; OUTPUT_BUCKETS],
            out_biases: [0; OUTPUT_BUCKETS],
            out_opp_weights: [0; OUTPUT_BUCKETS],
        });
        for row in net.ft_weights.iter_mut() {
            for v in row.iter_mut() {
                *v = ((next() % 501) as i32 - 250) as i16;
            }
        }
        for v in net.ft_biases.iter_mut() {
            *v = ((next() % 201) as i32 - 100) as i16;
        }
        for row in net.out_weights.iter_mut() {
            for v in row.iter_mut() {
                *v = ((next() % 255) as i32 - 127) as i16;
            }
        }
        for v in net.out_biases.iter_mut() {
            *v = (next() % 20001) as i32 - 10000;
        }
        for v in net.out_opp_weights.iter_mut() {
            *v = (next() % 8001) as i32 - 4000;
        }
        net
    }

    #[test]
    fn incremental_matches_refresh_and_avx2_matches_scalar() {
        let net = random_net(0xCAFE_BABE);
        let mut board = Board::new();
        let mut acc = Accumulator::default();
        acc.refresh(&net, &board);

        let mut rng = 0x1234_5678u64;
        for _ in 0..400 {
            let moves = generate_moves(&board);
            if moves.is_empty() {
                board = Board::new();
                acc.refresh(&net, &board);
                continue;
            }
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
            let mv = moves.as_slice()[(rng >> 33) as usize % moves.len()];
            let next = board.make_move(mv);

            let mut inc = Accumulator::default();
            inc.apply_move(&acc, &net, &board, &next, mv);

            let mut fresh = Accumulator::default();
            fresh.refresh(&net, &next);

            assert_eq!(inc.kb, fresh.kb);
            assert_eq!(inc.v, fresh.v, "incremental drift on move {mv:?}");

            let b_idx = (((next.black | next.white).count_ones() as usize - 1) / 3).min(7);
            let s_idx = next.stm as usize;
            let fast = dot_screlu(&inc.v[s_idx], &inc.v[s_idx ^ 1], &net.out_weights[b_idx]);
            let slow =
                dot_screlu_scalar(&inc.v[s_idx], &inc.v[s_idx ^ 1], &net.out_weights[b_idx]);
            assert_eq!(fast, slow);

            board = next;
            acc = inc;
        }
    }

    #[test]
    fn nnue_is_180_degree_symmetric() {
        let net = random_net(0xDEAD_BEEF);
        let mut state = 0x9988_7766_5544_3322u64;
        let mut next = || {
            state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z ^ (z >> 31)
        };
        for _ in 0..1000 {
            let occ = next() & VALID_MASK & next();
            if occ == 0 {
                continue;
            }
            let black = occ & next();
            let white = occ & !black;
            let kings = (black | white) & next();
            let b = Board {
                black,
                white,
                kings,
                stm: if next() & 1 == 0 { Color::Black } else { Color::White },
                halfmove_clock: (next() % 80) as u8,
            };
            let f = flip_board_180(&b);
            assert_eq!(net.evaluate_board(&b), net.evaluate_board(&f));
        }
    }
}
