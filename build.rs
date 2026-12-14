use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=vendor/egdb");
    println!("cargo:rustc-check-cfg=cfg(has_embedded_nnue)");
    println!("cargo:rerun-if-changed=nets/nnue.bin");
    if PathBuf::from("nets/nnue.bin").exists() {
        println!("cargo:rustc-cfg=has_embedded_nnue");
    }

    // Cake EGDB C++ driver is opt-in (`--features cake-egdb`); the default
    // build is pure Rust and skips compiling/linking vendor/egdb entirely.
    if env::var_os("CARGO_FEATURE_CAKE_EGDB").is_none() {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let srcs = [
        "vendor/egdb/egdb_cake.cpp",
        "vendor/egdb/egdb_common.cpp",
        "vendor/egdb/bitboard_convert.cpp",
        "vendor/egdb/crc.cpp",
        "vendor/egdb/bicoef.cpp",
        "vendor/egdb/pext.cpp",
        "vendor/egdb/reverse.cpp",
        "vendor/egdb/indexing.cpp",
        "vendor/egdb/bitcount.cpp",
        "vendor/egdb/instruction_set.cpp",
        "vendor/egdb/rle_tables.cpp",
        "vendor/egdb/egdb_ffi.cpp",
    ];

    let mut objs = Vec::with_capacity(srcs.len());
    for src in &srcs {
        let stem = PathBuf::from(src)
            .file_stem()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let obj = out_dir.join(format!("{stem}.o"));
        let status = Command::new("g++")
            .args([
                "-O3",
                "-std=c++17",
                "-fpermissive",
                "-fPIC",
                "-include",
                "vendor/egdb/linux_shim/windows.h",
                "-Ivendor/egdb/linux_shim",
                "-Ivendor/egdb",
                "-c",
                src,
                "-o",
            ])
            .arg(&obj)
            .status()
            .expect("failed to invoke g++");
        assert!(status.success(), "g++ failed compiling {src}");
        objs.push(obj);
    }

    let lib = out_dir.join("libegdb.a");
    let status = Command::new("ar")
        .arg("rcs")
        .arg(&lib)
        .args(&objs)
        .status()
        .expect("failed to invoke ar");
    assert!(status.success(), "ar failed creating libegdb.a");

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=egdb");
    println!("cargo:rustc-link-lib=stdc++");
}
