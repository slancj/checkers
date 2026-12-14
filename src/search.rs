use std::mem::MaybeUninit;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::board::{Board, Color, PROMO_BLACK, PROMO_WHITE};
use crate::egdb::Egdb;
use crate::hce;
use crate::nnue::{Accumulator, Network};
use crate::movegen::{
    generate_moves_search, has_any_quiet_move, has_captures, move_to_pdn, quiet_move_id, Move,
    MoveList,
};
use crate::tb::{default_tb_dir, pick_tb_dtc_move, Tablebase, Wdl};
use crate::tt::{
    compute_hash, compute_men_hash, next_hash, next_men_hash, TTProbe, TranspositionTable,
    BOUND_EXACT, BOUND_LOWER, BOUND_UPPER, EVAL_NONE,
};

pub const INF: i32 = 30_000;
pub const MATE: i32 = 20_000;
pub const TB_WIN: i32 = 12_000;
pub const MATE_BOUND: i32 = MATE - 200;
pub const TB_BOUND: i32 = TB_WIN - 200;
const ONE_PLY: i32 = 16;
const MAX_PLY: usize = 96;
const MAX_EXTENSIONS: u8 = 16;
const NO_QUIET_ID: usize = 128;

const CORR_MEN_SIZE: usize = 16_384;
const CORR_MAT_SIZE: usize = 4_096;
const CORR_MAX: i32 = 128 * 256;

// 7th-rank bitmasks for advancement extension (PDN 25..=28 / PDN 5..=8)
const RANK_7_BLACK: u64 = (1u64 << 27) | (1u64 << 28) | (1u64 << 29) | (1u64 << 30);
const RANK_7_WHITE: u64 = (1u64 << 4) | (1u64 << 5) | (1u64 << 6) | (1u64 << 7);

/// Fixed-point ln(n) * 256 for compile-time logarithmic LMR table (works on any rustc)
const fn ln_q8(n: u32) -> u32 {
    if n <= 1 {
        return 0;
    }
    let k = 31 - n.leading_zeros();
    let base = 1u32 << k;
    let frac = ((n - base) << 8) >> k; // 0..256
    let poly = (frac * (256 - (frac * 79) / 256)) / 256;
    k * 177 + poly
}

/// Precomputed logarithmic LMR reductions in 1/16th-ply units (`LMR_TABLE[depth][move_idx]`)
const LMR_TABLE: [[i32; 32]; 64] = {
    let mut t = [[0i32; 32]; 64];
    let mut d = 1usize;
    while d < 64 {
        let mut m = 1usize;
        while m < 32 {
            t[d][m] = (8 + (ln_q8(d as u32) * ln_q8(m as u32)) / 10_000) as i32;
            m += 1;
        }
        d += 1;
    }
    t
};

pub struct SearchResult {
    pub best_move: Option<Move>,
    pub score: i32,
    pub depth: u8,
    pub nodes: u64,
    pub pv: Vec<Move>,
}

/// Per-thread persistent move-ordering & correction-history tables (zero per-move alloc)
struct WorkerTables {
    history: [[i16; 128]; 2],
    cont_hist1: Box<[[[i16; 128]; 128]; 2]>, // 1-ply opponent reply continuation history
    cont_hist2: Box<[[[i16; 128]; 128]; 2]>, // 2-ply own follow-up continuation history
    countermoves: [[Move; 128]; 2],
    men_corr: Box<[[i32; CORR_MEN_SIZE]; 2]>, // Static eval correction keyed by men_hash
    mat_corr: Box<[[i32; CORR_MAT_SIZE]; 2]>, // Static eval correction keyed by material signature
}

impl WorkerTables {
    fn new() -> Self {
        Self {
            history: [[0; 128]; 2],
            cont_hist1: Box::new([[[0; 128]; 128]; 2]),
            cont_hist2: Box::new([[[0; 128]; 128]; 2]),
            countermoves: [[Move::NULL; 128]; 2],
            men_corr: Box::new([[0; CORR_MEN_SIZE]; 2]),
            mat_corr: Box::new([[0; CORR_MAT_SIZE]; 2]),
        }
    }

    fn clear(&mut self) {
        self.history = [[0; 128]; 2];
        for c in 0..2 {
            for row in self.cont_hist1[c].iter_mut() {
                row.fill(0);
            }
            for row in self.cont_hist2[c].iter_mut() {
                row.fill(0);
            }
            self.countermoves[c].fill(Move::NULL);
            self.men_corr[c].fill(0);
            self.mat_corr[c].fill(0);
        }
    }

    fn decay(&mut self) {
        for side in &mut self.history {
            for v in side.iter_mut() {
                *v >>= 1;
            }
        }
        for c in 0..2 {
            for row in self.cont_hist1[c].iter_mut() {
                for v in row.iter_mut() {
                    *v >>= 1;
                }
            }
            for row in self.cont_hist2[c].iter_mut() {
                for v in row.iter_mut() {
                    *v >>= 1;
                }
            }
            for v in self.men_corr[c].iter_mut() {
                *v = (*v * 3) / 4;
            }
            for v in self.mat_corr[c].iter_mut() {
                *v = (*v * 3) / 4;
            }
        }
    }
}

pub struct Engine {
    pub tt: TranspositionTable,
    pub tb: Arc<Tablebase>,
    pub egdb: Arc<Egdb>,
    pub net: Option<Arc<Network>>,
    threads: usize,
    workers: Vec<WorkerTables>,
    /// Bitmask of TT generations that ran in TB-draw swindle mode (`tb_cut_draws == false`).
    /// Entries stored in those generations overrode TB draws with HCE scores, so later
    /// normal-TB searches must not trust `<= max_tb` scores from those generations.
    swindle_gens: u64,
}

impl Engine {
    pub fn new(tt_mb: usize) -> Self {
        Self::new_with_threads(tt_mb, 1)
    }

    pub fn new_with_threads(tt_mb: usize, threads: usize) -> Self {
        let tb = Tablebase::load_dir(&default_tb_dir());
        if tb.max_pieces >= 2 {
            eprintln!(
                "info string loaded EGTB 2..={} WDL (2..={} DTC), {:.2} MB RAM",
                tb.max_pieces,
                tb.max_dtc_pieces,
                tb.total_ram_bytes() as f64 / (1024.0 * 1024.0)
            );
        }
        let egdb = if tb.max_pieces >= 6 {
            Egdb::empty()
        } else {
            let db = Egdb::open_dir(Path::new("egdb_data"), 6, 64);
            if db.is_open() {
                eprintln!(
                    "info string loaded Cake EGDB 2..={} WDL (64 MB cache)",
                    db.max_pieces
                );
            }
            db
        };
        let net = Network::load_embedded().map(Arc::from);
        if net.is_some() {
            eprintln!("info string loaded embedded NNUE net");
        }
        Self::new_shared(tt_mb, Arc::new(tb), Arc::new(egdb), net, threads)
    }

    pub fn new_no_tb(tt_mb: usize) -> Self {
        Self::new_with_dbs(tt_mb, Tablebase::empty(), Egdb::empty(), 1)
    }

    pub fn new_with_dbs(tt_mb: usize, tb: Tablebase, egdb: Egdb, threads: usize) -> Self {
        Self::new_shared(tt_mb, Arc::new(tb), Arc::new(egdb), None, threads)
    }

    /// Shared-ownership constructor (one TB/net in RAM shared by datagen workers).
    pub fn new_shared(
        tt_mb: usize,
        tb: Arc<Tablebase>,
        egdb: Arc<Egdb>,
        net: Option<Arc<Network>>,
        threads: usize,
    ) -> Self {
        let threads = threads.clamp(1, 64);
        let workers = (0..threads).map(|_| WorkerTables::new()).collect();
        Self {
            tt: TranspositionTable::new_mb(tt_mb),
            tb,
            egdb,
            net,
            threads,
            workers,
            swindle_gens: 0,
        }
    }

    pub fn set_network(&mut self, net: Option<Arc<Network>>) {
        self.net = net;
    }

    /// Static evaluation with the active evaluator (NNUE if loaded, else Gen-0 HCE).
    #[inline]
    pub fn eval_static(&self, board: &Board) -> i32 {
        if let Some(net) = &self.net {
            net.evaluate_board(board)
        } else {
            hce::evaluate(board)
        }
    }

    pub fn set_threads(&mut self, threads: usize) {
        let threads = threads.clamp(1, 64);
        self.threads = threads;
        self.workers.resize_with(threads, WorkerTables::new);
    }

    #[inline]
    fn max_tb_pieces(&self) -> u8 {
        self.tb.max_pieces.max(self.egdb.max_pieces)
    }

