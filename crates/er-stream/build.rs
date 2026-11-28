//! Compiles moonlight-common-c (and its enet / nanors submodules) into this
//! crate, so the GameStream client protocol is part of the EasyRemote build.

use std::path::PathBuf;

fn c_files(dir: &PathBuf) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("c") {
            out.push(path);
        }
    }
    out.sort();
    out
}

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../third_party/moonlight-common-c");
    if !root.join("src").exists() {
        panic!("moonlight-common-c is not vendored; run scripts/vendor_upstreams.sh");
    }

    let mut build = cc::Build::new();
    build
        .include(root.join("src"))
        .include(root.join("enet/include"))
        .include(root.join("nanors"))
        .include(root.join("nanors/deps"))
        .include(root.join("nanors/deps/obl"))
        .define("USE_OPENSSL", None)
        .warnings(false)
        .flag_if_supported("-Wno-everything");

    // OpenSSL lives in the Homebrew prefix on macOS.
    if let Ok(prefix) = std::env::var("OPENSSL_PREFIX") {
        build.include(format!("{prefix}/include"));
    } else if std::path::Path::new("/opt/homebrew/include/openssl/evp.h").exists() {
        build.include("/opt/homebrew/include");
    }

    let mut count = 0;
    for file in c_files(&root.join("src")) {
        build.file(&file);
        count += 1;
    }
    for file in c_files(&root.join("nanors")) {
        build.file(&file);
        count += 1;
    }
    for file in c_files(&root.join("nanors/deps/obl")) {
        build.file(&file);
        count += 1;
    }
    for file in c_files(&root.join("enet")) {
        build.file(&file);
        count += 1;
    }
    build.compile("moonlight_common");

    if std::path::Path::new("/opt/homebrew/lib").exists() {
        println!("cargo:rustc-link-search=native=/opt/homebrew/lib");
    }
    println!("cargo:rustc-link-lib=dylib=crypto");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:warning=compiled {count} C files from moonlight-common-c");
}
