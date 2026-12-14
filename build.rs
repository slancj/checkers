use std::path::PathBuf;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(has_embedded_nnue)");
    println!("cargo:rerun-if-changed=nets/nnue.bin");
    if PathBuf::from("nets/nnue.bin").exists() {
        println!("cargo:rustc-cfg=has_embedded_nnue");
    }
}
