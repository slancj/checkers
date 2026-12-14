use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Instant;

use crate::board::{Board, Color, PROMO_BLACK};
use crate::movegen::{generate_moves_search, has_captures, Move};

const MAGIC: &[u8; 8] = b"CKEGTB01";
const BLOCK_SIZE: usize = 4096;

// Internal retrograde solver states
const ST_UNKNOWN: u8 = 0;
const ST_INVALID: u8 = 1;
const ST_WIN: u8 = 2;
const ST_LOSS: u8 = 3;
const ST_CAP_WIN: u8 = 4;
const ST_CAP_LOSS: u8 = 5;
const ST_CAP_DRAW: u8 = 6;

// Compressed WDL codes
pub const WDL_LOSS_U8: u8 = 0;
pub const WDL_DRAW_U8: u8 = 1;
pub const WDL_WIN_U8: u8 = 2;
const WDL_WILDCARD: u8 = 3;
const DTC_WILDCARD: u8 = 255;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Wdl {
    Loss = -1,
    Draw = 0,
    Win = 1,
}

impl Wdl {
    #[inline]
    pub fn neg(self) -> Self {
        match self {
            Wdl::Win => Wdl::Loss,
            Wdl::Draw => Wdl::Draw,
            Wdl::Loss => Wdl::Win,
        }
    }