    /// Unified WDL probe across `tb` (2..=max_pieces) and `egdb` (falling back to `tb` on 6->4 captures)
    fn probe_wdl_any(&self, board: &Board) -> Option<Wdl> {
        if board.black == 0 || board.white == 0 {
            let stm_has = match board.stm {
                Color::Black => board.black != 0,
                Color::White => board.white != 0,
            };
            return Some(if stm_has { Wdl::Win } else { Wdl::Loss });
        }
        let pieces = (board.black | board.white).count_ones() as u8;
        if pieces > self.max_tb_pieces() {
            return None;
        }
        if has_captures(board) {
            let moves = generate_moves_search(board);
            let mut best = Wdl::Loss;
            for &mv in moves.as_slice() {
                let next = board.make_move(mv);
                let val = self.probe_wdl_any(&next)?.neg();
                if val == Wdl::Win {
                    return Some(Wdl::Win);
                }
                if val == Wdl::Draw {
                    best = Wdl::Draw;
                }
            }
            return Some(best);
        }
        if pieces <= self.tb.max_pieces {
            self.tb.probe_quiet_wdl(board)
        } else {
            self.egdb.probe_quiet_wdl(board)
        }
    }

    /// Cycle-free 1-ply fallback for 6-piece root children that hit `egdb`'s `has_opp_captures` blind spot
    fn probe_wdl_root_child(&self, board: &Board) -> Option<Wdl> {
        if let Some(w) = self.probe_wdl_any(board) {
            return Some(w);
        }
        if has_captures(board) {
            return None;
        }
        let moves = generate_moves_search(board);
        if moves.is_empty() {
            return Some(Wdl::Loss);
        }
        let mut best = Wdl::Loss;
        for &mv in moves.as_slice() {
            let val = self.probe_wdl_any(&board.make_move(mv))?.neg();
            if val == Wdl::Win {
                return Some(Wdl::Win);
            }
            if val == Wdl::Draw {
                best = Wdl::Draw;
            }
        }
        Some(best)
    }

    pub fn new_game(&mut self) {
        // Full TT clear happens here (no move clock running), never mid-game.
        self.tt.clear_and_reset_generation();
        self.swindle_gens = 0;
        for w in &mut self.workers {
            w.clear();
        }
    }

    pub fn search(
        &mut self,
        board: &Board,
        history_hashes: &[u64],
        movetime_ms: u64,
        emit_info: bool,
        fast_forced: bool,
    ) -> SearchResult {
        self.search_impl(board, history_hashes, movetime_ms, emit_info, fast_forced, u64::MAX)
    }

    /// Fixed-node search for self-play datagen (single-threaded engines, no wall-clock limit).
    pub fn search_fixed_nodes(
        &mut self,
        board: &Board,
        history_hashes: &[u64],
        node_limit: u64,
    ) -> SearchResult {
        self.search_impl(board, history_hashes, 3600_000, false, true, node_limit)
    }

    fn search_impl(
        &mut self,
        board: &Board,
        history_hashes: &[u64],
        movetime_ms: u64,
        emit_info: bool,
        fast_forced: bool,
        node_limit: u64,
    ) -> SearchResult {
        // Timer starts first: every microsecond of search setup counts against the budget.
        let start = Instant::now();
        if self.tt.new_generation() && self.swindle_gens != 0 {
            // Generation wrapped and reused a stale generation number: entries from
            // the previous cycle bearing that generation could be mistaken for
            // current ones, including swindle-mode entries. Bulletproof with a
            // full clear (only reachable on wrap after a swindle search; ~never).
            self.tt.clear();
            self.swindle_gens = 0;
        }
        for w in &mut self.workers {
            w.decay();
        }

        let legal = generate_moves_search(board);
        if legal.is_empty() {
            return SearchResult {
                best_move: None,
                score: -MATE,
                depth: 0,
                nodes: 0,
                pv: Vec::new(),
            };
        }

        let effective_ms = if legal.len() == 1 {
            if fast_forced {
                return SearchResult {
                    best_move: Some(legal.as_slice()[0]),
                    score: 0,
                    depth: 1,
                    nodes: 1,
                    pv: vec![legal.as_slice()[0]],
                };
            }
            (movetime_ms / 2).min(750)
        } else {
            movetime_ms
        };

        let margin = (effective_ms / 10).clamp(12, 50);
        let budget = effective_ms.saturating_sub(margin).max(10);
        let deadline = if node_limit != u64::MAX {
            start + Duration::from_secs(3600)
        } else {
            start + Duration::from_millis(budget)
        };

        let pieces = (board.black | board.white).count_ones() as i32;
        let pieces_u8 = pieces as u8;
        let men_u8 = ((board.black | board.white) & !board.kings).count_ones() as u8;
        let mut root_allowed_vec: Option<Vec<Move>> = None;
        let mut tb_cut_pieces = self.max_tb_pieces();
        let mut tb_cut_men = 255u8;
        let mut tb_cut_draws = true;

        if pieces_u8 <= self.max_tb_pieces() {
            // (A) All-king <= max_dtc_pieces: exact shortest conversion in <1ms
            if men_u8 == 0 && pieces_u8 <= self.tb.max_dtc_pieces {
                if let Some(root_wdl) = self.tb.probe_wdl(board) {
                    if root_wdl == Wdl::Win || root_wdl == Wdl::Loss {
                        let mv = pick_tb_dtc_move(&self.tb, board, legal.as_slice());
                        let sc = if root_wdl == Wdl::Win {
                            TB_WIN
                        } else {
                            -TB_WIN
                        };
                        if emit_info {
                            println!(
                                "info depth 1 score cp {sc} nodes 1 nps 0 pv {}",
                                move_to_pdn(board, mv)
                            );
                        }
                        return SearchResult {
                            best_move: Some(mv),
                            score: sc,
                            depth: 1,
                            nodes: 1,
                            pv: vec![mv],
                        };
                    }
                }
            }

            // (B) Filter root moves to optimal WDL; require capture/promotion before TB_WIN cutoffs
            let mut scored_root: Vec<(Move, Wdl)> = Vec::with_capacity(legal.len());
            let mut best_wdl = Wdl::Loss;
            let mut all_ok = true;
            for &mv in legal.as_slice() {
                if let Some(child_wdl) = self.probe_wdl_root_child(&board.make_move(mv)) {
                    let my_wdl = child_wdl.neg();
                    if (my_wdl as i32) > (best_wdl as i32) {
                        best_wdl = my_wdl;
                    }
                    scored_root.push((mv, my_wdl));
                } else {
                    all_ok = false;
                    break;
                }
            }
            if all_ok {
                let filtered: Vec<Move> = scored_root
                    .into_iter()
                    .filter(|&(_, w)| w == best_wdl)
                    .map(|(m, _)| m)
                    .collect();
                if !filtered.is_empty() {
                    if best_wdl == Wdl::Draw {
                        tb_cut_draws = false;
                    } else {
                        tb_cut_pieces = pieces_u8;
                        tb_cut_men = men_u8;
                    }
                    root_allowed_vec = Some(filtered);
                }
            }
        }

        // Swindle-mode searches may store HCE scores for drawn TB positions in the TT;
        // remember this generation so later normal-TB searches can reject those entries
        // without clearing the whole table.
        if !tb_cut_draws {
            self.swindle_gens |= 1u64 << self.tt.generation();
        }
        let swindle_gens = self.swindle_gens;

        let static_root = self.eval_static(board);
        let root_contempt = if static_root < -40 {
            0
        } else if pieces >= 6 {
            -15
        } else {
            -5
        };

        let root_hash = compute_hash(board);
        let root_men_hash = compute_men_hash(board);
        let mut rep_seed = history_hashes.to_vec();
        if rep_seed.last().copied() != Some(root_hash) {
            rep_seed.push(root_hash);
        }

        let default_move = root_allowed_vec
            .as_ref()
            .map_or(legal.as_slice()[0], |v| v[0]);

        let tt = &self.tt;
        let tb: &Tablebase = &self.tb;
        let egdb: &Egdb = &self.egdb;
        let net: Option<&Network> = self.net.as_deref();
        let root_allowed = root_allowed_vec.as_deref();
        let stop = AtomicBool::new(false);
        let shared_nodes = AtomicU64::new(0);

        let (main_tables, helper_tables) = self.workers.split_first_mut().unwrap();

        let main_res = thread::scope(|s| {
            // Spawn Lazy SMP helpers (0 helpers when threads == 1)
            for (idx, h_tables) in helper_tables.iter_mut().enumerate() {
                let tid = idx + 1;
                let rep_clone = rep_seed.clone();
                let stop_ref = &stop;
                let nodes_ref = &shared_nodes;
                s.spawn(move || {
                    let mut searcher = Searcher::new(
                        tid,
                        tt,
                        tb,
                        egdb,
                        tb_cut_pieces,
                        tb_cut_men,
                        tb_cut_draws,
                        swindle_gens,
                        net,
                        node_limit,
                        root_allowed,
                        h_tables,
                        deadline,
                        stop_ref,
                        nodes_ref,
                        rep_clone,
                        root_contempt,
                    );
                    run_iterative_deepening(
                        &mut searcher,
                        board,
                        root_hash,
                        root_men_hash,
                        default_move,
                        start,
                        false,
                    );
                    searcher.flush_nodes();
                });
            }

            // Main thread (tid == 0)
            let mut main_searcher = Searcher::new(
                0,
                tt,
                tb,
                egdb,
                tb_cut_pieces,
                tb_cut_men,
                tb_cut_draws,
                swindle_gens,
                net,
                node_limit,
                root_allowed,
                main_tables,
                deadline,
                &stop,
                &shared_nodes,
                rep_seed,
                root_contempt,
            );
            let res = run_iterative_deepening(
                &mut main_searcher,
                board,
                root_hash,
                root_men_hash,
                default_move,
                start,
                emit_info,
            );
            stop.store(true, Ordering::Relaxed);
            main_searcher.flush_nodes();
            res
        });

        SearchResult {
            best_move: Some(main_res.0),
            score: main_res.1,
            depth: main_res.2,
            nodes: shared_nodes.load(Ordering::Relaxed),
            pv: main_res.3,
        }
    }
}

