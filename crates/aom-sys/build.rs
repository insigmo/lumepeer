//! Builds the vendored libaom (`libaom/`, release 3.15.1) as a static library
//! with its SIMD, encoder and decoder both, and the C shim over it (ADR 0141,
//! ADR 0162).
//!
//! For x86-64 and 64-bit Arm, on Windows, Linux and macOS: since ADR 0162
//! libaom is the one software video codec every build carries, the host's
//! encoder where it has no hardware one and the decoder worker's where a
//! guest's webview cannot decode AV1.
//!
//! The SIMD is not optional. A C-only build was timed at four to eight times
//! slower than the real one (docs/research/software-av1.md), and a software
//! encoder that is only fit to ship because it is fast must not be able to
//! come out slow without anyone noticing. On x86-64 that SIMD is nasm's, so a
//! build with no usable `nasm` stops here with the reason; on Arm it is NEON
//! intrinsics, which the compiler builds. Either way a build whose
//! configuration did not come out with those kernels and runtime CPU
//! detection stops right after libaom's own configure step.
//!
//! `NASM` may name the assembler to use; otherwise `nasm` is looked up on
//! `PATH`.
//!
//! libaom is built once and then reused (ADR 0184): what a build installs is
//! kept under `LUMEPEER_AOM_CACHE`, by default `~/.cargo/lumepeer-libaom`,
//! keyed on the vendored source, this script, the target, the C compiler and
//! nasm. Another worktree, profile or a `cargo clean` copies it from there
//! instead of compiling it again.
//!
//! All of it only with the `vendored` feature, which `lumepeer-media`'s
//! `encode-aom` turns on. Without it this script returns at once: the crate is
//! a workspace member, and `cargo build --workspace` must keep needing no
//! platform SDK, on every platform.

use std::collections::HashSet;
use std::env;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The oldest nasm libaom's configure step accepts (`cmake/aom_optimization.cmake`).
const NASM_MIN: (u32, u32) = (2, 14);

/// The processors libaom is built for here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cpu {
    X86_64,
    Arm64,
}

impl Cpu {
    /// `AOM_TARGET_CPU`'s name for it.
    const fn libaom_name(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Arm64 => "arm64",
        }
    }

    /// `CMAKE_OSX_ARCHITECTURES`' name for it.
    const fn apple_name(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Arm64 => "arm64",
        }
    }

    /// What libaom's `aom_config.h` has to say for this processor's kernels
    /// to be in the build.
    const fn wanted(self) -> &'static [&'static str] {
        match self {
            Self::X86_64 => &[
                "AOM_ARCH_X86_64 1",
                "HAVE_SSE2 1",
                "HAVE_SSSE3 1",
                "HAVE_SSE4_1 1",
                "HAVE_AVX2 1",
            ],
            Self::Arm64 => &["AOM_ARCH_AARCH64 1", "HAVE_NEON 1"],
        }
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=shim/aom_shim.c");
    // A directory: cargo watches every file under it.
    println!("cargo:rerun-if-changed=libaom");
    println!("cargo:rerun-if-env-changed=NASM");
    println!("cargo:rerun-if-env-changed=LUMEPEER_AOM_CACHE");

    if env::var_os("CARGO_FEATURE_VENDORED").is_none() {
        return;
    }

    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let cpu = match arch.as_str() {
        "x86_64" => Cpu::X86_64,
        "aarch64" => Cpu::Arm64,
        _ => panic!(
            "lumepeer-aom-sys is built for x86-64 and 64-bit Arm (ADR 0162); this target is \
             {arch}-{os}"
        ),
    };
    assert!(
        matches!(os.as_str(), "windows" | "linux" | "macos"),
        "lumepeer-aom-sys is built for Windows, Linux and macOS (ADR 0162); this target is \
         {arch}-{os}"
    );

    let (mut aom, assembler) = configure(cpu, &os);

    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap_or_default());
    let cached = cache_entry(&assembler);
    // Left by an earlier run, possibly with another generator, which CMake
    // refuses to configure over.
    for stale in ["build", "lib", "include"] {
        let _ = fs::remove_dir_all(out.join(stale));
    }
    let dst = match &cached {
        Some(entry) if entry.is_dir() => {
            copy_tree(entry, &out, &|_| true)
                .unwrap_or_else(|error| panic!("cannot copy {}: {error}", entry.display()));
            out
        }
        _ => aom.build(),
    };

    check_configuration(&dst.join("build").join("config").join("aom_config.h"), cpu);
    check_optimised(&dst.join("build").join("CMakeCache.txt"));
    // Only what passed both checks is kept.
    if let Some(entry) = cached.filter(|entry| !entry.is_dir())
        && let Err(error) = store(&dst, &entry)
    {
        println!(
            "cargo:warning=libaom was built but not cached in {}: {error}",
            entry.display()
        );
    }

    let include = dst.join("include");
    // Compiled before libaom is named, so a single-pass linker sees the shim
    // ask for libaom's symbols before it reaches the library that has them.
    cc::Build::new()
        .file("shim/aom_shim.c")
        .include(&include)
        .opt_level(2)
        .compile("aom_shim");
    println!(
        "cargo:rustc-link-search=native={}",
        dst.join("lib").display()
    );
    println!("cargo:rustc-link-lib=static=aom");
    if os == "linux" {
        println!("cargo:rustc-link-lib=dylib=m");
        println!("cargo:rustc-link-lib=dylib=pthread");
    }
    // DEP_AOM_INCLUDE / DEP_AOM_BUILD for a dependent that wants the headers,
    // or the assembled objects (ci/find-libaom-asm.py).
    println!("cargo:include={}", include.display());
    println!("cargo:build={}", dst.join("build").display());
}