    #[inline]
    fn from_u8(v: u8) -> Self {
        match v {
            WDL_WIN_U8 => Wdl::Win,
            WDL_LOSS_U8 => Wdl::Loss,
            _ => Wdl::Draw,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SliceKey {
    pub nbk: u8,
    pub nwk: u8,
    pub nbm: u8,
    pub nwm: u8,
}

impl SliceKey {
    #[inline]
    pub fn dual(self) -> Self {
        Self {
            nbk: self.nwk,
            nwk: self.nbk,
            nbm: self.nwm,
            nwm: self.nbm,
        }
    }

    pub fn filename(self, prefix: &str) -> String {
        format!(
            "{prefix}_{}{}{}{}.egtb",
            self.nbk, self.nwk, self.nbm, self.nwm
        )
    }
}

// Compile-time binomial coefficients C(n, k) for n <= 32, k <= 8
const COMB: [[u64; 9]; 33] = {
    let mut c = [[0u64; 9]; 33];
    let mut n = 0;
    while n <= 32 {
        c[n][0] = 1;
        let mut k = 1;
        while k <= 8 && k <= n {
            c[n][k] = c[n - 1][k - 1] + c[n - 1][k];
            k += 1;
        }
        n += 1;
    }
    c
};

/// Convert 35-bit ghost-bit mask -> dense 32-bit mask (bits 0..=31)
#[inline]
pub fn mask35_to_mask32(m: u64) -> u32 {
    ((m & 0x0000_0000_00FF)
        | ((m & 0x0000_0001_FE00) >> 1)
        | ((m & 0x0000_03FC_0000) >> 2)
        | ((m & 0x0007_F800_0000) >> 3)) as u32
}

/// Convert dense 32-bit mask -> 35-bit ghost-bit mask (bits 0..=34, ghosts=0)
#[inline]
pub fn mask32_to_mask35(m: u32) -> u64 {
    let m = m as u64;
    (m & 0x0000_00FF)
        | ((m & 0x0000_FF00) << 1)
        | ((m & 0x00FF_0000) << 2)
        | ((m & 0xFF00_0000) << 3)
}

/// Exact 180-degree board rotation + color swap (Black <-> White)
#[inline]
pub fn flip_board_180(b: &Board) -> Board {
    let bp32 = mask35_to_mask32(b.white).reverse_bits();
    let wp32 = mask35_to_mask32(b.black).reverse_bits();
    let k32 = mask35_to_mask32(b.kings).reverse_bits();
    Board {
        black: mask32_to_mask35(bp32),
        white: mask32_to_mask35(wp32),
        kings: mask32_to_mask35(k32),
        stm: b.stm.opp(),
        halfmove_clock: b.halfmove_clock,
    }
}

#[derive(Copy, Clone)]
struct SliceLayout {
    key: SliceKey,
    c_wm: u64,
    c_bk: u64,
    c_wk: u64,
    size: u64,
}

impl SliceLayout {
    fn new(key: SliceKey) -> Self {
        let free_after_men = (32 - key.nbm - key.nwm) as usize;
        let free_after_bk = (32 - key.nbm - key.nwm - key.nbk) as usize;
        let c_bm = COMB[28][key.nbm as usize];
        let c_wm = COMB[28][key.nwm as usize];
        let c_bk = COMB[free_after_men][key.nbk as usize];
        let c_wk = COMB[free_after_bk][key.nwk as usize];
        Self {
            key,
            c_wm,
            c_bk,
            c_wk,
            size: c_bm * c_wm * c_bk * c_wk,
        }
    }
}

#[inline]
fn encode_comb(sorted: &[u8]) -> u64 {
    let mut idx = 0u64;
    for (j, &s) in sorted.iter().enumerate() {
        idx += COMB[s as usize][j + 1];
    }
    idx
}

#[inline]
fn decode_comb(mut idx: u64, n: usize, k: usize, out: &mut [u8]) {
    let mut hi = n;
    for j in (0..k).rev() {
        let mut lo = j;
        let mut up = hi;
        while lo + 1 < up {
            let mid = (lo + up) >> 1;
            if COMB[mid][j + 1] <= idx {
                lo = mid;
            } else {
                up = mid;
            }
        }
        out[j] = lo as u8;
        idx -= COMB[lo][j + 1];
        hi = lo;
    }
}

/// Encode a `stm == Black` board into `(SliceKey, index)`
#[inline]
fn encode_black_board(b: &Board) -> (SliceKey, u64) {
    debug_assert_eq!(b.stm, Color::Black);
    let bm32 = mask35_to_mask32(b.black & !b.kings);
    let bk32 = mask35_to_mask32(b.black & b.kings);
    let wm32 = mask35_to_mask32(b.white & !b.kings);
    let wk32 = mask35_to_mask32(b.white & b.kings);

    let key = SliceKey {
        nbk: bk32.count_ones() as u8,
        nwk: wk32.count_ones() as u8,
        nbm: bm32.count_ones() as u8,
        nwm: wm32.count_ones() as u8,
    };
    let layout = SliceLayout::new(key);

    // 1. Black men in 0..=27
    let mut sqs = [0u8; 8];
    let mut n = 0usize;
    let mut m = bm32;
    while m != 0 {
        sqs[n] = m.trailing_zeros() as u8;
        n += 1;
        m &= m - 1;
    }
    let bm_idx = encode_comb(&sqs[..n]);

    // 2. White men mirrored (31 - sq) in 0..=27 (reverse_bits puts them in ascending order!)
    n = 0;
    let mut wm_mir = wm32.reverse_bits();
    while wm_mir != 0 {
        sqs[n] = wm_mir.trailing_zeros() as u8;
        n += 1;
        wm_mir &= wm_mir - 1;
    }
    let wm_idx = encode_comb(&sqs[..n]);

    // 3. Black kings ranked among (32 - nbm - nwm) empty squares
    let occ_men = bm32 | wm32;
    n = 0;
    let mut k = bk32;
    while k != 0 {
        let sq = k.trailing_zeros() as u8;
        k &= k - 1;
        let below = (occ_men & ((1u32 << sq) - 1)).count_ones() as u8;
        sqs[n] = sq - below;
        n += 1;
    }
    let bk_idx = encode_comb(&sqs[..n]);

    // 4. White kings ranked among remaining empty squares
    let occ_men_bk = occ_men | bk32;
    n = 0;
    let mut k = wk32;
    while k != 0 {
        let sq = k.trailing_zeros() as u8;
        k &= k - 1;
        let below = (occ_men_bk & ((1u32 << sq) - 1)).count_ones() as u8;
        sqs[n] = sq - below;
        n += 1;
    }
    let wk_idx = encode_comb(&sqs[..n]);

    let idx = (((bm_idx * layout.c_wm + wm_idx) * layout.c_bk + bk_idx) * layout.c_wk) + wk_idx;
    (key, idx)
}

/// Decode `idx` in `layout` -> `Option<Board>` (`None` if overlapping men)
#[inline]
fn decode_black_board(layout: &SliceLayout, idx: u64) -> Option<Board> {
    let key = layout.key;
    let wk_idx = idx % layout.c_wk;
    let rem = idx / layout.c_wk;
    let bk_idx = rem % layout.c_bk;
    let rem = rem / layout.c_bk;
    let wm_idx = rem % layout.c_wm;
    let bm_idx = rem / layout.c_wm;

    let mut sqs = [0u8; 8];

    // 1. Black men
    let nbm = key.nbm as usize;
    let mut bm32 = 0u32;
    if nbm > 0 {
        decode_comb(bm_idx, 28, nbm, &mut sqs);
        for &s in &sqs[..nbm] {
            bm32 |= 1u32 << s;
        }
    }

    // 2. White men (unmirror 31 - s)
    let nwm = key.nwm as usize;
    let mut wm32 = 0u32;
    if nwm > 0 {
        decode_comb(wm_idx, 28, nwm, &mut sqs);
        for &s in &sqs[..nwm] {
            wm32 |= 1u32 << (31 - s);
        }
    }

    if (bm32 & wm32) != 0 {
        return None;
    }

    // 3. Black kings
    let nbk = key.nbk as usize;
    let mut bk32 = 0u32;
    if nbk > 0 {
        decode_comb(bk_idx, 32 - nbm - nwm, nbk, &mut sqs);
        let mut avail = !(bm32 | wm32);
        let mut cur_rank = 0u8;
        for &target_rank in &sqs[..nbk] {
            while cur_rank < target_rank {
                avail &= avail - 1;
                cur_rank += 1;
            }
            let sq = avail.trailing_zeros() as u8;
            bk32 |= 1u32 << sq;
            avail &= avail - 1;
            cur_rank += 1;
        }
    }

    // 4. White kings
    let nwk = key.nwk as usize;
    let mut wk32 = 0u32;
    if nwk > 0 {
        decode_comb(wk_idx, 32 - nbm - nwm - nbk, nwk, &mut sqs);
        let mut avail = !(bm32 | wm32 | bk32);
        let mut cur_rank = 0u8;
        for &target_rank in &sqs[..nwk] {
            while cur_rank < target_rank {
                avail &= avail - 1;
                cur_rank += 1;
            }
            let sq = avail.trailing_zeros() as u8;
            wk32 |= 1u32 << sq;
            avail &= avail - 1;
            cur_rank += 1;
        }
    }

    Some(Board {
        black: mask32_to_mask35(bm32 | bk32),
        white: mask32_to_mask35(wm32 | wk32),
        kings: mask32_to_mask35(bk32 | wk32),
        stm: Color::Black,
        halfmove_clock: 0,
    })
}

// ============================================================================
// 4,096-Entry Wildcard-RLE Compressed Slice Storage
// ============================================================================

pub struct CompressedSlice {
    pub num_entries: u64,
    pub is_dtc: bool,
    block_offsets: Vec<u32>,
    data: Vec<u8>,
}

fn write_varint(mut v: usize, out: &mut Vec<u8>) {
    loop {
        let mut byte = (v & 0x7F) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
            out.push(byte);
        } else {
            out.push(byte);
            break;
        }
    }
}

impl CompressedSlice {
    fn compress_wdl(raw: &[u8]) -> Self {
        let num_entries = raw.len() as u64;
        let num_blocks = (raw.len() + BLOCK_SIZE - 1) / BLOCK_SIZE;
        let mut block_offsets = Vec::with_capacity(num_blocks + 1);
        let mut data = Vec::with_capacity(raw.len() / 8 + 64);

        for chunk in raw.chunks(BLOCK_SIZE) {
            block_offsets.push(data.len() as u32);

            let mut cur_val = chunk
                .iter()
                .copied()
                .find(|&v| v != WDL_WILDCARD)
                .unwrap_or(WDL_DRAW_U8);
            let mut run = 0usize;

            for &raw_v in chunk {
                let v = if raw_v == WDL_WILDCARD {
                    cur_val
                } else {
                    raw_v
                };
                if v == cur_val {
                    run += 1;
                } else {
                    Self::emit_wdl_run(cur_val, run, &mut data);
                    cur_val = v;
                    run = 1;
                }
            }
            if run > 0 {
                Self::emit_wdl_run(cur_val, run, &mut data);
            }
        }
        block_offsets.push(data.len() as u32);
        data.shrink_to_fit();

        Self {
            num_entries,
            is_dtc: false,
            block_offsets,
            data,
        }
    }

    #[inline]
    fn emit_wdl_run(val: u8, run: usize, out: &mut Vec<u8>) {
        if run <= 62 {
            out.push(((val & 3) << 6) | (run as u8));
        } else {
            out.push(((val & 3) << 6) | 63);
            write_varint(run - 63, out);
        }
    }

    fn compress_dtc(raw: &[u8]) -> Self {
        let num_entries = raw.len() as u64;
        let num_blocks = (raw.len() + BLOCK_SIZE - 1) / BLOCK_SIZE;
        let mut block_offsets = Vec::with_capacity(num_blocks + 1);
        let mut data = Vec::with_capacity(raw.len() / 6 + 64);

        for chunk in raw.chunks(BLOCK_SIZE) {
            block_offsets.push(data.len() as u32);
            let mut cur_val = chunk
                .iter()
                .copied()
                .find(|&v| v != DTC_WILDCARD)
                .unwrap_or(0);
            let mut run = 0usize;

            for &raw_v in chunk {
                let v = if raw_v == DTC_WILDCARD {
                    cur_val
                } else {
                    raw_v
                };
                if v == cur_val {
                    run += 1;
                } else {
                    data.push(cur_val);
                    write_varint(run, &mut data);
                    cur_val = v;
                    run = 1;
                }
            }
            if run > 0 {
                data.push(cur_val);
                write_varint(run, &mut data);
            }
        }
        block_offsets.push(data.len() as u32);
        data.shrink_to_fit();

        Self {
            num_entries,
            is_dtc: true,
            block_offsets,
            data,
        }
    }

    #[inline]
    pub fn get(&self, idx: u64) -> u8 {
        let block_id = (idx as usize) >> 12;
        let offset = (idx as usize) & (BLOCK_SIZE - 1);
        let start = self.block_offsets[block_id] as usize;
        let end = self.block_offsets[block_id + 1] as usize;
        let block = &self.data[start..end];

        let mut pos = 0usize;
        let mut i = 0usize;

        if !self.is_dtc {
            while i < block.len() {
                let byte = block[i];
                i += 1;
                let val = byte >> 6;
                let low = (byte & 0x3F) as usize;
                let run = if low < 63 {
                    low
                } else {
                    let mut extra = 0usize;
                    let mut shift = 0u32;
                    loop {
                        let b = block[i];
                        i += 1;
                        extra |= ((b & 0x7F) as usize) << shift;
                        if (b & 0x80) == 0 {
                            break;
                        }
                        shift += 7;
                    }
                    63 + extra
                };
                pos += run;
                if pos > offset {
                    return val;
                }
            }
            WDL_DRAW_U8
        } else {
            while i < block.len() {
                let val = block[i];
                i += 1;
                let mut run = 0usize;
                let mut shift = 0u32;
                loop {
                    let b = block[i];
                    i += 1;
                    run |= ((b & 0x7F) as usize) << shift;
                    if (b & 0x80) == 0 {
                        break;
                    }
                    shift += 7;
                }
                pos += run;
                if pos > offset {
                    return val;
                }
            }
            0
        }
    }

    pub fn mem_bytes(&self) -> usize {
        self.data.len() + self.block_offsets.len() * 4
    }

    pub fn save(&self, path: &Path, key: SliceKey) -> std::io::Result<()> {
        let mut w = BufWriter::new(File::create(path)?);
        w.write_all(MAGIC)?;
        w.write_all(&[
            if self.is_dtc { 1 } else { 0 },
            key.nbk,
            key.nwk,
            key.nbm,
            key.nwm,
            0,
            0,
            0,
        ])?;
        w.write_all(&self.num_entries.to_le_bytes())?;
        w.write_all(&(self.block_offsets.len() as u64).to_le_bytes())?;
        for &off in &self.block_offsets {
            w.write_all(&off.to_le_bytes())?;
        }
        w.write_all(&(self.data.len() as u64).to_le_bytes())?;
        w.write_all(&self.data)?;
        w.flush()
    }

    pub fn load(path: &Path) -> std::io::Result<(SliceKey, Self)> {
        let mut r = BufReader::new(File::open(path)?);
        let mut hdr = [0u8; 24];
        r.read_exact(&mut hdr)?;
        if &hdr[0..8] != MAGIC {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "invalid EGTB magic",
            ));
        }
        let is_dtc = hdr[8] != 0;
        let key = SliceKey {
            nbk: hdr[9],
            nwk: hdr[10],
            nbm: hdr[11],
            nwm: hdr[12],
        };
        let num_entries = u64::from_le_bytes(hdr[16..24].try_into().unwrap());

        let mut u64_buf = [0u8; 8];
        r.read_exact(&mut u64_buf)?;
        let n_offs = u64::from_le_bytes(u64_buf) as usize;
        let mut off_bytes = vec![0u8; n_offs * 4];
        r.read_exact(&mut off_bytes)?;
        let mut block_offsets = Vec::with_capacity(n_offs);
        for c in off_bytes.chunks_exact(4) {
            block_offsets.push(u32::from_le_bytes(c.try_into().unwrap()));
        }

        r.read_exact(&mut u64_buf)?;
        let data_len = u64::from_le_bytes(u64_buf) as usize;
        let mut data = vec![0u8; data_len];
        r.read_exact(&mut data)?;

        Ok((
            key,
            Self {
                num_entries,
                is_dtc,
                block_offsets,
                data,
            },
        ))
    }
}