fn run_iterative_deepening(
    searcher: &mut Searcher<'_>,
    board: &Board,
    root_hash: u64,
    root_men_hash: u64,
    default_move: Move,
    start: Instant,
    emit_info: bool,
) -> (Move, i32, u8, Vec<Move>) {
    for e in searcher.stack.iter_mut() {
        e.acc_valid = false;
    }
    // Root stack entry must describe the root board: lazy eval_ply walks back to
    // ply 0 and uses stack[0].board as the `old_board` for the first apply_move.
    // Leaving it at EMPTY (Black, no kings) corrupts white-to-move roots and any
    // root king move/capture.
    searcher.stack[0].board = *board;
    searcher.stack[0].acc_valid = true;
    if let Some(net) = searcher.net {
        searcher.acc_stack[0].refresh(net, board);
    }
    let mut best_move = default_move;
    let mut best_score = 0i32;
    let mut best_pv = vec![best_move];
    let tid = searcher.tid;

    for iter_depth in 1..=60u8 {
        // Slight helper depth diversity for Lazy SMP
        if tid > 0 && iter_depth > 4 && ((iter_depth as usize + tid) % 4 == 0) {
            continue;
        }

        let depth_frac = (iter_depth as i32) * ONE_PLY;
        let init_delta = 18 + (tid as i32) * 3;
        let (mut alpha, mut beta) = if iter_depth >= 5 && best_score.abs() < TB_BOUND {
            (best_score - init_delta, best_score + init_delta)
        } else {
            (-INF, INF)
        };
        let mut delta = init_delta;

        let score = loop {
            let s = searcher.negamax(
                board,
                root_hash,
                root_men_hash,
                depth_frac,
                alpha,
                beta,
                0,
                0,
                true,
            );
            if searcher.abort {
                break s;
            }
            if s <= alpha {
                alpha = (alpha - delta).max(-INF);
                delta += delta / 2 + 5;
            } else if s >= beta {
                beta = (beta + delta).min(INF);
                delta += delta / 2 + 5;
            } else {
                break s;
            }
            if delta >= 4_000 {
                alpha = -INF;
                beta = INF;
            }
        };

        if searcher.abort {
            break;
        }

        searcher.completed_depth = iter_depth;
        if searcher.pv_len[0] > 0 {
            best_move = searcher.pv[0][0];
            best_score = score;
            best_pv = searcher.pv[0][..searcher.pv_len[0]].to_vec();
        }

        if emit_info {
            let elapsed = start.elapsed().as_secs_f64();
            let tot_nodes = searcher.total_nodes_approx();
            let nps = if elapsed > 0.0 {
                (tot_nodes as f64 / elapsed) as u64
            } else {
                0
            };
            let mut b_tmp = *board;
            let mut pv_strs = Vec::with_capacity(best_pv.len());
            for &m in &best_pv {
                pv_strs.push(move_to_pdn(&b_tmp, m));
                b_tmp = b_tmp.make_move(m);
            }
            println!(
                "info depth {iter_depth} score cp {best_score} nodes {tot_nodes} nps {nps} pv {}",
                pv_strs.join(" ")
            );
        }

        if best_score.abs() >= MATE_BOUND || Instant::now() >= searcher.deadline {
            break;
        }
    }

    (best_move, best_score, searcher.completed_depth, best_pv)
}

#[inline]
fn score_to_tt(score: i32, ply: usize) -> i32 {
    if score > TB_BOUND {
        score + ply as i32
    } else if score < -TB_BOUND {
        score - ply as i32
    } else {
        score
    }
}

#[inline]
fn score_from_tt(score: i32, ply: usize) -> i32 {
    if score > TB_BOUND {
        score - ply as i32
    } else if score < -TB_BOUND {
        score + ply as i32
    } else {
        score
    }
}

/// Smarter swindle score for theoretically drawn TB positions:
/// keep pieces on board when ahead so weaker opponents must find only-moves.
/// Takes the active evaluator's raw score (NNUE or HCE) from the caller.
#[inline]
fn tb_draw_swindle_eval(raw: i32, total_pieces: i32) -> i32 {
    let mut s = (raw / 6).clamp(-70, 70);
    if raw > 25 {
        s += total_pieces.min(6) * 2;
    } else if raw < -25 {
        s -= total_pieces.min(6) * 2;
    }
    s.clamp(-85, 85)
}

#[derive(Copy, Clone)]
struct StackEntry {
    static_eval: i32,
    has_eval: bool,
    played_quiet_id: usize,
    excluded: Move,
    // Lazy NNUE accumulator bookkeeping: the child accumulator is materialized in
    // eval_ply only if this ply actually evaluates (most cut nodes never do).
    acc_valid: bool,
    board: Board,
    move_from_parent: Move,
}

impl StackEntry {
    const EMPTY: Self = Self {
        static_eval: 0,
        has_eval: false,
        played_quiet_id: NO_QUIET_ID,
        excluded: Move::NULL,
        acc_valid: false,
        board: Board {
            black: 0,
            white: 0,
            kings: 0,
            stm: Color::Black,
            halfmove_clock: 0,
        },
        move_from_parent: Move::NULL,
    };
}

struct Searcher<'a> {
    tid: usize,
    tt: &'a TranspositionTable,
    tb: &'a Tablebase,
    egdb: &'a Egdb,
    tb_cut_pieces: u8,
    tb_cut_men: u8,
    tb_cut_draws: bool,
    swindle_gens: u64,
    net: Option<&'a Network>,
    node_limit: u64, // u64::MAX for timed search
    acc_stack: Box<[Accumulator; MAX_PLY]>,
    root_allowed: Option<&'a [Move]>,
    tables: &'a mut WorkerTables,
    deadline: Instant,
    stop: &'a AtomicBool,
    shared_nodes: &'a AtomicU64,
    unflushed_nodes: u64,
    abort: bool,
    completed_depth: u8,
    nodes: u64,
    root_contempt: i32,
    root_rep_idx: usize,
    rep_stack: Vec<u64>,
    stack: [StackEntry; MAX_PLY],
    killers: [[Move; 2]; MAX_PLY],
    pv: [[Move; MAX_PLY]; MAX_PLY],
    pv_len: [usize; MAX_PLY],
}

