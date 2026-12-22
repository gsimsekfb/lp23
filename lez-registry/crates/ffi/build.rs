use std::{fs, path::Path};

fn main() {
    let crate_dir =
        std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set by cargo");
    let include_dir = Path::new(&crate_dir).join("include");
    fs::create_dir_all(&include_dir).expect("create include directory");
    cbindgen::generate(&crate_dir)
        .expect("cbindgen")
        .write_to_file(include_dir.join("registry_ffi.h"));
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=cbindgen.toml");
}