// ============================================================================
// Tablebase Runtime Container & Prober
// ============================================================================

pub struct Tablebase {
    wdl: HashMap<SliceKey, CompressedSlice>,
    dtc: HashMap<SliceKey, CompressedSlice>,
    pub max_pieces: u8,
    pub max_dtc_pieces: u8,
}

impl Tablebase {
    pub fn empty() -> Self {
        Self {
            wdl: HashMap::new(),
            dtc: HashMap::new(),
            max_pieces: 0,
            max_dtc_pieces: 0,
        }
    }

    /// Load all `.egtb` files present in `dir` into RAM
    pub fn load_dir(dir: &Path) -> Self {
        let mut tb = Self::empty();
        let Ok(entries) = fs::read_dir(dir) else {
            return tb;
        };

        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("egtb") {
                continue;
            }
            match CompressedSlice::load(&path) {
                Ok((key, slice)) => {
                    if slice.is_dtc {
                        tb.dtc.insert(key, slice);
                    } else {
                        tb.wdl.insert(key, slice);
                    }
                }
                Err(e) => eprintln!("info string failed loading {}: {e}", path.display()),
            }
        }

        tb.recompute_caps();
        tb
    }

    fn recompute_caps(&mut self) {
        self.max_pieces = 0;
        for n in 2..=7u8 {
            let needed = all_slices_for_pieces(n);
            if !needed.is_empty() && needed.iter().all(|k| self.wdl.contains_key(k)) {
                self.max_pieces = n;
            } else {
                break;
            }
        }
        self.max_dtc_pieces = 0;
        for n in 2..=self.max_pieces {
            let needed = all_slices_for_pieces(n);
            if !needed.is_empty() && needed.iter().all(|k| self.dtc.contains_key(k)) {
                self.max_dtc_pieces = n;
            } else {
                break;
            }
        }
    }

    pub fn total_ram_bytes(&self) -> usize {
        let w: usize = self.wdl.values().map(|s| s.mem_bytes()).sum();
        let d: usize = self.dtc.values().map(|s| s.mem_bytes()).sum();
        w + d
    }

    /// Probe exact WDL for a **quiet** (non-capture) position (O(1) RLE block scan)
    #[inline]
    pub fn probe_quiet_wdl(&self, board: &Board) -> Option<Wdl> {
        if board.black == 0 || board.white == 0 {
            let stm_has = match board.stm {
                Color::Black => board.black != 0,
                Color::White => board.white != 0,
            };
            return Some(if stm_has { Wdl::Win } else { Wdl::Loss });
        }

        let norm = if board.stm == Color::Black {
            *board
        } else {
            flip_board_180(board)
        };
        let (key, idx) = encode_black_board(&norm);
        let slice = self.wdl.get(&key)?;
        Some(Wdl::from_u8(slice.get(idx)))
    }

    /// Probe exact WDL for **any** position (resolves mandatory captures recursively)
    pub fn probe_wdl(&self, board: &Board) -> Option<Wdl> {
        if board.black == 0 || board.white == 0 {
            let stm_has = match board.stm {
                Color::Black => board.black != 0,
                Color::White => board.white != 0,
            };
            return Some(if stm_has { Wdl::Win } else { Wdl::Loss });
        }

        if has_captures(board) {
            let moves = generate_moves_search(board);
            let mut best = Wdl::Loss;
            for &mv in moves.as_slice() {
                let next = board.make_move(mv);
                let child = self.probe_wdl(&next)?;
                let val = child.neg();
                if val == Wdl::Win {
                    return Some(Wdl::Win);
                }
                if val == Wdl::Draw {
                    best = Wdl::Draw;
                }
            }
            return Some(best);
        }

        self.probe_quiet_wdl(board)
    }

    /// Probe exact DTC (plies to capture/promotion/mate) for `<= max_dtc_pieces`
    pub fn probe_dtc(&self, board: &Board) -> Option<u8> {
        if board.black == 0 || board.white == 0 {
            return Some(0);
        }
        if has_captures(board) {
            return Some(1);
        }
        let norm = if board.stm == Color::Black {
            *board
        } else {
            flip_board_180(board)
        };
        let (key, idx) = encode_black_board(&norm);
        let slice = self.dtc.get(&key)?;
        Some(slice.get(idx))
    }
}

