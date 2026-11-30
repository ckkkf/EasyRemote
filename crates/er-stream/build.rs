//! Compiles moonlight-common-c (and its enet / nanors submodules) into this
//! crate and generates Rust bindings from its public headers.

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
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest.join("../../third_party/moonlight-common-c");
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
        .flag_if_supported("-Wno-everything")
        // MSVC 默认按 C89 编 C 文件，moonlight-common-c 用了 C11 的 atomics
        // （stdatomic.h），不加这个就是
        // "#error: C atomics require C11 or later"。
        // flag_if_supported 在非 MSVC 平台上会被自动跳过。
        .flag_if_supported("/std:c11");

    if std::path::Path::new("/opt/homebrew/include/openssl/evp.h").exists() {
        build.include("/opt/homebrew/include");
    }

    let mut count = 0;
    for dir in ["src", "nanors", "nanors/deps/obl", "enet"] {
        for file in c_files(&root.join(dir)) {
            build.file(&file);
            count += 1;
        }
    }
    build.compile("moonlight_common");

    // Small C shim so the library's variadic log callback can be formatted.
    let mut shim = cc::Build::new();
    shim.file(manifest.join("csrc/log_shim.c")).warnings(false);
    shim.compile("er_stream_shim");

    // Bindings: generated from the real header so struct layouts always match
    // the compiled library instead of being hand-transcribed.
    let bindings = bindgen::Builder::default()
        .header(root.join("src/Limelight.h").to_string_lossy().to_string())
        .clang_arg(format!("-I{}", root.join("src").display()))
        .clang_arg(format!("-I{}", root.join("enet/include").display()))
        .clang_arg("-DUSE_OPENSSL")
        .allowlist_function("Li.*")
        .allowlist_type("(STREAM_CONFIGURATION|CONNECTION_LISTENER_CALLBACKS|DECODER_RENDERER_CALLBACKS|AUDIO_RENDERER_CALLBACKS|SERVER_INFORMATION|PSTREAM_CONFIGURATION|PCONNECTION_LISTENER_CALLBACKS|PDECODER_RENDERER_CALLBACKS|PAUDIO_RENDERER_CALLBACKS|PSERVER_INFORMATION|LI_.*|VIDEO_FORMAT_.*|AUDIO_CONFIGURATION|PDECODER_ATTRIBUTE|SOCKADDR.*)")
        .allowlist_var("LI_.*")
        .layout_tests(false)
        .generate_comments(false)
        .generate()
        .expect("bindgen failed; is libclang available?");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    bindings
        .write_to_file(out.join("bindings.rs"))
        .expect("cannot write bindings");

    if std::path::Path::new("/opt/homebrew/lib").exists() {
        println!("cargo:rustc-link-search=native=/opt/homebrew/lib");
    }
    println!("cargo:rustc-link-lib=dylib=crypto");
    // Vendored sources are compiled here, so a change to any of them must
    // rebuild this crate; without these lines a patched upstream is silently
    // ignored.
    println!("cargo:rerun-if-changed={}", root.join("src").display());
    println!("cargo:rerun-if-changed={}", root.join("enet").display());
    println!("cargo:rerun-if-changed={}", root.join("nanors").display());
    println!("cargo:rerun-if-changed=csrc");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:warning=compiled {count} C files and generated bindings");
}