impl<'a> Searcher<'a> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        tid: usize,
        tt: &'a TranspositionTable,
        tb: &'a Tablebase,
        egdb: &'a Egdb,
        tb_cut_pieces: u8,
        tb_cut_men: u8,
        tb_cut_draws: bool,
        swindle_gens: u64,
        net: Option<&'a Network>,
        node_limit: u64,
        root_allowed: Option<&'a [Move]>,
        tables: &'a mut WorkerTables,
        deadline: Instant,
        stop: &'a AtomicBool,
        shared_nodes: &'a AtomicU64,
        rep_stack: Vec<u64>,
        root_contempt: i32,
    ) -> Self {
        let root_rep_idx = rep_stack.len().saturating_sub(1);
        Self {
            tid,
            tt,
            tb,
            egdb,
            tb_cut_pieces,
            tb_cut_men,
            tb_cut_draws,
            swindle_gens,
            net,
            node_limit,
            acc_stack: Box::new([Accumulator::default(); MAX_PLY]),
            root_allowed,
            tables,
            deadline,
            stop,
            shared_nodes,
            unflushed_nodes: 0,
            abort: false,
            completed_depth: 0,
            nodes: 0,
            root_contempt,
            root_rep_idx,
            rep_stack,
            stack: [StackEntry::EMPTY; MAX_PLY],
            killers: [[Move::NULL; 2]; MAX_PLY],
            pv: [[Move::NULL; MAX_PLY]; MAX_PLY],
            pv_len: [0; MAX_PLY],
        }
    }

    #[inline]
    fn flush_nodes(&mut self) {
        if self.unflushed_nodes > 0 {
            self.shared_nodes
                .fetch_add(self.unflushed_nodes, Ordering::Relaxed);
            self.unflushed_nodes = 0;
        }
    }

    #[inline]
    fn total_nodes_approx(&mut self) -> u64 {
        self.flush_nodes();
        self.shared_nodes.load(Ordering::Relaxed)
    }

    /// Record a child position for lazy accumulator materialization (no SIMD work yet).
    #[inline]
    fn set_child_lazy(&mut self, next_board: &Board, mv: Move, ply: usize) {
        if self.net.is_some() && ply + 1 < MAX_PLY {
            self.stack[ply + 1].acc_valid = false;
            self.stack[ply + 1].board = *next_board;
            self.stack[ply + 1].move_from_parent = mv;
        }
    }

    #[inline]
    fn eval_ply(&mut self, board: &Board, ply: usize) -> i32 {
        if let Some(net) = self.net {
            if ply < MAX_PLY {
                if !self.stack[ply].acc_valid && ply > 0 {
                    // Walk back to the nearest valid ancestor, then apply forward.
                    let mut p = ply;
                    while p > 0 && !self.stack[p].acc_valid {
                        p -= 1;
                    }
                    while p < ply {
                        let prev_b = self.stack[p].board;
                        let next_b = self.stack[p + 1].board;
                        let mv = self.stack[p + 1].move_from_parent;
                        let (left, right) = self.acc_stack.split_at_mut(p + 1);
                        right[0].apply_move(&left[p], net, &prev_b, &next_b, mv);
                        self.stack[p + 1].acc_valid = true;
                        p += 1;
                    }
                }
                return net.evaluate(&self.acc_stack[ply], board);
            }
        }
        hce::evaluate(board)
    }

    #[inline]
    fn bump_node(&mut self) {
        self.nodes += 1;
        self.unflushed_nodes += 1;
        if self.node_limit != u64::MAX {
            if (self.nodes & 127) == 0 && self.completed_depth >= 1 && self.nodes >= self.node_limit {
                self.abort = true;
            }
            return;
        }
        if (self.nodes & 2047) == 0 {
            self.shared_nodes
                .fetch_add(self.unflushed_nodes, Ordering::Relaxed);
            self.unflushed_nodes = 0;
            if self.stop.load(Ordering::Relaxed) {
                self.abort = true;
            } else if (self.tid > 0 || self.completed_depth >= 1)
                && Instant::now() >= self.deadline
            {
                self.abort = true;
                if self.tid == 0 {
                    self.stop.store(true, Ordering::Relaxed);
                }
            }
        }
    }

    #[inline]
    fn draw_score(&self, ply: usize) -> i32 {
        if ply % 2 == 0 {
            self.root_contempt
        } else {
            -self.root_contempt
        }
    }

    /// 2-fold within the current search tree, 3-fold when matching pre-root game history
    #[inline]
    fn is_repetition(&self, clock: u8) -> bool {
        let len = self.rep_stack.len();
        if len < 3 || clock < 2 {
            return false;
        }
        let cur = self.rep_stack[len - 1];
        let lookback = (clock as usize).min(len - 1);
        let start = len - 1 - lookback;
        let mut seen = 0u8;
        for idx in (start..=len - 3).rev().step_by(2) {
            if self.rep_stack[idx] == cur {
                if idx >= self.root_rep_idx {
                    return true;
                }
                seen += 1;
                if seen >= 2 {
                    return true;
                }
            }
        }
        false
    }

    /// Check if pushing `child_hash` with `child_clock` would trigger a repetition (used by ETC)
    #[inline]
    fn would_repeat(&self, child_hash: u64, child_clock: u8) -> bool {
        let len = self.rep_stack.len();
        if len < 4 || child_clock < 4 {
            return false;
        }
        let lookback = (child_clock as usize).min(len);
        let start = len - lookback;
        let mut seen = 0u8;
        let mut idx = len - 2;
        while idx >= start {
            if self.rep_stack[idx] == child_hash {
                if idx >= self.root_rep_idx {
                    return true;
                }
                seen += 1;
                if seen >= 2 {
                    return true;
                }
            }
            if idx < 2 {
                break;
            }
            idx -= 2;
        }
        false
    }

    #[inline]
    fn mat_corr_idx(board: &Board) -> usize {
        let nbm = (board.black & !board.kings).count_ones();
        let nwm = (board.white & !board.kings).count_ones();
        let nbk = (board.black & board.kings).count_ones();
        let nwk = (board.white & board.kings).count_ones();
        let key = nbm | (nwm << 4) | (nbk << 8) | (nwk << 12);
        ((key.wrapping_mul(0x9E37_79B1)) >> 20) as usize & (CORR_MAT_SIZE - 1)
    }

    #[inline]
    fn eval_with_corr(&self, board: &Board, men_hash: u64, raw_eval: i32) -> i32 {
        let stm = board.stm as usize;
        let mc = self.tables.men_corr[stm][(men_hash as usize) & (CORR_MEN_SIZE - 1)];
        let mtc = self.tables.mat_corr[stm][Self::mat_corr_idx(board)];
        let adj = ((mc + mtc / 2) / 256).clamp(-180, 180);
        (raw_eval + adj).clamp(-TB_BOUND + 1, TB_BOUND - 1)
    }

    #[inline]
    fn update_corr(&mut self, board: &Board, men_hash: u64, diff_cp: i32, depth: i32) {
        let stm = board.stm as usize;
        let d = (depth / ONE_PLY).max(1);
        let weight = (d * d + 2 * d + 1).min(96);
        let target = diff_cp.clamp(-200, 200) * 256;

        let m_slot = &mut self.tables.men_corr[stm][(men_hash as usize) & (CORR_MEN_SIZE - 1)];
        *m_slot = ((*m_slot * (256 - weight) + target * weight) / 256).clamp(-CORR_MAX, CORR_MAX);

        let mat_slot = &mut self.tables.mat_corr[stm][Self::mat_corr_idx(board)];
        let w2 = (weight / 2).max(1);
        *mat_slot = ((*mat_slot * (256 - w2) + target * w2) / 256).clamp(-CORR_MAX, CORR_MAX);
    }

    /// Whether a TT hit's score/bound is valid given TB draw-swindle mode transitions.
    /// Because piece count never increases in Checkers, a `tb_cut_draws == false` search
    /// only ever touches `<= max_tb` positions, so `> max_tb` entries are never polluted.
    #[inline]
    fn can_use_tt_entry(&self, hit: &TTProbe, total_pieces: u8, max_tb: u8) -> bool {
        if total_pieces <= max_tb {
            if !self.tb_cut_draws {
                hit.generation == self.tt.generation()
            } else {
                (self.swindle_gens & (1u64 << hit.generation)) == 0
            }
        } else {
            true
        }
    }

    #[inline]
    fn is_stale_tb_score(&self, score: i32, can_cut_tb: bool, total_pieces: u8, max_tb: u8) -> bool {
        !can_cut_tb
            && total_pieces <= max_tb
            && score.abs() >= TB_BOUND
            && score.abs() < MATE_BOUND
    }

    #[inline]
    fn update_hist_entry(entry: &mut i16, bonus: i32) {
        let cur = *entry as i32;
        let clamped = bonus.clamp(-16_384, 16_384);
        let next = cur + clamped - (cur * clamped.abs()) / 16_384;
        *entry = next.clamp(-16_384, 16_384) as i16;
    }

    #[inline]
    fn update_quiet_history(
        &mut self,
        stm: Color,
        prev1_qid: usize,
        prev2_qid: usize,
        mv: Move,
        bonus: i32,
    ) {
        let qid = quiet_move_id(mv);
        let c = stm as usize;
        Self::update_hist_entry(&mut self.tables.history[c][qid], bonus);
        if prev1_qid < 128 {
            Self::update_hist_entry(&mut self.tables.cont_hist1[c][prev1_qid][qid], bonus);
        }
        if prev2_qid < 128 {
            Self::update_hist_entry(&mut self.tables.cont_hist2[c][prev2_qid][qid], bonus);
        }
    }

    #[inline]
    fn quiet_history_score(
        &self,
        stm: Color,
        prev1_qid: usize,
        prev2_qid: usize,
        mv: Move,
    ) -> i32 {
        let qid = quiet_move_id(mv);
        let c = stm as usize;
        let mut sc = self.tables.history[c][qid] as i32;
        if prev1_qid < 128 {
            sc += self.tables.cont_hist1[c][prev1_qid][qid] as i32;
        }
        if prev2_qid < 128 {
            sc += (self.tables.cont_hist2[c][prev2_qid][qid] as i32) / 2;
        }
        sc
    }

    #[inline]
    fn matches_tt(mv: Move, hit: &TTProbe) -> bool {
        hit.has_move
            && mv.from() == hit.best_from
            && mv.to() == hit.best_to
            && (mv.captured().count_ones() as u8) == hit.cap_count
    }

    fn score_moves(
        &self,
        board: &Board,
        moves: &MoveList,
        ply: usize,
        prev1_qid: usize,
        prev2_qid: usize,
        tt_hit: Option<&TTProbe>,
        scores_buf: &mut [MaybeUninit<i32>; 128],
    ) {
        let promo_mask = match board.stm {
            Color::Black => PROMO_BLACK,
            Color::White => PROMO_WHITE,
        };
        let c = board.stm as usize;
        let cm = if prev1_qid < 128 {
            self.tables.countermoves[c][prev1_qid]
        } else {
            Move::NULL
        };

        for (i, &mv) in moves.as_slice().iter().enumerate() {
            let sc = if let Some(hit) = tt_hit {
                if Self::matches_tt(mv, hit) {
                    2_000_000
                } else {
                    self.score_non_tt(board, mv, ply, prev1_qid, prev2_qid, promo_mask, cm)
                }
            } else {
                self.score_non_tt(board, mv, ply, prev1_qid, prev2_qid, promo_mask, cm)
            };
            scores_buf[i].write(sc);
        }
    }

    #[inline]
    #[allow(clippy::too_many_arguments)]
    fn score_non_tt(
        &self,
        board: &Board,
        mv: Move,
        ply: usize,
        prev1_qid: usize,
        prev2_qid: usize,
        promo_mask: u64,
        cm: Move,
    ) -> i32 {
        let from_mask = 1u64 << mv.from();
        let to_mask = 1u64 << mv.to();
        let is_king = (board.kings & from_mask) != 0;
        let promotes = !is_king && (to_mask & promo_mask) != 0;

        if mv.is_capture() {
            let cap = mv.captured();
            let cap_kings = (cap & board.kings).count_ones() as i32;
            let cap_total = cap.count_ones() as i32;
            500_000 + if promotes { 5_000 } else { 0 } + cap_kings * 200 + cap_total * 100
        } else if promotes {
            250_000
        } else if mv == self.killers[ply][0] {
            150_000
        } else if mv == self.killers[ply][1] {
            140_000
        } else if mv == cm {
            130_000
        } else {
            self.quiet_history_score(board.stm, prev1_qid, prev2_qid, mv)
        }
    }

    #[inline]
    fn pick_best(moves: &mut [Move], scores: &mut [i32], start: usize) {
        let mut best_idx = start;
        let mut best_score = scores[start];
        for j in (start + 1)..moves.len() {
            if scores[j] > best_score {
                best_score = scores[j];
                best_idx = j;
            }
        }
        if best_idx != start {
            moves.swap(start, best_idx);
            scores.swap(start, best_idx);
        }
    }

    /// Mandatory-capture quiescence search with in-RAM TB leaf probing & CorrHist
    fn qsearch(
        &mut self,
        board: &Board,
        men_hash: u64,
        mut alpha: i32,
        beta: i32,
        ply: usize,
    ) -> i32 {
        self.bump_node();
        if self.abort {
            return 0;
        }
        if ply >= MAX_PLY - 1 {
            return self.eval_ply(board, ply);
        }

        if !has_captures(board) {
            if !has_any_quiet_move(board) {
                return -MATE + ply as i32;
            }
            if board.halfmove_clock >= 80 {
                return self.draw_score(ply);
            }

            // Probe in-RAM pure-Rust TB at quiet qsearch leaves (zero disk I/O!)
            let total_pieces = (board.black | board.white).count_ones() as i32;
            let total_men = ((board.black | board.white) & !board.kings).count_ones() as u8;
            let can_cut_tb = (total_pieces as u8) <= self.tb.max_pieces
                && (self.tb_cut_men == 255
                    || (total_pieces as u8) < self.tb_cut_pieces
                    || total_men < self.tb_cut_men);
            if can_cut_tb && board.halfmove_clock < 60 {
                if let Some(wdl) = self.tb.probe_quiet_wdl(board) {
                    match wdl {
                        Wdl::Win => return TB_WIN - ply as i32,
                        Wdl::Loss => return -TB_WIN + ply as i32,
                        Wdl::Draw if self.tb_cut_draws => {
                            return tb_draw_swindle_eval(self.eval_ply(board, ply), total_pieces);
                        }
                        _ => {}
                    }
                }
            }

            let raw_ev = self.eval_ply(board, ply);
            return self.eval_with_corr(board, men_hash, raw_ev);
        }

        let mut moves = generate_moves_search(board);
        let len = moves.len();
        let mut scores_uninit = [MaybeUninit::<i32>::uninit(); 128];
        self.score_moves(
            board,
            &moves,
            ply,
            NO_QUIET_ID,
            NO_QUIET_ID,
            None,
            &mut scores_uninit,
        );
        let scores = unsafe {
            std::slice::from_raw_parts_mut(scores_uninit.as_mut_ptr() as *mut i32, len)
        };
        let slice = moves.as_mut_slice();

        for i in 0..len {
            Self::pick_best(slice, scores, i);
            let mv = slice[i];
            let next = board.make_move(mv);
            self.set_child_lazy(&next, mv, ply);
            let next_mh = next_men_hash(men_hash, board, mv);
            let score = -self.qsearch(&next, next_mh, -beta, -alpha, ply + 1);
            if self.abort {
                return 0;
            }
            if score >= beta {
                return beta;
            }
            if score > alpha {
                alpha = score;
            }
        }

        alpha
    }

    #[allow(clippy::too_many_arguments)]
    fn negamax(
        &mut self,
        board: &Board,
        hash: u64,
        men_hash: u64,
        mut depth: i32,
        mut alpha: i32,
        beta: i32,
        ply: usize,
        extensions: u8,
        is_pv: bool,
    ) -> i32 {
        self.pv_len[ply] = 0;
        self.bump_node();
        if self.abort {
            return 0;
        }

        if ply >= MAX_PLY - 1 {
            return self.eval_ply(board, ply);
        }

        // 1. Instant 9-instruction stalemate check BEFORE draws, TT, or MoveList generation
        let in_capture = has_captures(board);
        if !in_capture && !has_any_quiet_move(board) {
            return -MATE + ply as i32;
        }

        // 2. Repetition & 40-move draw checked BEFORE TT probe
        if ply > 0 && (board.halfmove_clock >= 80 || self.is_repetition(board.halfmove_clock)) {
            return self.draw_score(ply);
        }

        let total_pieces = (board.black | board.white).count_ones() as i32;
        let total_men = ((board.black | board.white) & !board.kings).count_ones() as u8;
        let max_tb = self.tb.max_pieces.max(self.egdb.max_pieces);
        let can_cut_tb = (total_pieces as u8) <= max_tb
            && (self.tb_cut_men == 255
                || (total_pieces as u8) < self.tb_cut_pieces
                || total_men < self.tb_cut_men);

        let excluded = self.stack[ply].excluded;
        let orig_alpha = alpha;

        // 3. Transposition Table probe (guarded against stale TB / drawn-swindle entries)
        let tt_hit = if excluded.is_null() {
            self.tt.probe(hash)
        } else {
            None
        };
        if let Some(hit) = &tt_hit {
            if !is_pv
                && hit.depth_frac >= depth
                && board.halfmove_clock < 60
                && self.can_use_tt_entry(hit, total_pieces as u8, max_tb)
            {
                let tt_score = score_from_tt(hit.score, ply);
                if !self.is_stale_tb_score(tt_score, can_cut_tb, total_pieces as u8, max_tb) {
                    match hit.bound {
                        BOUND_EXACT => return tt_score,
                        BOUND_LOWER if tt_score >= beta => return tt_score,
                        BOUND_UPPER if tt_score <= alpha => return tt_score,
                        _ => {}
                    }
                }
            }
        }

        // 3b. In-search WDL Tablebase probe (quiet positions only, 40-move guarded on Win & Loss)
        if ply > 0 && !in_capture && excluded.is_null() && can_cut_tb {
            let opt_wdl = if (total_pieces as u8) <= self.tb.max_pieces {
                self.tb.probe_quiet_wdl(board)
            } else {
                self.egdb.probe_quiet_wdl(board)
            };
            if let Some(wdl) = opt_wdl {
                match wdl {
                    Wdl::Win if board.halfmove_clock < 60 => {
                        let sc = TB_WIN - ply as i32;
                        self.tt.store(
                            hash,
                            score_to_tt(sc, ply),
                            EVAL_NONE,
                            None,
                            depth,
                            BOUND_LOWER,
                        );
                        return sc;
                    }
                    Wdl::Loss if board.halfmove_clock < 60 => {
                        let sc = -TB_WIN + ply as i32;
                        self.tt.store(
                            hash,
                            score_to_tt(sc, ply),
                            EVAL_NONE,
                            None,
                            depth,
                            BOUND_UPPER,
                        );
                        return sc;
                    }
                    Wdl::Draw if self.tb_cut_draws => {
                        return tb_draw_swindle_eval(self.eval_ply(board, ply), total_pieces);
                    }
                    _ => {}
                }
            }
        }

        // 4. Leaf / Quiescence entry
        if depth <= 0 {
            if !in_capture {
                let raw_eval = if let Some(hit) = &tt_hit {
                    if hit.eval != EVAL_NONE && board.halfmove_clock <= 32 {
                        hit.eval as i32
                    } else {
                        self.eval_ply(board, ply)
                    }
                } else {
                    self.eval_ply(board, ply)
                };
                return self.eval_with_corr(board, men_hash, raw_eval);
            }
            return self.qsearch(board, men_hash, alpha, beta, ply);
        }

        // 5. Raw + CorrHist-corrected Static Evaluation & improving flag
        let (raw_eval, static_eval) = if !in_capture {
            let raw = if let Some(hit) = &tt_hit {
                if hit.eval != EVAL_NONE && board.halfmove_clock <= 32 {
                    hit.eval as i32
                } else {
                    self.eval_ply(board, ply)
                }
            } else {
                self.eval_ply(board, ply)
            };
            let ev = self.eval_with_corr(board, men_hash, raw);
            self.stack[ply].static_eval = ev;
            self.stack[ply].has_eval = true;
            (raw, ev)
        } else {
            self.stack[ply].has_eval = false;
            (0, 0)
        };

        let cached_eval_i16 = if !in_capture && board.halfmove_clock <= 32 {
            raw_eval.clamp(i16::MIN as i32 + 1, i16::MAX as i32) as i16
        } else {
            EVAL_NONE
        };

        let improving = !in_capture
            && ply >= 2
            && self.stack[ply - 2].has_eval
            && static_eval > self.stack[ply - 2].static_eval;

        // 6. Reverse Futility Pruning (RFP) & Razoring on quiet non-PV nodes
        if !is_pv && !in_capture && excluded.is_null() {
            let d = (depth + ONE_PLY - 1) / ONE_PLY;
            if depth <= 6 * ONE_PLY && beta.abs() < TB_BOUND {
                let per_ply = if total_pieces <= 6 { 140 } else { 95 };
                let margin = per_ply * d - if improving { 25 } else { 0 };
                if static_eval - margin >= beta {
                    return static_eval;
                }
            }
            if depth <= 2 * ONE_PLY && alpha.abs() < TB_BOUND && static_eval + 240 * d <= alpha {
                return static_eval;
            }
        }

        // 7. Internal Iterative Reduction (IIR)
        if depth >= 4 * ONE_PLY
            && excluded.is_null()
            && tt_hit.as_ref().map_or(true, |h| !h.has_move)
        {
            depth -= if is_pv { ONE_PLY / 2 } else { ONE_PLY };
        }

        let mut moves = generate_moves_search(board);
        let len = moves.len();

        let (promo_mask, rank7_mask) = match board.stm {
            Color::Black => (PROMO_BLACK, RANK_7_BLACK),
            Color::White => (PROMO_WHITE, RANK_7_WHITE),
        };

        // 7b. Enhanced Transposition Cutoff (ETC) with parallel TT prefetching
        if !is_pv
            && !in_capture
            && excluded.is_null()
            && depth >= 3 * ONE_PLY
            && len > 1
            && board.halfmove_clock < 60
        {
            let mut ch_buf = [MaybeUninit::<u64>::uninit(); 128];
            let ms = moves.as_slice();
            for (i, &mv) in ms.iter().enumerate() {
                let ch = next_hash(hash, board, mv);
                self.tt.prefetch(ch);
                ch_buf[i].write(ch);
            }
            let child_hashes =
                unsafe { std::slice::from_raw_parts(ch_buf.as_ptr() as *const u64, len) };
            let req_depth = depth - ONE_PLY;
            for (i, &mv) in ms.iter().enumerate() {
                let is_king = (board.kings & (1u64 << mv.from())) != 0;
                let to_mask = 1u64 << mv.to();
                // Skip moves that would receive promotion / 7th-rank extensions
                if !is_king && (to_mask & (promo_mask | rank7_mask)) != 0 {
                    continue;
                }
                let ch = child_hashes[i];
                let child_clock = if is_king {
                    board.halfmove_clock.saturating_add(1)
                } else {
                    0
                };
                if child_clock >= 4 && self.would_repeat(ch, child_clock) {
                    continue;
                }
                if let Some(chit) = self.tt.probe(ch) {
                    if chit.depth_frac >= req_depth
                        && (chit.bound == BOUND_EXACT || chit.bound == BOUND_UPPER)
                        && self.can_use_tt_entry(&chit, total_pieces as u8, max_tb)
                    {
                        let sc = -score_from_tt(chit.score, ply + 1);
                        if !self.is_stale_tb_score(sc, can_cut_tb, total_pieces as u8, max_tb)
                            && sc >= beta
                        {
                            self.tt.store(
                                hash,
                                score_to_tt(sc, ply),
                                cached_eval_i16,
                                Some(mv),
                                depth,
                                BOUND_LOWER,
                            );
                            return sc;
                        }
                    }
                }
            }
        }

        // 8. Zugzwang-safe ProbCut (non-PV, depth >= 5 plies)
        if !is_pv
            && excluded.is_null()
            && depth >= 5 * ONE_PLY
            && beta.abs() < TB_BOUND
            && board.halfmove_clock < 60
        {
            let pc_beta = (beta + 180).min(TB_BOUND - 1);
            let pc_depth = depth - 4 * ONE_PLY;

            if let Some(hit) = &tt_hit {
                if hit.depth_frac >= pc_depth
                    && hit.bound != BOUND_UPPER
                    && self.can_use_tt_entry(hit, total_pieces as u8, max_tb)
                {
                    let tt_score = score_from_tt(hit.score, ply);
                    if !self.is_stale_tb_score(tt_score, can_cut_tb, total_pieces as u8, max_tb)
                        && tt_score >= pc_beta
                    {
                        return pc_beta;
                    }
                }
            }

            for &mv in moves.as_slice() {
                let is_king = (board.kings & (1u64 << mv.from())) != 0;
                let promotes = !is_king && ((1u64 << mv.to()) & promo_mask) != 0;
                let is_tt = tt_hit.as_ref().map_or(false, |h| Self::matches_tt(mv, h));
                if !mv.is_capture() && !promotes && !is_tt {
                    continue;
                }

                let child_hash = next_hash(hash, board, mv);
                self.tt.prefetch(child_hash);
                let child_mh = next_men_hash(men_hash, board, mv);
                let next = board.make_move(mv);
                self.set_child_lazy(&next, mv, ply);

                self.stack[ply].played_quiet_id = if !mv.is_capture() {
                    quiet_move_id(mv)
                } else {
                    NO_QUIET_ID
                };
                self.rep_stack.push(child_hash);
                let s = -self.negamax(
                    &next,
                    child_hash,
                    child_mh,
                    pc_depth,
                    -pc_beta,
                    -pc_beta + 1,
                    ply + 1,
                    extensions,
                    false,
                );
                self.rep_stack.pop();

                if self.abort {
                    return 0;
                }
                if s >= pc_beta {
                    self.tt.store(
                        hash,
                        score_to_tt(pc_beta, ply),
                        cached_eval_i16,
                        Some(mv),
                        pc_depth,
                        BOUND_LOWER,
                    );
                    return pc_beta;
                }
            }
        }

        let prev1_qid = if ply >= 1 {
            self.stack[ply - 1].played_quiet_id
        } else {
            NO_QUIET_ID
        };
        let prev2_qid = if ply >= 2 {
            self.stack[ply - 2].played_quiet_id
        } else {
            NO_QUIET_ID
        };

        let mut scores_uninit = [MaybeUninit::<i32>::uninit(); 128];
        self.score_moves(
            board,
            &moves,
            ply,
            prev1_qid,
            prev2_qid,
            tt_hit.as_ref(),
            &mut scores_uninit,
        );
        let scores = unsafe {
            std::slice::from_raw_parts_mut(scores_uninit.as_mut_ptr() as *mut i32, len)
        };
        let slice = moves.as_mut_slice();

        let cm = if prev1_qid < 128 {
            self.tables.countermoves[board.stm as usize][prev1_qid]
        } else {
            Move::NULL
        };

        let mut best_score = -INF;
        let mut best_move = Move::NULL;
        let mut searched_moves = 0usize;
        let mut searched_quiets = [MaybeUninit::<Move>::uninit(); 64];
        let mut num_quiets = 0usize;

        for i in 0..len {
            Self::pick_best(slice, scores, i);
            let mv = slice[i];

            if mv == excluded {
                continue;
            }
            if ply == 0 {
                if let Some(allowed) = self.root_allowed {
                    if !allowed.contains(&mv) {
                        continue;
                    }
                }
            }

            let from_mask = 1u64 << mv.from();
            let to_mask = 1u64 << mv.to();
            let is_king = (board.kings & from_mask) != 0;
            let promotes = !is_king && (to_mask & promo_mask) != 0;
            let to_rank7 = !is_king && (to_mask & rank7_mask) != 0;
            let is_killer =
                mv == self.killers[ply][0] || mv == self.killers[ply][1] || mv == cm;

            // 9. Late Move Pruning (LMP) & Futility Pruning (guarded by `searched_moves > 0`)
            if !is_pv && !in_capture && !promotes && !to_rank7 && !is_killer && searched_moves > 0 {
                let d = (depth + ONE_PLY - 1) / ONE_PLY;
                if depth <= 4 * ONE_PLY {
                    let lmp_limit = (3 + (d * d) / if improving { 1 } else { 2 }) as usize;
                    if searched_moves >= lmp_limit {
                        continue;
                    }
                }
                if depth <= 3 * ONE_PLY
                    && alpha.abs() < TB_BOUND
                    && static_eval + 110 * d <= alpha
                {
                    continue;
                }
            }

            // 10. Fractional Extensions (Single-reply, Forced capture, Promotion, 7th-rank, Singular)
            let mut ext: i32 = 0;
            if len == 1 {
                ext = if total_pieces <= 6 { ONE_PLY } else { 14 };
            } else if in_capture {
                ext = if len == 2 { 8 } else { 4 };
            }
            if promotes {
                ext = ext.max(10);
            } else if to_rank7 {
                ext = ext.max(6);
            }

            // Singular Extension + Singular Multi-Cut + Negative Extension
            if ply > 0
                && excluded.is_null()
                && depth >= 7 * ONE_PLY
                && extensions < MAX_EXTENSIONS
                && len > 1
            {
                if let Some(hit) = &tt_hit {
                    if Self::matches_tt(mv, hit)
                        && hit.depth_frac >= depth - 3 * ONE_PLY
                        && hit.bound != BOUND_UPPER
                    {
                        let tt_score = score_from_tt(hit.score, ply);
                        if tt_score.abs() < TB_BOUND {
                            let s_beta = (tt_score - 2 * (depth / ONE_PLY)).max(-TB_BOUND + 1);
                            let s_depth = (depth - ONE_PLY) / 2;

                            self.stack[ply].excluded = mv;
                            let s_score = self.negamax(
                                board,
                                hash,
                                men_hash,
                                s_depth,
                                s_beta - 1,
                                s_beta,
                                ply,
                                extensions,
                                false,
                            );
                            self.stack[ply].excluded = Move::NULL;
                            self.pv_len[ply] = 0;

                            if self.abort {
                                return 0;
                            }
                            if s_score < s_beta {
                                ext = if !is_pv && s_score < s_beta - 60 {
                                    24
                                } else {
                                    ONE_PLY
                                };
                            } else if !is_pv && s_beta >= beta {
                                // Singular Multi-Cut: both TT move and an alternative beat beta!
                                return s_beta;
                            } else if tt_score >= beta {
                                // Negative extension: not singular & already failing high
                                ext = -ONE_PLY;
                            }
                        }
                    }
                }
            }

            let capped_ext = if ext < 0 {
                ext
            } else if extensions < MAX_EXTENSIONS {
                ext.min(24)
            } else {
                0
            };
            let next_ext = if capped_ext >= 8 {
                extensions + 1
            } else {
                extensions
            };
            let next_depth = depth - ONE_PLY + capped_ext;

            let child_hash = next_hash(hash, board, mv);
            self.tt.prefetch(child_hash);
            let child_mh = next_men_hash(men_hash, board, mv);
            let next = board.make_move(mv);
            self.set_child_lazy(&next, mv, ply);

            self.stack[ply].played_quiet_id = if !mv.is_capture() {
                quiet_move_id(mv)
            } else {
                NO_QUIET_ID
            };
            self.rep_stack.push(child_hash);
            searched_moves += 1;

            let score = if best_move.is_null() {
                -self.negamax(
                    &next,
                    child_hash,
                    child_mh,
                    next_depth,
                    -beta,
                    -alpha,
                    ply + 1,
                    next_ext,
                    is_pv,
                )
            } else {
                // 11. Logarithmic + Quiet-Threat Late Move Reductions (LMR)
                let lmr_start = if is_pv { 4 } else { 3 };
                let reduction = if searched_moves >= lmr_start
                    && depth >= 3 * ONE_PLY
                    && !in_capture
                    && !promotes
                    && !is_killer
                {
                    let d_idx = ((depth / ONE_PLY) as usize).clamp(1, 63);
                    let m_idx = searched_moves.min(31);
                    let mut r = LMR_TABLE[d_idx][m_idx];
                    if is_pv {
                        r -= ONE_PLY;
                    }
                    if !improving {
                        r += ONE_PLY / 2;
                    }
                    if to_rank7 {
                        r -= ONE_PLY / 2;
                    } else if has_captures(&next) {
                        // Quiet move that immediately hands opponent a mandatory capture
                        r += ONE_PLY / 2;
                    }
                    let hist = self.quiet_history_score(board.stm, prev1_qid, prev2_qid, mv);
                    r -= (hist / 4096).clamp(-1, 1) * ONE_PLY;
                    r.clamp(0, (next_depth - ONE_PLY).max(0))
                } else {
                    0
                };

                let mut s = -self.negamax(
                    &next,
                    child_hash,
                    child_mh,
                    next_depth - reduction,
                    -alpha - 1,
                    -alpha,
                    ply + 1,
                    next_ext,
                    false,
                );

                if reduction > 0 && s > alpha && !self.abort {
                    s = -self.negamax(
                        &next,
                        child_hash,
                        child_mh,
                        next_depth,
                        -alpha - 1,
                        -alpha,
                        ply + 1,
                        next_ext,
                        false,
                    );
                }

                if s > alpha && s < beta && !self.abort {
                    s = -self.negamax(
                        &next,
                        child_hash,
                        child_mh,
                        next_depth,
                        -beta,
                        -alpha,
                        ply + 1,
                        next_ext,
                        true,
                    );
                }
                s
            };

            self.rep_stack.pop();

            if self.abort {
                return 0;
            }

            if score > best_score {
                best_score = score;
                best_move = mv;

                if score > alpha {
                    alpha = score;

                    self.pv[ply][0] = mv;
                    let child_len = self.pv_len[ply + 1];
                    for k in 0..child_len {
                        self.pv[ply][1 + k] = self.pv[ply + 1][k];
                    }
                    self.pv_len[ply] = 1 + child_len;

                    if alpha >= beta {
                        if !mv.is_capture() {
                            if self.killers[ply][0] != mv {
                                self.killers[ply][1] = self.killers[ply][0];
                                self.killers[ply][0] = mv;
                            }
                            if prev1_qid < 128 {
                                self.tables.countermoves[board.stm as usize][prev1_qid] = mv;
                            }
                            let d = (depth / ONE_PLY).max(1);
                            let bonus = (16 * d * d).min(1_600);
                            self.update_quiet_history(board.stm, prev1_qid, prev2_qid, mv, bonus);
                            let tried = unsafe {
                                std::slice::from_raw_parts(
                                    searched_quiets.as_ptr() as *const Move,
                                    num_quiets,
                                )
                            };
                            for &prev_mv in tried {
                                self.update_quiet_history(
                                    board.stm,
                                    prev1_qid,
                                    prev2_qid,
                                    prev_mv,
                                    -bonus,
                                );
                            }
                        }
                        break;
                    }
                }
            }

            if !mv.is_capture() && num_quiets < 64 {
                searched_quiets[num_quiets].write(mv);
                num_quiets += 1;
            }
        }

        if best_move.is_null() {
            return alpha;
        }

        if !self.abort && excluded.is_null() && board.halfmove_clock < 60 && best_score > -INF {
            let bound = if best_score <= orig_alpha {
                BOUND_UPPER
            } else if best_score >= beta {
                BOUND_LOWER
            } else {
                BOUND_EXACT
            };

            // Update Static Eval Correction History on reliable quiet bounds
            if !in_capture
                && best_score.abs() < TB_BOUND
                && !best_move.is_capture()
                && (bound == BOUND_EXACT
                    || (bound == BOUND_LOWER && best_score > static_eval)
                    || (bound == BOUND_UPPER && best_score < static_eval))
            {
                self.update_corr(board, men_hash, best_score - raw_eval, depth);
            }

            self.tt.store(
                hash,
                score_to_tt(best_score, ply),
                cached_eval_i16,
                Some(best_move),
                depth,
                bound,
            );
        }

        best_score
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::pdn_to_bit;

    fn mask_of(pdns: &[u8]) -> u64 {
        pdns.iter().fold(0u64, |acc, &p| acc | (1u64 << pdn_to_bit(p)))
    }

    #[test]
    fn finds_winning_endgame_cleanly() {
        let b = Board {
            black: mask_of(&[10, 15]),
            white: mask_of(&[28]),
            kings: mask_of(&[10, 15, 28]),
            stm: Color::Black,
            halfmove_clock: 0,
        };
        let mut eng = Engine::new_no_tb(4);
        let hist = vec![compute_hash(&b)];
        let res = eng.search(&b, &hist, 150, false, true);
        assert!(res.best_move.is_some());
        assert!(res.score > 50);
    }

    #[test]
    fn stalemate_before_40_move_draw() {
        let b = Board {
            black: mask_of(&[28]),
            white: mask_of(&[32]),
            kings: 0,
            stm: Color::Black,
            halfmove_clock: 80,
        };
        let mut eng = Engine::new_no_tb(4);
        let hist = vec![compute_hash(&b)];
        let res = eng.search(&b, &hist, 100, false, true);
        assert!(res.best_move.is_none());
        assert_eq!(res.score, -MATE);
    }

    #[test]
    fn repetition_needs_threefold_preroot_but_twofold_in_tree() {
        let mut eng = Engine::new_no_tb(4);
        let root = 900u64;
        let h = 4242u64;
        let stop = AtomicBool::new(false);
        let shared = AtomicU64::new(0);
        let mut s = Searcher::new(
            0,
            &eng.tt,
            &eng.tb,
            &eng.egdb,
            6,
            255,
            true,
            0,
            None,
            u64::MAX,
            None,
            &mut eng.workers[0],
            Instant::now() + Duration::from_secs(5),
            &stop,
            &shared,
            vec![h, 11, h, 33, root],
            0,
        );
        // Return to H after 4 plies: H seen twice pre-root + current = 3-fold.
        s.rep_stack.extend([1, 2, 3, h]);
        assert!(s.is_repetition(40));

        // Fresh stack whose pre-root history has H only once: returning to H
        // is merely the 2nd occurrence, not a draw.
        s.rep_stack = vec![h, 11, 22, 33, root];
        s.root_rep_idx = s.rep_stack.len() - 1;
        s.rep_stack.extend([1, 2, 3, h]);
        assert!(!s.is_repetition(40));

        // Returning to the root position inside the tree is a 2-fold draw.
        s.rep_stack = vec![99, 88, 77, 66, root];
        s.root_rep_idx = s.rep_stack.len() - 1;
        s.rep_stack.extend([1, 2, 3, root]);
        assert!(s.is_repetition(40));
    }

    #[test]
    fn swindle_generation_entries_rejected_in_normal_tb_mode() {
        let mut eng = Engine::new_no_tb(1);
        let stop = AtomicBool::new(false);
        let shared = AtomicU64::new(0);
        let swindle_gen = eng.tt.generation();
        let swindle_gens = 1u64 << swindle_gen;
        eng.tt.new_generation(); // move to next generation

        let s = Searcher::new(
            0,
            &eng.tt,
            &eng.tb,
            &eng.egdb,
            6,
            255,
            true, // normal TB mode (tb_cut_draws = true)
            swindle_gens,
            None,
            u64::MAX,
            None,
            &mut eng.workers[0],
            Instant::now() + Duration::from_secs(5),
            &stop,
            &shared,
            vec![1],
            0,
        );

        let swindle_hit = TTProbe {
            score: 180,
            eval: 180,
            best_from: 0,
            best_to: 4,
            cap_count: 0,
            has_move: true,
            depth_frac: 10 * ONE_PLY,
            bound: BOUND_EXACT,
            generation: swindle_gen,
        };
        assert!(!s.can_use_tt_entry(&swindle_hit, 6, 6));
        assert!(s.can_use_tt_entry(&swindle_hit, 7, 6)); // > max_tb unaffected

        let clean_hit = TTProbe {
            generation: eng.tt.generation(),
            ..swindle_hit
        };
        assert!(s.can_use_tt_entry(&clean_hit, 6, 6));
    }

    #[test]
    fn lazy_accumulator_matches_refresh() {
        // Deterministic non-trivial net: pattern-filled FT/output weights.
        let mut net = Box::new(Network {
            ft_weights: [[0; 256]; 512],
            ft_biases: [0; 256],
            out_weights: [[0; 512]; 8],
            out_biases: [0; 8],
            out_opp_weights: [0; 8],
        });
        for i in 0..512 {
            for j in 0..256 {
                net.ft_weights[i][j] = (((i * 31 + j * 17) % 11) as i32 - 5) as i16;
            }
        }
        for j in 0..256 {
            net.ft_biases[j] = ((j % 7) as i16) - 3;
        }
        for b in 0..8 {
            for j in 0..512 {
                net.out_weights[b][j] = (((b * 13 + j * 7) % 9) as i32 - 4) as i16;
            }
            net.out_biases[b] = (b as i32) * 100 - 350;
            net.out_opp_weights[b] = (b as i32) * 40 - 140;
        }

        let mut eng = Engine::new_no_tb(4);
        let stop = AtomicBool::new(false);
        let shared = AtomicU64::new(0);
        let mut s = Searcher::new(
            0,
            &eng.tt,
            &eng.tb,
            &eng.egdb,
            6,
            255,
            true,
            0,
            Some(&net),
            u64::MAX,
            None,
            &mut eng.workers[0],
            Instant::now() + Duration::from_secs(5),
            &stop,
            &shared,
            vec![1],
            0,
        );

        // Start/resets include a White-to-move board with kings: stack[0].board
        // defaults to EMPTY (Black, kings=0), which must not leak into apply_move.
        let white_kings_board = Board {
            black: mask_of(&[10, 14]),
            white: mask_of(&[22, 23]),
            kings: mask_of(&[10, 22]),
            stm: Color::White,
            halfmove_clock: 5,
        };
        let mut board = white_kings_board;
        s.acc_stack[0].refresh(&net, &board);
        s.stack[0].board = board;
        s.stack[0].acc_valid = true;
        let mut ply = 0usize;
        let mut rng = 0xABCD_EF01u64;
        for step in 0..300 {
            let moves = crate::movegen::generate_moves_search(&board);
            if moves.is_empty() || ply >= 40 {
                board = if step % 2 == 0 {
                    white_kings_board
                } else {
                    Board::new()
                };
                ply = 0;
                s.acc_stack[0].refresh(&net, &board);
                for e in s.stack.iter_mut() {
                    e.acc_valid = false;
                }
                s.stack[0].board = board;
                s.stack[0].acc_valid = true;
                continue;
            }
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
            let mv = moves.as_slice()[(rng >> 33) as usize % moves.len()];
            let next = board.make_move(mv);
            s.set_child_lazy(&next, mv, ply);
            ply += 1;
            board = next;
            if step % 3 == 0 {
                let lazy = s.eval_ply(&board, ply);
                let fresh = net.evaluate_board(&board);
                assert_eq!(lazy, fresh, "lazy accumulator drift at ply {ply}");
            }
        }
    }

    #[test]
    fn iterative_deepening_initializes_root_stack_entry() {
        // Regression test: run_iterative_deepening must set stack[0].board/acc_valid
        // to the root board (White to move, kings present). With EMPTY defaults the
        // lazy accumulator walk would apply the first move against a phantom
        // Black/no-kings board and corrupt every deeper accumulator.
        let mut net = Box::new(Network {
            ft_weights: [[0; 256]; 512],
            ft_biases: [0; 256],
            out_weights: [[0; 512]; 8],
            out_biases: [0; 8],
            out_opp_weights: [0; 8],
        });
        for i in 0..512 {
            for j in 0..256 {
                net.ft_weights[i][j] = (((i * 31 + j * 17) % 11) as i32 - 5) as i16;
            }
        }
        let board = Board {
            black: mask_of(&[10, 14]),
            white: mask_of(&[22, 23]),
            kings: mask_of(&[10, 22]),
            stm: Color::White,
            halfmove_clock: 5,
        };
        let mut eng = Engine::new_no_tb(4);
        let stop = AtomicBool::new(false);
        let shared = AtomicU64::new(0);
        let default_move = crate::movegen::generate_moves_search(&board).as_slice()[0];
        let mut s = Searcher::new(
            0,
            &eng.tt,
            &eng.tb,
            &eng.egdb,
            6,
            255,
            true,
            0,
            Some(&net),
            u64::MAX,
            None,
            &mut eng.workers[0],
            Instant::now() + Duration::from_millis(250),
            &stop,
            &shared,
            vec![compute_hash(&board)],
            0,
        );
        run_iterative_deepening(
            &mut s,
            &board,
            compute_hash(&board),
            compute_men_hash(&board),
            default_move,
            Instant::now(),
            false,
        );
        assert!(s.stack[0].acc_valid);
        assert_eq!(s.stack[0].board, board);
    }

    #[test]
    fn lazy_smp_multi_thread_search_runs_cleanly() {
        let b = Board::new();
        let mut eng = Engine::new_no_tb(4);
        eng.set_threads(2);
        let hist = vec![compute_hash(&b)];
        let res = eng.search(&b, &hist, 100, false, false);
        assert!(res.best_move.is_some());
        assert!(res.depth >= 1);
        assert!(res.nodes > 0);
    }
}