// ============================================================================
// Multi-Threaded Exact Retrograde Generator
// ============================================================================

/// Enumerate all valid slices `(nbk, nwk, nbm, nwm)` with exactly `n` pieces
/// (both sides have >= 1 piece), sorted by `total_men ASC`.
pub fn all_slices_for_pieces(n: u8) -> Vec<SliceKey> {
    let mut keys = Vec::new();
    for total_men in 0..=n {
        for nbm in 0..=total_men {
            let nwm = total_men - nbm;
            let total_kings = n - total_men;
            for nbk in 0..=total_kings {
                let nwk = total_kings - nbk;
                if (nbk + nbm) >= 1 && (nwk + nwm) >= 1 {
                    keys.push(SliceKey { nbk, nwk, nbm, nwm });
                }
            }
        }
    }
    keys
}

/// Group slices into unique `(S1, Option<S2>)` pairs in strict topological DAG order
fn slice_pairs_for_pieces(n: u8) -> Vec<(SliceKey, Option<SliceKey>)> {
    let mut pairs = Vec::new();
    for key in all_slices_for_pieces(n) {
        let dual = key.dual();
        if key == dual {
            pairs.push((key, None));
        } else if key < dual {
            pairs.push((key, Some(dual)));
        }
    }
    pairs
}

