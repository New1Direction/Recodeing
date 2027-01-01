//! Builds the C native layer (`native/`) and the C++ engine (`engine/`) and links them in.
//!
//! Every `.c` file under `native/src` and every `.cpp` file under `engine/src` is compiled; adding
//! a file needs no change here. Set `RECODE_NATIVE_SANITIZE=address,undefined` to build both with
//! sanitizers (the test binary then links the matching runtime).
#![expect(
    clippy::expect_used,
    reason = "a build script that cannot find its own folders should stop the build (AGENTS.md)"
)]

use std::path::{Path, PathBuf};

fn sources(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| path.extension().and_then(|e| e.to_str()) == Some(ext))
                .collect()
        })
        .unwrap_or_default();
    found.sort();
    found
}

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let root = manifest
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf();
    let native = root.join("native");
    let engine = root.join("engine");
    println!("cargo:rerun-if-changed={}", native.join("src").display());
    println!(
        "cargo:rerun-if-changed={}",
        native.join("include").display()
    );
    println!("cargo:rerun-if-changed={}", engine.join("src").display());
    println!(
        "cargo:rerun-if-changed={}",
        engine.join("include").display()
    );
    println!("cargo:rerun-if-env-changed=RECODE_NATIVE_SANITIZE");

    let sanitize = std::env::var("RECODE_NATIVE_SANITIZE")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let release = std::env::var("PROFILE")
        .map(|p| p == "release")
        .unwrap_or(false);

    // The engine is far too slow at -O0, so both libraries are always optimised.
    // Compile only C sources wrapped by recode-ffi (`tape.c` / `tape_json.c` are C-only test targets).
    let c_sources: Vec<PathBuf> = sources(&native.join("src"), "c")
        .into_iter()
        .filter(|p| {
            !matches!(
                p.file_name().and_then(|n| n.to_str()),
                Some("tape.c" | "tape_json.c")
            )
        })
        .collect();
    if !c_sources.is_empty() {
        let mut c = cc::Build::new();
        c.files(&c_sources)
            .include(native.join("include"))
            .include(native.join("src"))
            .std("c11")
            .opt_level(2)
            .warnings(true)
            .extra_warnings(true)
            .define("_GNU_SOURCE", None)
            .define("_DARWIN_C_SOURCE", None)
            .flag_if_supported("-fvisibility=hidden")
            .flag_if_supported("-Wno-deprecated-declarations");
        if release {
            c.define("NDEBUG", None);
        }
        if let Some(list) = &sanitize {
            c.flag(format!("-fsanitize={list}"))
                .flag("-fno-omit-frame-pointer")
                .flag("-g");
        }
        c.compile("recode_native");
    }

    // Compile only C++ units reachable from recode-ffi (omits unused `html*`, `patch`, `search_tree`).
    let cpp_sources: Vec<PathBuf> = sources(&engine.join("src"), "cpp")
        .into_iter()
        .filter(|p| {
            !matches!(
                p.file_name().and_then(|n| n.to_str()),
                Some("html.cpp" | "html_entities.cpp" | "search_tree.cpp" | "patch.cpp")
            )
        })
        .collect();
    if !cpp_sources.is_empty() {
        let mut cpp = cc::Build::new();
        cpp.cpp(true)
            .files(&cpp_sources)
            .include(engine.join("include"))
            .include(engine.join("src"))
            .std("c++20")
            .opt_level(2)
            .warnings(true)
            .extra_warnings(true)
            .flag_if_supported("-fno-rtti")
            .flag_if_supported("-fvisibility=hidden");
        if release {
            cpp.define("NDEBUG", None);
        }
        if let Some(list) = &sanitize {
            cpp.flag(format!("-fsanitize={list}"))
                .flag("-fno-omit-frame-pointer")
                .flag("-g");
        }
        if release && sanitize.is_none() && cpp_library_goes_in(&cpp) {
            cpp.cpp_link_stdlib_static(true);
        }
        cpp.compile("recode_engine");
    }

    if let Some(list) = &sanitize {
        link_sanitizer_runtimes(list);
    }
}

/// Whether the C++ library becomes part of a release build: on Linux with glibc, when the compiler has it
/// as an archive. A program that loads the system's copy at every start needs about 1.5 MB more memory.
///
/// # Limits
///
/// - Some systems keep the archive in a package of its own (`libstdc++-static` on Fedora). Without it the
///   program loads the system's copy.
/// - When `CXXSTDLIB` or `CXXSTDLIB_STATIC` is set, which the `cc` crate reads, that decides.
fn cpp_library_goes_in(cpp: &cc::Build) -> bool {
    let target = |name: &str| std::env::var(name).unwrap_or_default();
    if target("CARGO_CFG_TARGET_OS") != "linux" || target("CARGO_CFG_TARGET_ENV") != "gnu" {
        return false;
    }
    if std::env::vars_os().any(|(name, _)| name.to_string_lossy().contains("CXXSTDLIB")) {
        return false;
    }
    // The compiler answers with the whole path, or with the bare name when it has no such file.
    cpp.try_get_compiler()
        .ok()
        .and_then(|compiler| {
            let mut ask = compiler.to_command();
            ask.arg("-print-file-name=libstdc++.a").output().ok()
        })
        .is_some_and(|said| Path::new(String::from_utf8_lossy(&said.stdout).trim()).is_absolute())
}

/// rustc drives the linker in a way that makes clang skip the sanitizer runtime, so name it.
fn link_sanitizer_runtimes(list: &str) {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    for name in list.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if target_os == "macos" {
            let short = match name {
                "address" => "asan",
                "undefined" => "ubsan",
                "thread" => "tsan",
                other => other,
            };
            let file = format!("libclang_rt.{short}_osx_dynamic.dylib");
            let output = std::process::Command::new("clang")
                .arg(format!("-print-file-name={file}"))
                .output();
            if let Ok(output) = output {
                let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if Path::new(&path).is_absolute() {
                    println!("cargo:rustc-link-arg={path}");
                    if let Some(dir) = Path::new(&path).parent() {
                        println!("cargo:rustc-link-arg=-Wl,-rpath,{}", dir.display());
                    }
                }
            }
        } else {
            println!("cargo:rustc-link-arg=-fsanitize={name}");
        }
    }
}
