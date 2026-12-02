use std::env;
use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;

fn main() {
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    if target_arch != "wasm32" {
        return;
    }
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let src = manifest_dir.join("../../api-dump.json");
    println!("cargo:rerun-if-changed={}", src.display());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let dst = out_dir.join("api-dump.json.gz");
    let raw = fs::read(&src).expect("failed to read workspace api-dump.json for wasm32 build");
    let file = File::create(&dst).expect("failed to create api-dump.json.gz");
    let mut enc = flate2::write::GzEncoder::new(file, flate2::Compression::best());
    enc.write_all(&raw).expect("failed to gzip api-dump.json");
    enc.finish().expect("failed to finish api-dump.json.gz");
}