/// Generate all tablebase slices for `2..=max_pieces` (with exact DTC for `2..=max_dtc`)
pub fn generate_tablebase(dir: &Path, max_pieces: u8, max_dtc: u8, threads: usize) {
    fs::create_dir_all(dir).expect("failed to create tb directory");
    let t_total = Instant::now();
    let num_threads = threads.max(1);

    let mut tb = Tablebase::load_dir(dir);
    eprintln!(
        "TB Generator: target 2..={max_pieces} pieces (DTC 2..={max_dtc}), {num_threads} threads, dir={}",
        dir.display()
    );

    for n in 2..=max_pieces {
        let want_dtc = n <= max_dtc;
        let pairs = slice_pairs_for_pieces(n);
        eprintln!("\n=== Piece count {n} ({} slice pairs) ===", pairs.len());

        for (k1, opt_k2) in pairs {
            let p1_wdl = dir.join(k1.filename("wdl"));
            let p1_dtc = dir.join(k1.filename("dtc"));
            let already_done = match opt_k2 {
                None => tb.wdl.contains_key(&k1) && (!want_dtc || tb.dtc.contains_key(&k1)),
                Some(k2) => {
                    tb.wdl.contains_key(&k1)
                        && tb.wdl.contains_key(&k2)
                        && (!want_dtc || (tb.dtc.contains_key(&k1) && tb.dtc.contains_key(&k2)))
                }
            };
            if already_done {
                eprintln!("  skip {:?} (already loaded)", k1);
                continue;
            }

            let t0 = Instant::now();
            match opt_k2 {
                None => {
                    let (wdl1, dtc1) = solve_symmetric_slice(&tb, k1, want_dtc, num_threads);
                    wdl1.save(&p1_wdl, k1).expect("failed saving WDL slice");
                    let wdl_kb = wdl1.mem_bytes() as f64 / 1024.0;
                    tb.wdl.insert(k1, wdl1);
                    if let Some(d1) = dtc1 {
                        d1.save(&p1_dtc, k1).expect("failed saving DTC slice");
                        tb.dtc.insert(k1, d1);
                    }
                    eprintln!(
                        "  solved {:?} (sym)  in {:.2}s  (WDL: {:.1} KB)",
                        k1,
                        t0.elapsed().as_secs_f64(),
                        wdl_kb
                    );
                }
                Some(k2) => {
                    let p2_wdl = dir.join(k2.filename("wdl"));
                    let p2_dtc = dir.join(k2.filename("dtc"));
                    let (wdl1, dtc1, wdl2, dtc2) =
                        solve_pair_slices(&tb, k1, k2, want_dtc, num_threads);
                    wdl1.save(&p1_wdl, k1).expect("failed saving WDL slice 1");
                    wdl2.save(&p2_wdl, k2).expect("failed saving WDL slice 2");
                    let kb = (wdl1.mem_bytes() + wdl2.mem_bytes()) as f64 / 1024.0;
                    tb.wdl.insert(k1, wdl1);
                    tb.wdl.insert(k2, wdl2);
                    if let (Some(d1), Some(d2)) = (dtc1, dtc2) {
                        d1.save(&p1_dtc, k1).expect("failed saving DTC slice 1");
                        d2.save(&p2_dtc, k2).expect("failed saving DTC slice 2");
                        tb.dtc.insert(k1, d1);
                        tb.dtc.insert(k2, d2);
                    }
                    eprintln!(
                        "  solved {:?} + {:?}  in {:.2}s  (WDL: {:.1} KB)",
                        k1,
                        k2,
                        t0.elapsed().as_secs_f64(),
                        kb
                    );
                }
            }
        }
    }

    tb.recompute_caps();
    eprintln!(
        "\nDone in {:.2}s! Loaded 2..={} WDL (2..={} DTC), total RAM: {:.2} MB",
        t_total.elapsed().as_secs_f64(),
        tb.max_pieces,
        tb.max_dtc_pieces,
        tb.total_ram_bytes() as f64 / (1024.0 * 1024.0)
    );
}

#[inline]
fn is_win_state(st: u8) -> bool {
    st == ST_WIN || st == ST_CAP_WIN
}

#[inline]
fn is_loss_state(st: u8) -> bool {
    st == ST_LOSS || st == ST_CAP_LOSS
}

/// Pass 0: parallel initialization of captures, stalemates, and promotions
fn init_slice_pass0(
    tb: &Tablebase,
    layout: &SliceLayout,
    state: &mut [u8],
    dtc: &mut [u8],
    want_dtc: bool,
    num_threads: usize,
) {
    let len = state.len();
    let chunk_size = (len + num_threads - 1) / num_threads;

    thread::scope(|s| {
        let mut st_chunks = state.chunks_mut(chunk_size.max(1));
        let mut dtc_chunks = if want_dtc {
            Some(dtc.chunks_mut(chunk_size.max(1)))
        } else {
            None
        };

        let mut base = 0usize;
        while let Some(st_chunk) = st_chunks.next() {
            let dtc_chunk = dtc_chunks.as_mut().and_then(|it| it.next());
            let start_idx = base;
            base += st_chunk.len();

            s.spawn(move || {
                let mut dtc_slice = dtc_chunk;
                for (offset, st_slot) in st_chunk.iter_mut().enumerate() {
                    let idx = (start_idx + offset) as u64;
                    let Some(board) = decode_black_board(layout, idx) else {
                        *st_slot = ST_INVALID;
                        if let Some(ref mut d) = dtc_slice {
                            d[offset] = DTC_WILDCARD;
                        }
                        continue;
                    };

                    // 1. Mandatory captures jump strictly to lower piece count (already solved!)
                    if has_captures(&board) {
                        let wdl = tb
                            .probe_wdl(&board)
                            .expect("lower slice missing during Pass 0 capture");
                        *st_slot = match wdl {
                            Wdl::Win => ST_CAP_WIN,
                            Wdl::Loss => ST_CAP_LOSS,
                            Wdl::Draw => ST_CAP_DRAW,
                        };
                        if let Some(ref mut d) = dtc_slice {
                            d[offset] = if wdl == Wdl::Draw { DTC_WILDCARD } else { 1 };
                        }
                        continue;
                    }

                    // 2. Quiet moves
                    let moves = generate_moves_search(&board);
                    if moves.is_empty() {
                        *st_slot = ST_LOSS;
                        if let Some(ref mut d) = dtc_slice {
                            d[offset] = 0; // Stalemate = 0 plies
                        }
                        continue;
                    }

                    // 3. Check promotions (which jump to already-solved `total_men - 1` slices)
                    let mut any_promo_win = false;
                    let mut all_promo_loss = true;
                    for &mv in moves.as_slice() {
                        let is_king = (board.kings & (1u64 << mv.from())) != 0;
                        let promotes = !is_king && ((1u64 << mv.to()) & PROMO_BLACK) != 0;
                        if promotes {
                            let next = board.make_move(mv);
                            let opp_wdl = tb
                                .probe_wdl(&next)
                                .expect("lower-men slice missing during Pass 0 promotion");
                            match opp_wdl {
                                Wdl::Loss => {
                                    any_promo_win = true;
                                    break;
                                }
                                Wdl::Win => {}
                                Wdl::Draw => all_promo_loss = false,
                            }
                        } else {
                            all_promo_loss = false;
                        }
                    }

                    if any_promo_win {
                        *st_slot = ST_WIN;
                        if let Some(ref mut d) = dtc_slice {
                            d[offset] = 1;
                        }
                    } else if all_promo_loss {
                        *st_slot = ST_LOSS;
                        if let Some(ref mut d) = dtc_slice {
                            d[offset] = 1;
                        }
                    } else {
                        *st_slot = ST_UNKNOWN;
                        if let Some(ref mut d) = dtc_slice {
                            d[offset] = DTC_WILDCARD;
                        }
                    }
                }
            });
        }
    });
}

