//! Build script that generates the C ABI header (`registry_ffi.h`) into `OUT_DIR` via `cbindgen`.

use std::path::PathBuf;

fn main() {
    let crate_dir =
        std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set by cargo");
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR is set by cargo"));
    cbindgen::generate(&crate_dir)
        .expect("cbindgen")
        .write_to_file(out_dir.join("registry_ffi.h"));
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=cbindgen.toml");
    println!("cargo:rerun-if-changed=Cargo.toml");
}
