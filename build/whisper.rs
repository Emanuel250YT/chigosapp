//! Builds whisper.cpp (vendored in `third_party/whisper.cpp`, CPU only) and the small C++ shim the
//! app calls it through (`src/voice_note/whisper_shim.cpp`), as static libraries.
//!
//! No bindings are generated: the shim fills in whisper's parameter structs on the C++ side, so
//! the build needs no libclang. CMake runs with Ninja when it is on the PATH (CMake ships it):
//! the cmake crate names the newest Visual Studio generator, which older CMake releases refuse.

use std::path::{Path, PathBuf};

pub fn build() {
    let root = PathBuf::from(var("CARGO_MANIFEST_DIR"));
    let source = root.join("third_party").join("whisper.cpp");
    let shim = root.join("src").join("voice_note").join("whisper_shim.cpp");
    println!("cargo:rerun-if-changed={}", source.display());
    println!("cargo:rerun-if-changed={}", shim.display());

    // whisper.cpp's CMake writes a file into its source tree (the JavaScript bindings' version):
    // build a copy so the checkout stays clean. Unchanged files keep their time, so a rebuild
    // only compiles what changed.
    let out = PathBuf::from(var("OUT_DIR"));
    let copy = out.join("whisper.cpp");
    copy_dir(&source, &copy).expect("copy whisper.cpp into OUT_DIR");

    let arch = var("CARGO_CFG_TARGET_ARCH");
    let os = var("CARGO_CFG_TARGET_OS");
    let msvc = var("CARGO_CFG_TARGET_ENV") == "msvc";
    let mut config = cmake::Config::new(&copy);
    // Unoptimized whisper is unusably slow, so it is optimized in debug builds too.
    config
        .profile("Release")
        .define("BUILD_SHARED_LIBS", "OFF")
        .define("WHISPER_BUILD_TESTS", "OFF")
        .define("WHISPER_BUILD_EXAMPLES", "OFF")
        .define("WHISPER_BUILD_SERVER", "OFF")
        .define("WHISPER_SDL2", "OFF")
        .define("WHISPER_CURL", "OFF")
        .define("WHISPER_FFMPEG", "OFF")
        // No OpenMP: on Windows it would need vcomp140.dll next to the executable.
        .define("GGML_OPENMP", "OFF")
        .define("GGML_METAL", "OFF")
        .define("GGML_BLAS", "OFF")
        .define("GGML_ACCELERATE", "OFF")
        .define("GGML_CCACHE", "OFF")
        // Not tuned to the building machine: the executable may run on another computer.
        .define("GGML_NATIVE", "OFF");
    if arch == "x86_64" {
        // AVX2 and FMA (2013 on): the speech model is checked for them before it is loaded.
        config
            .define("GGML_AVX", "ON")
            .define("GGML_AVX2", "ON")
            .define("GGML_FMA", "ON")
            .define("GGML_F16C", "ON")
            .define("GGML_BMI2", "ON");
    }
    if msvc {
        config.cxxflag("/utf-8").cflag("/utf-8");
    }
    if has_ninja() {
        config.generator("Ninja");
    }
    let built = config.build();
    println!(
        "cargo:rustc-link-search=native={}",
        built.join("lib").display()
    );
    for lib in ["whisper", "ggml", "ggml-cpu", "ggml-base"] {
        println!("cargo:rustc-link-lib=static={lib}");
    }
    if os == "windows" {
        // ggml reads the processor's name from the registry.
        println!("cargo:rustc-link-lib=advapi32");
    }

    cc::Build::new()
        .cpp(true)
        .std("c++17")
        .file(&shim)
        .include(copy.join("include"))
        .include(copy.join("ggml").join("include"))
        .warnings(false)
        .compile("whisper_shim");
}

fn var(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

fn has_ninja() -> bool {
    std::process::Command::new("ninja")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            let same = std::fs::read(&target)
                .is_ok_and(|old| std::fs::read(entry.path()).is_ok_and(|new| new == old));
            if !same {
                std::fs::copy(entry.path(), &target)?;
            }
        }
    }
    Ok(())
}