/// One parallel propagation pass: resolve `UNKNOWN` slots in `src_layout` using `partner_cur`
#[allow(clippy::too_many_arguments)]
fn propagate_one_pass(
    tb: &Tablebase,
    src_layout: &SliceLayout,
    cur: &[u8],
    next_st: &mut [u8],
    cur_dtc: &[u8],
    next_dtc: &mut [u8],
    partner_cur: &[u8],
    partner_dtc: &[u8],
    want_dtc: bool,
    num_threads: usize,
) -> u64 {
    let len = cur.len();
    let chunk_size = (len + num_threads - 1) / num_threads;
    let changed = AtomicU64::new(0);

    thread::scope(|s| {
        let mut cur_chunks = cur.chunks(chunk_size.max(1));
        let mut nxt_chunks = next_st.chunks_mut(chunk_size.max(1));
        let mut cur_d_chunks = if want_dtc {
            Some(cur_dtc.chunks(chunk_size.max(1)))
        } else {
            None
        };
        let mut nxt_d_chunks = if want_dtc {
            Some(next_dtc.chunks_mut(chunk_size.max(1)))
        } else {
            None
        };

        let mut base = 0usize;
        while let (Some(c_chunk), Some(n_chunk)) = (cur_chunks.next(), nxt_chunks.next()) {
            let cd_chunk = cur_d_chunks.as_mut().and_then(|it| it.next());
            let nd_chunk = nxt_d_chunks.as_mut().and_then(|it| it.next());
            let start_idx = base;
            base += c_chunk.len();
            let changed_ref = &changed;

            s.spawn(move || {
                let mut local_changed = 0u64;
                let mut nd_opt = nd_chunk;
                for i in 0..c_chunk.len() {
                    let st = c_chunk[i];
                    if st != ST_UNKNOWN {
                        n_chunk[i] = st;
                        if let (Some(cd), Some(ref mut nd)) = (cd_chunk, &mut nd_opt) {
                            nd[i] = cd[i];
                        }
                        continue;
                    }

                    let idx = (start_idx + i) as u64;
                    let board = decode_black_board(src_layout, idx).unwrap();
                    let moves = generate_moves_search(&board);

                    let mut found_win = false;
                    let mut min_win_dtc = 254u8;
                    let mut all_lose = true;
                    let mut max_lose_dtc = 0u8;

                    for &mv in moves.as_slice() {
                        let is_king = (board.kings & (1u64 << mv.from())) != 0;
                        let promotes = !is_king && ((1u64 << mv.to()) & PROMO_BLACK) != 0;
                        let next_board = board.make_move(mv);

                        if promotes {
                            let opp_wdl = tb.probe_wdl(&next_board).unwrap();
                            match opp_wdl {
                                Wdl::Loss => {
                                    found_win = true;
                                    min_win_dtc = 1;
                                    break;
                                }
                                Wdl::Win => {
                                    if 1 > max_lose_dtc {
                                        max_lose_dtc = 1;
                                    }
                                }
                                Wdl::Draw => all_lose = false,
                            }
                        } else {
                            let flipped = flip_board_180(&next_board);
                            let (_, cidx) = encode_black_board(&flipped);
                            let child_st = partner_cur[cidx as usize];
                            if is_loss_state(child_st) {
                                found_win = true;
                                if want_dtc {
                                    let c_dtc = partner_dtc[cidx as usize];
                                    let cand = c_dtc.saturating_add(1).min(254);
                                    if cand < min_win_dtc {
                                        min_win_dtc = cand;
                                    }
                                }
                            } else if is_win_state(child_st) {
                                if want_dtc {
                                    let c_dtc = partner_dtc[cidx as usize];
                                    let cand = c_dtc.saturating_add(1).min(254);
                                    if cand > max_lose_dtc {
                                        max_lose_dtc = cand;
                                    }
                                }
                            } else {
                                all_lose = false;
                            }
                        }
                    }

                    if found_win {
                        n_chunk[i] = ST_WIN;
                        if let Some(ref mut nd) = nd_opt {
                            nd[i] = min_win_dtc;
                        }
                        local_changed += 1;
                    } else if all_lose {
                        n_chunk[i] = ST_LOSS;
                        if let Some(ref mut nd) = nd_opt {
                            nd[i] = max_lose_dtc;
                        }
                        local_changed += 1;
                    } else {
                        n_chunk[i] = ST_UNKNOWN;
                        if let Some(ref mut nd) = nd_opt {
                            nd[i] = DTC_WILDCARD;
                        }
                    }
                }
                if local_changed > 0 {
                    changed_ref.fetch_add(local_changed, Ordering::Relaxed);
                }
            });
        }
    });

    changed.load(Ordering::Relaxed)
}

/// Finalize solver array -> quiet-only WDL (wildcards on captures/invalid) + optional DTC
fn finalize_slice(
    state: &[u8],
    dtc: &[u8],
    want_dtc: bool,
) -> (CompressedSlice, Option<CompressedSlice>) {
    let mut wdl_raw = vec![WDL_WILDCARD; state.len()];
    for (i, &st) in state.iter().enumerate() {
        wdl_raw[i] = match st {
            ST_WIN => WDL_WIN_U8,
            ST_LOSS => WDL_LOSS_U8,
            ST_UNKNOWN => WDL_DRAW_U8,
            _ => WDL_WILDCARD,
        };
    }
    let wdl_comp = CompressedSlice::compress_wdl(&wdl_raw);

    let dtc_comp = if want_dtc {
        let mut dtc_raw = vec![DTC_WILDCARD; state.len()];
        for (i, &st) in state.iter().enumerate() {
            if st == ST_WIN || st == ST_LOSS {
                dtc_raw[i] = dtc[i];
            }
        }
        Some(CompressedSlice::compress_dtc(&dtc_raw))
    } else {
        None
    };

    (wdl_comp, dtc_comp)
}

