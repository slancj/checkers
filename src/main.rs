mod board;
mod datagen;
mod egdb;
mod hce;
mod movegen;
mod nnue;
mod protocol;
mod search;
mod tb;
mod tt;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use board::Board;
use movegen::perft;
use protocol::EvalMode;

fn run_perft() {
    let b = Board::new();
    println!("{b}");

    let expected = [
        (1, 7u64),
        (2, 49),
        (3, 302),
        (4, 1_469),
        (5, 7_361),
        (6, 36_768),
        (7, 179_740),
        (8, 845_931),
        (9, 3_963_680),
        (10, 18_391_564),
        (11, 85_242_128),
    ];

    for (depth, want) in expected {
        let t0 = Instant::now();
        let got = perft(&b, depth);
        let secs = t0.elapsed().as_secs_f64();
        let nps = if secs > 0.0 {
            (got as f64 / secs) as u64
        } else {
            0
        };
        assert_eq!(got, want, "perft mismatch at depth {depth}");
        println!("perft({depth:2}) = {got:>10}  ({secs:.3}s, {nps} nps) OK");
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();

    let threads_flag: Option<usize> = args
        .iter()
        .position(|a| a == "--threads")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse().ok());

    let force_hce = args.iter().any(|a| a == "--hce");
    let eval_mode = if force_hce {
        EvalMode::Hce
    } else if let Some(p) = args
        .iter()
        .position(|a| a == "--nnue")
        .and_then(|i| args.get(i + 1))
    {
        EvalMode::File(PathBuf::from(p))
    } else {
        EvalMode::Auto
    };

    if let Some(pos) = args.iter().position(|a| a == "--datagen") {
        let out_path = PathBuf::from(args.get(pos + 1).expect("--datagen requires output path"));
        let opt = |name: &str| {
            args.iter()
                .position(|a| a == name)
                .and_then(|i| args.get(i + 1))
        };
        let positions: u64 = opt("--positions").and_then(|s| s.parse().ok()).unwrap_or(1_000_000);
        let nodes: u64 = opt("--nodes").and_then(|s| s.parse().ok()).unwrap_or(15_000);
        let seed: u64 = opt("--seed").and_then(|s| s.parse().ok()).unwrap_or(1);
        let threads: usize = opt("--threads")
            .and_then(|s| s.parse().ok())
            .or(threads_flag)
            .unwrap_or_else(|| {
                std::thread::available_parallelism()
                    .map(|n| n.get())
                    .unwrap_or(4)
            });
        let net = match &eval_mode {
            EvalMode::Hce => None,
            EvalMode::File(p) => Some(Arc::from(
                nnue::Network::load_file(p).expect("failed loading --nnue file"),
            )),
            EvalMode::Auto => nnue::Network::load_embedded().map(Arc::from),
        };
        datagen::run_datagen(&out_path, positions, nodes, threads, seed, net);
    } else if args.iter().any(|a| a == "--perft") {
        run_perft();
    } else if args.iter().any(|a| a == "--play") {
        protocol::run_interactive_play(threads_flag.unwrap_or(1), eval_mode);
    } else if let Some(pos) = args.iter().position(|a| a == "--gen-tb") {
        let max_pieces: u8 = args
            .get(pos + 1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(5);
        let max_dtc: u8 = args
            .iter()
            .position(|a| a == "--dtc")
            .and_then(|i| args.get(i + 1))
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| max_pieces.min(5));
        let threads: usize = threads_flag.unwrap_or_else(|| {
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
        });
        let dir = args
            .iter()
            .position(|a| a == "--tb-dir")
            .and_then(|i| args.get(i + 1))
            .map(PathBuf::from)
            .unwrap_or_else(tb::default_tb_dir);

        tb::generate_tablebase(&dir, max_pieces, max_dtc, threads);
    } else if args.iter().any(|a| a == "--verify-tb") {
        let dir = args
            .iter()
            .position(|a| a == "--tb-dir")
            .and_then(|i| args.get(i + 1))
            .map(PathBuf::from)
            .unwrap_or_else(tb::default_tb_dir);
        tb::verify_tablebase(&dir);
    } else {
        protocol::run_uci_loop(threads_flag.unwrap_or(1), eval_mode);
    }
}
