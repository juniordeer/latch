//! Link-time glue for the optional Cohere Transcribe speech build.
//!
//! `cohere-transcribe-rs`'s MLX backend statically links MLX C++ code that
//! references Apple's `___isPlatformVersionAtLeast` builtin. The dependency's
//! build script emits `cargo:rustc-link-arg=libclang_rt.osx.a`, but link args
//! from a dependency do not propagate to a downstream binary. Mirror that link
//! argument here for `latch-app`, locating compiler-rt through Xcode's clang.

use std::path::{Path, PathBuf};
use std::process::Command;

fn find_tool(name: &str) -> Option<String> {
    let out = Command::new("xcrun")
        .args(["--sdk", "macosx", "--find", name])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!path.is_empty()).then_some(path)
}

fn clang_package(name: &str, clang: &str) -> Option<PathBuf> {
    let out = Command::new(clang)
        .args(["--print-file-name", name])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let path = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    (path.is_absolute() && path.is_file()).then_some(path)
}

fn compiler_rt(clang: &str) -> Option<PathBuf> {
    if let Some(path) = clang_package("libclang_rt.osx.a", clang) {
        return Some(path);
    }
    let out = Command::new(clang)
        .arg("--print-resource-dir")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let resource_dir = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    for relative in ["lib/darwin/libclang_rt.osx.a", "lib/libclang_rt.osx.a"] {
        let candidate = resource_dir.join(relative);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn main() {
    println!("cargo:rerun-if-env-changed=DEVELOPER_DIR");
    println!("cargo:rerun-if-env-changed=SDKROOT");

    if std::env::var_os("CARGO_FEATURE_SPEECH").is_none() {
        return;
    }
    let target = std::env::var("TARGET").unwrap_or_default();
    if !target.contains("apple-darwin") {
        return;
    }

    let clang = find_tool("clang").unwrap_or_else(|| "clang".to_string());
    let Some(archive) = compiler_rt(&clang) else {
        panic!(
            "speech build: could not locate Apple's compiler-rt archive \
             (libclang_rt.osx.a) via {clang}. Install full Xcode, select it with \
             xcode-select, and run `xcodebuild -downloadComponent MetalToolchain`."
        );
    };
    if !Path::new(&archive).is_file() {
        panic!(
            "speech build: compiler-rt archive not found at {}",
            archive.display()
        );
    }
    println!("cargo:rustc-link-arg={}", archive.display());
    println!("cargo:rerun-if-changed={}", archive.display());
    // Keep clang's location visible in verbose build logs for debugging.
    println!(
        "cargo:warning=speech link: using compiler-rt {}",
        archive.display()
    );
}