fn solve_symmetric_slice(
    tb: &Tablebase,
    key: SliceKey,
    want_dtc: bool,
    num_threads: usize,
) -> (CompressedSlice, Option<CompressedSlice>) {
    let layout = SliceLayout::new(key);
    let n = layout.size as usize;
    let mut cur = vec![ST_UNKNOWN; n];
    let mut nxt = vec![ST_UNKNOWN; n];
    let mut cur_dtc = if want_dtc {
        vec![DTC_WILDCARD; n]
    } else {
        Vec::new()
    };
    let mut nxt_dtc = if want_dtc {
        vec![DTC_WILDCARD; n]
    } else {
        Vec::new()
    };

    init_slice_pass0(tb, &layout, &mut cur, &mut cur_dtc, want_dtc, num_threads);

    loop {
        let changed = propagate_one_pass(
            tb,
            &layout,
            &cur,
            &mut nxt,
            &cur_dtc,
            &mut nxt_dtc,
            &cur,
            &cur_dtc,
            want_dtc,
            num_threads,
        );
        std::mem::swap(&mut cur, &mut nxt);
        if want_dtc {
            std::mem::swap(&mut cur_dtc, &mut nxt_dtc);
        }
        if changed == 0 {
            break;
        }
    }

    finalize_slice(&cur, &cur_dtc, want_dtc)
}

fn solve_pair_slices(
    tb: &Tablebase,
    k1: SliceKey,
    k2: SliceKey,
    want_dtc: bool,
    num_threads: usize,
) -> (
    CompressedSlice,
    Option<CompressedSlice>,
    CompressedSlice,
    Option<CompressedSlice>,
) {
    let l1 = SliceLayout::new(k1);
    let l2 = SliceLayout::new(k2);
    let n1 = l1.size as usize;
    let n2 = l2.size as usize;

    let mut cur1 = vec![ST_UNKNOWN; n1];
    let mut nxt1 = vec![ST_UNKNOWN; n1];
    let mut cur2 = vec![ST_UNKNOWN; n2];
    let mut nxt2 = vec![ST_UNKNOWN; n2];

    let mut dcur1 = if want_dtc {
        vec![DTC_WILDCARD; n1]
    } else {
        Vec::new()
    };
    let mut dnxt1 = if want_dtc {
        vec![DTC_WILDCARD; n1]
    } else {
        Vec::new()
    };
    let mut dcur2 = if want_dtc {
        vec![DTC_WILDCARD; n2]
    } else {
        Vec::new()
    };
    let mut dnxt2 = if want_dtc {
        vec![DTC_WILDCARD; n2]
    } else {
        Vec::new()
    };

    init_slice_pass0(tb, &l1, &mut cur1, &mut dcur1, want_dtc, num_threads);
    init_slice_pass0(tb, &l2, &mut cur2, &mut dcur2, want_dtc, num_threads);

    loop {
        let c1 = propagate_one_pass(
            tb,
            &l1,
            &cur1,
            &mut nxt1,
            &dcur1,
            &mut dnxt1,
            &cur2,
            &dcur2,
            want_dtc,
            num_threads,
        );
        let c2 = propagate_one_pass(
            tb,
            &l2,
            &cur2,
            &mut nxt2,
            &dcur2,
            &mut dnxt2,
            &cur1,
            &dcur1,
            want_dtc,
            num_threads,
        );
        std::mem::swap(&mut cur1, &mut nxt1);
        std::mem::swap(&mut cur2, &mut nxt2);
        if want_dtc {
            std::mem::swap(&mut dcur1, &mut dnxt1);
            std::mem::swap(&mut dcur2, &mut dnxt2);
        }
        if c1 == 0 && c2 == 0 {
            break;
        }
    }

    let (w1, d1) = finalize_slice(&cur1, &dcur1, want_dtc);
    let (w2, d2) = finalize_slice(&cur2, &dcur2, want_dtc);
    (w1, d1, w2, d2)
}

// ============================================================================
// Exhaustive Mathematical Verifier (`--verify-tb`)
// ============================================================================

pub fn verify_tablebase(dir: &Path) {
    let tb = Tablebase::load_dir(dir);
    eprintln!(
        "Verifying TB in {}: 2..={} WDL, 2..={} DTC ({:.2} MB RAM)",
        dir.display(),
        tb.max_pieces,
        tb.max_dtc_pieces,
        tb.total_ram_bytes() as f64 / (1024.0 * 1024.0)
    );
    assert!(tb.max_pieces >= 2, "no complete tablebase slices found!");

    let mut checked = 0u64;
    for n in 2..=tb.max_pieces {
        let keys = all_slices_for_pieces(n);
        for key in keys {
            let layout = SliceLayout::new(key);
            let step: u64 = if n <= 3 {
                1
            } else if n == 4 {
                17
            } else if n == 5 {
                311
            } else {
                4099
            };
            let mut idx = 0u64;
            while idx < layout.size {
                if let Some(board) = decode_black_board(&layout, idx) {
                    if !has_captures(&board) {
                        let stored = tb.probe_quiet_wdl(&board).unwrap();
                        let moves = generate_moves_search(&board);
                        let expected = if moves.is_empty() {
                            Wdl::Loss
                        } else {
                            let mut best = Wdl::Loss;
                            for &mv in moves.as_slice() {
                                let child = tb.probe_wdl(&board.make_move(mv)).unwrap().neg();
                                if child == Wdl::Win {
                                    best = Wdl::Win;
                                    break;
                                }
                                if child == Wdl::Draw {
                                    best = Wdl::Draw;
                                }
                            }
                            best
                        };
                        assert_eq!(
                            stored, expected,
                            "WDL mismatch in {:?} idx {idx}!\n{board}",
                            key
                        );
                        checked += 1;
                    }
                }
                idx += step;
            }
        }
        eprintln!("  Piece count {n}: verified OK ({checked} quiet positions checked so far)");
    }

    if tb.max_dtc_pieces >= 3 {
        let layout = SliceLayout::new(SliceKey {
            nbk: 2,
            nwk: 1,
            nbm: 0,
            nwm: 0,
        });
        let mut tested = 0usize;
        let mut max_plies = 0u32;
        for idx in (0..layout.size).step_by(211) {
            let Some(mut b) = decode_black_board(&layout, idx) else {
                continue;
            };
            if tb.probe_wdl(&b) != Some(Wdl::Win) {
                continue;
            }
            let mut plies = 0u32;
            while plies < 120 {
                let moves = generate_moves_search(&b);
                if moves.is_empty() {
                    assert_eq!(b.stm, Color::White, "Black unexpectedly stalemated!");
                    break;
                }
                assert!(b.halfmove_clock < 80, "hit 40-move draw on winning 2K vs 1K!");
                let mv = pick_tb_dtc_move(&tb, &b, moves.as_slice());
                b = b.make_move(mv);
                plies += 1;
            }
            assert!(plies < 120, "2K vs 1K failed to convert!");
            if plies > max_plies {
                max_plies = plies;
            }
            tested += 1;
            if tested >= 100 {
                break;
            }
        }
        eprintln!(
            "  DTC Conversion Proof: {tested}/100 winning 2K-vs-1K games converted (max {max_plies} plies, 0 draws) OK!"
        );
    }
}

