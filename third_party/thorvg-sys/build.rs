use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let thorvg = manifest.join("thorvg");
    let src = thorvg.join("src");
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());

    fs::write(
        out_dir.join("config.h"),
        "\
#pragma once
#define THORVG_CAPI_BINDING_SUPPORT 1
#define THORVG_CPU_ENGINE_SUPPORT 1
#define THORVG_VERSION_STRING \"1.1.0\"
#define THORVG_LOTTIE_LOADER_SUPPORT 1
#define THORVG_PNG_LOADER_SUPPORT 1
",
    )
    .expect("write config.h");

    let mut sources = Vec::new();
    for dir in [
        "renderer",
        "renderer/cpu_engine",
        "common",
        "bindings/capi",
        "loaders/raw",
        "loaders/lottie",
        "loaders/png",
    ] {
        add_cpp(&mut sources, &src.join(dir));
    }
    sources.retain(|path| {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        name != "tvgLottieExpressions.cpp"
    });

    let mut build = cc::Build::new();
    build.cpp(true).std("c++14").warnings(false);
    build.define("_DEFAULT_SOURCE", None);
    build.define("TVG_STATIC", None);

    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_env == "msvc" {
        build.define("NOMINMAX", None);
        build.flag("/EHsc");
    } else {
        for flag in [
            "-fno-exceptions",
            "-fno-rtti",
            "-fno-stack-protector",
            "-fno-math-errno",
        ] {
            build.flag_if_supported(flag);
        }
    }

    build.include(&out_dir);
    build.include(thorvg.join("inc"));
    for dir in [
        "renderer",
        "renderer/cpu_engine",
        "common",
        "bindings/capi",
        "loaders/raw",
        "loaders/lottie",
        "loaders/lottie/rapidjson",
        "loaders/png",
    ] {
        build.include(src.join(dir));
    }
    for file in &sources {
        build.file(file);
    }
    build.compile("thorvg");

    let os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let vendor = env::var("CARGO_CFG_TARGET_VENDOR").unwrap_or_default();
    if vendor == "apple" || os == "freebsd" {
        println!("cargo:rustc-link-lib=dylib=c++");
    } else if os == "linux" || target_env == "gnu" {
        println!("cargo:rustc-link-lib=dylib=stdc++");
    }

    println!("cargo:rerun-if-changed=thorvg");
    println!("cargo:rerun-if-changed=build.rs");
}

fn add_cpp(out: &mut Vec<PathBuf>, dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "cpp") {
            out.push(path);
        }
    }
}