/// libaom's configure settings for `cpu` on `os`, and what the assembler
/// it will use says it is (empty where there is none).
fn configure(cpu: Cpu, os: &str) -> (cmake::Config, String) {
    let mut aom = cmake::Config::new("libaom");
    // Always optimised, whatever the cargo profile: a debug libaom is far
    // too slow to test a realtime encoder against.
    aom.profile("Release")
        .define("AOM_TARGET_CPU", cpu.libaom_name())
        .define("CONFIG_RUNTIME_CPU_DETECT", "1")
        .define("CONFIG_REALTIME_ONLY", "1")
        .define("CONFIG_AV1_DECODER", "1")
        .define("CONFIG_LIBYUV", "0")
        .define("CONFIG_WEBM_IO", "0")
        .define("ENABLE_APPS", "0")
        .define("ENABLE_DOCS", "0")
        .define("ENABLE_EXAMPLES", "0")
        .define("ENABLE_TESTDATA", "0")
        .define("ENABLE_TESTS", "0")
        .define("ENABLE_TOOLS", "0")
        .define("CMAKE_INSTALL_LIBDIR", "lib");
    let mut assembler = String::new();
    if cpu == Cpu::X86_64 {
        let (nasm, version) = find_nasm();
        assembler = version;
        let nasm_dir = nasm.parent().map_or_else(PathBuf::new, Path::to_path_buf);
        // libaom's configure step drops any assembler it was handed when
        // ENABLE_NASM is on and runs its own `find_program(nasm $ENV{NASM_PATH})`,
        // so the one found above is passed the way it reads it.
        aom.define("ENABLE_NASM", "1").env("NASM_PATH", &nasm_dir);
    }
    if os == "linux" || os == "macos" {
        // Rust links position-independent executables; the assembly has to
        // be assembled for that too (`-DPIC`), not only the C.
        aom.define("CONFIG_PIC", "1");
    }
    if os == "macos" {
        // Both Mac rows build on Apple silicon, the x86-64 one for the other
        // processor: libaom picks its kernels from the processor CMake says
        // it targets, so that is named rather than left to the build
        // machine's own.
        aom.define("CMAKE_SYSTEM_NAME", "Darwin")
            .define("CMAKE_SYSTEM_PROCESSOR", cpu.libaom_name())
            .define("CMAKE_OSX_ARCHITECTURES", cpu.apple_name());
    }
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // With Visual Studio's generator the `cmake` crate sets
        // `CMAKE_<LANG>_FLAGS_RELEASE` itself, to the CRT switch and nothing
        // more, and CMake's `/O2 /Ob2 /DNDEBUG` are gone: libaom's C built
        // unoptimised with its asserts on, the encoder twice as slow as the
        // one measured (ADR 0146). Flags given here lead that list.
        aom.cflag("/O2 /Ob2 /DNDEBUG").cxxflag("/O2 /Ob2 /DNDEBUG");
    }
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
        && cpu == Cpu::X86_64
        && Command::new("ninja").arg("--version").output().is_ok()
    {
        // Visual Studio's generator compiles one library's files one after
        // another; Ninja compiles them on every core.
        aom.generator("Ninja");
    }
    (aom, assembler)
}