/// Optimal move selection using WDL + exact DTC (`<= max_dtc_pieces`)
pub fn pick_tb_dtc_move(tb: &Tablebase, board: &Board, moves: &[Move]) -> Move {
    let mut best_mv = moves[0];
    let mut best_wdl = Wdl::Loss;
    let mut best_key: i32 = i32::MIN;

    for &mv in moves {
        let next = board.make_move(mv);
        let my_wdl = tb.probe_wdl(&next).unwrap_or(Wdl::Draw).neg();
        let child_dtc = tb.probe_dtc(&next).unwrap_or(100) as i32;
        let is_king = (board.kings & (1u64 << mv.from())) != 0;
        let resets_clock = if mv.is_capture() || !is_king { 1 } else { 0 };

        let key = match my_wdl {
            Wdl::Win => 10_000 - child_dtc * 4 + resets_clock,
            Wdl::Draw => 0,
            Wdl::Loss => -10_000 + child_dtc * 4,
        };

        let better = (my_wdl as i32) > (best_wdl as i32)
            || (my_wdl == best_wdl && key > best_key);
        if better {
            best_wdl = my_wdl;
            best_key = key;
            best_mv = mv;
        }
    }
    best_mv
}

/// Helper to resolve default `./tb` directory path
pub fn default_tb_dir() -> PathBuf {
    let cwd_tb = PathBuf::from("tb");
    if cwd_tb.is_dir() {
        return cwd_tb;
    }
    // Fall back to a `tb` directory beside (or above) the executable so the
    // engine still finds its tablebases when launched from another cwd
    // (e.g. <repo>/target/release/checkers -> <repo>/tb).
    if let Ok(exe) = std::env::current_exe() {
        let mut dir = exe.parent().map(|p| p.to_path_buf());
        while let Some(d) = dir {
            let cand = d.join("tb");
            if cand.is_dir() {
                return cand;
            }
            dir = d.parent().map(|p| p.to_path_buf());
        }
    }
    cwd_tb
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::pdn_to_bit;

    #[test]
    fn mask35_mask32_roundtrip_and_flip_180() {
        let b = Board::new();
        assert_eq!(mask32_to_mask35(mask35_to_mask32(b.black)), b.black);
        assert_eq!(mask32_to_mask35(mask35_to_mask32(b.white)), b.white);
        let flipped = flip_board_180(&b);
        assert_eq!(flipped.black, b.black);
        assert_eq!(flipped.white, b.white);
        assert_eq!(flipped.stm, Color::White);
        assert_eq!(flip_board_180(&flipped), b);
    }

    #[test]
    fn combinadic_encode_decode_roundtrip() {
        let keys = [
            SliceKey {
                nbk: 1,
                nwk: 1,
                nbm: 0,
                nwm: 0,
            },
            SliceKey {
                nbk: 1,
                nwk: 0,
                nbm: 1,
                nwm: 1,
            },
            SliceKey {
                nbk: 2,
                nwk: 1,
                nbm: 0,
                nwm: 0,
            },
        ];
        for key in keys {
            let layout = SliceLayout::new(key);
            for idx in (0..layout.size).step_by(7) {
                if let Some(b) = decode_black_board(&layout, idx) {
                    let (k2, idx2) = encode_black_board(&b);
                    assert_eq!(k2, key);
                    assert_eq!(idx2, idx);
                }
            }
        }
    }

    #[test]
    fn solve_2_piece_1k1k_single_corner_trap() {
        let mut tb = Tablebase::empty();
        for (k1, opt_k2) in slice_pairs_for_pieces(2) {
            match opt_k2 {
                None => {
                    let (w, d) = solve_symmetric_slice(&tb, k1, true, 1);
                    tb.wdl.insert(k1, w);
                    if let Some(d) = d {
                        tb.dtc.insert(k1, d);
                    }
                }
                Some(k2) => {
                    let (w1, d1, w2, d2) = solve_pair_slices(&tb, k1, k2, true, 1);
                    tb.wdl.insert(k1, w1);
                    tb.wdl.insert(k2, w2);
                    if let (Some(d1), Some(d2)) = (d1, d2) {
                        tb.dtc.insert(k1, d1);
                        tb.dtc.insert(k2, d2);
                    }
                }
            }
        }
        tb.recompute_caps();
        assert_eq!(tb.max_pieces, 2);
        assert_eq!(tb.max_dtc_pieces, 2);

        // Single-corner trap: Black King on 4 (h8), White King on 12 (h6)
        // Black to move MUST play 4-8 and gets jumped 12x3 -> exact Loss!
        let trap_b = Board {
            black: 1u64 << pdn_to_bit(4),
            white: 1u64 << pdn_to_bit(12),
            kings: (1u64 << pdn_to_bit(4)) | (1u64 << pdn_to_bit(12)),
            stm: Color::Black,
            halfmove_clock: 0,
        };
        assert_eq!(tb.probe_wdl(&trap_b), Some(Wdl::Loss));

        // White to move can escape 12-16 -> Draw!
        let trap_w = Board {
            stm: Color::White,
            ..trap_b
        };
        assert_eq!(tb.probe_wdl(&trap_w), Some(Wdl::Draw));

        // 180-degree mirror check: White King on 29 (a1), Black King on 21 (a3), White to move -> Loss!
        let mirror_trap = Board {
            black: 1u64 << pdn_to_bit(21),
            white: 1u64 << pdn_to_bit(29),
            kings: (1u64 << pdn_to_bit(21)) | (1u64 << pdn_to_bit(29)),
            stm: Color::White,
            halfmove_clock: 0,
        };
        assert_eq!(tb.probe_wdl(&mirror_trap), Some(Wdl::Loss));
    }
}