/// Where this exact libaom is kept, or `None` with no home directory.
fn cache_entry(assembler: &str) -> Option<PathBuf> {
    let root = env::var_os("LUMEPEER_AOM_CACHE").map_or_else(
        || {
            env::var_os("CARGO_HOME")
                .map(PathBuf::from)
                .or_else(|| env::home_dir().map(|home| home.join(".cargo")))
                .map(|cargo| cargo.join("lumepeer-libaom"))
        },
        |dir| Some(PathBuf::from(dir)),
    )?;
    let target = env::var("TARGET").unwrap_or_default();
    let mut key = DefaultHasher::new();
    target.hash(&mut key);
    assembler.hash(&mut key);
    // Asked for the same way whatever cargo's profile, so that debug and
    // release builds find one entry.
    let compiler = cc::Build::new().opt_level(2).debug(false).get_compiler();
    compiler.path().hash(&mut key);
    compiler.args().hash(&mut key);
    let mut banner = Command::new(compiler.path());
    if !compiler.is_like_msvc() {
        banner.arg("--version");
    }
    // cl.exe prints its version to stderr when run with nothing to do.
    let banner = banner.output().ok()?;
    (banner.stdout, banner.stderr).hash(&mut key);
    let mut sources = files(Path::new("libaom")).ok()?;
    sources.push(PathBuf::from("build.rs"));
    for path in sources {
        path.hash(&mut key);
        fs::read(&path).ok()?.hash(&mut key);
    }
    Some(root.join(format!("{target}-{:016x}", key.finish())))
}

/// Every file under `dir`, in a stable order.
fn files(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            found.extend(files(&path)?);
        } else {
            found.push(path);
        }
    }
    found.sort();
    Ok(found)
}

/// Copies the files of `from` that `wanted` accepts, at the same relative
/// paths under `to`.
fn copy_tree(from: &Path, to: &Path, wanted: &dyn Fn(&Path) -> bool) -> std::io::Result<()> {
    for path in files(from)? {
        let relative = path.strip_prefix(from).map_err(std::io::Error::other)?;
        if !wanted(relative) {
            continue;
        }
        let target = to.join(relative);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&path, &target)?;
    }
    Ok(())
}

/// Keeps what linking and the two CI checks read: the library, its headers,
/// the configuration and the objects nasm assembled. Written aside and renamed,
/// so a concurrent build never sees half an entry.
fn store(dst: &Path, entry: &Path) -> std::io::Result<()> {
    let asm: HashSet<String> = files(Path::new("libaom"))?
        .into_iter()
        .filter(|path| path.extension().is_some_and(|ext| ext == "asm"))
        .filter_map(|path| Some(path.file_stem()?.to_str()?.to_owned()))
        .collect();
    let staging = entry.with_extension(format!("tmp{}", std::process::id()));
    copy_tree(dst, &staging, &|path| {
        if path.starts_with("lib") || path.starts_with("include") {
            return true;
        }
        if path.ends_with("aom_config.h") || path.ends_with("CMakeCache.txt") {
            return true;
        }
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        [".asm.obj", ".asm.o", ".obj"]
            .iter()
            .any(|suffix| name.strip_suffix(suffix).is_some_and(|s| asm.contains(s)))
    })?;
    let renamed = fs::rename(&staging, entry);
    if renamed.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    // Another build that got there first left the same thing.
    if entry.is_dir() { Ok(()) } else { renamed }
}

/// The `nasm` to assemble libaom with and what it says it is, or a build
/// failure saying how to get one.
fn find_nasm() -> (PathBuf, String) {
    let candidate = env::var_os("NASM").map_or_else(
        || which("nasm").unwrap_or_else(|| PathBuf::from("nasm")),
        PathBuf::from,
    );
    let output = Command::new(&candidate).arg("-v").output();
    let version = match output {
        Ok(output) if output.status.success() => {
            String::from_utf8_lossy(&output.stdout).into_owned()
        }
        _ => panic!(
            "nasm not found (tried {}). libaom's x86 assembly is required, not optional \
             (ADR 0141): without it the encoder is several times slower and nothing would \
             say so. Install nasm {}.{} or newer — `apt install nasm`, `dnf install nasm`, \
             `choco install nasm` or `winget install NASM.NASM` — and put it on PATH, or \
             set NASM to its full path.",
            candidate.display(),
            NASM_MIN.0,
            NASM_MIN.1,
        ),
    };
    let found = parse_nasm_version(&version);
    assert!(
        found.is_some_and(|found| found >= NASM_MIN),
        "{} reports {:?}; libaom needs nasm {}.{} or newer (ADR 0141)",
        candidate.display(),
        version.trim(),
        NASM_MIN.0,
        NASM_MIN.1,
    );
    (candidate, version)
}

/// `(major, minor)` out of `NASM version 2.16.01 compiled on ...`.
fn parse_nasm_version(banner: &str) -> Option<(u32, u32)> {
    let rest = banner.split("version").nth(1)?.trim_start();
    let number: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let mut parts = number.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    Some((major, minor))
}

/// The first `name` on `PATH`, with the platform's executable suffix.
fn which(name: &str) -> Option<PathBuf> {
    let file = format!("{name}{}", env::consts::EXE_SUFFIX);
    env::split_paths(&env::var_os("PATH")?)
        .map(|dir| dir.join(&file))
        .find(|path| path.is_file())
}

/// Stops the build unless libaom configured itself for what was measured:
/// this processor's SIMD kernels compiled in and chosen at run time, the
/// realtime encoder and the decoder.
fn check_configuration(header: &Path, cpu: Cpu) {
    let config = std::fs::read_to_string(header)
        .unwrap_or_else(|error| panic!("cannot read libaom's {}: {error}", header.display()));
    let always = [
        "CONFIG_RUNTIME_CPU_DETECT 1",
        "CONFIG_REALTIME_ONLY 1",
        "CONFIG_AV1_DECODER 1",
    ];
    for wanted in cpu.wanted().iter().chain(&always) {
        assert!(
            config.contains(&format!("#define {wanted}")),
            "libaom configured without `{wanted}` ({}); the build would not be the one \
             ADR 0141 and ADR 0162 describe",
            header.display()
        );
    }
}

/// Stops the build unless libaom's C is compiled optimised and without its
/// asserts, as the measured one was (ADR 0146).
fn check_optimised(cache: &Path) {
    let text = std::fs::read_to_string(cache)
        .unwrap_or_else(|error| panic!("cannot read libaom's {}: {error}", cache.display()));
    let flags = text
        .lines()
        .find_map(|line| line.strip_prefix("CMAKE_C_FLAGS_RELEASE:"))
        .and_then(|rest| rest.split_once('='))
        .map_or("", |(_, value)| value);
    let has = |wanted: &[&str]| flags.split_whitespace().any(|flag| wanted.contains(&flag));
    assert!(
        has(&["/O2", "-O2", "-O3"]) && has(&["/DNDEBUG", "-DNDEBUG"]),
        "libaom's release C flags are `{flags}` ({}): not optimised, or with its asserts on. \
         The encoder would be about twice as slow as the one ADR 0141 measured.",
        cache.display()
    );
}
