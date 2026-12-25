//! The app's build script. On Windows targets it embeds what tauri-build embedded in today's
//! `rustradar.exe` (plan stage 11, row P5; doc 07 §11.7, §13.1): the icon (`platform/icons/icon.ico`
//! as icon group 32512), the version information (from this crate's version, which `cargo xtask bump`
//! writes: item F5) and the application manifest (Common Controls 6, per-monitor-v2 DPI awareness, the
//! invoker's execution level), linked into the binaries only. The resources themselves are
//! `platform/windows/resources.rs`'s. For MSVC it also links the Visual C++ runtime statically, as
//! tauri-build does by default (`build.windows.staticVCRuntime`, its `static_vcruntime.rs`): today's
//! executable imports no `vcruntime140.dll`, only the Universal CRT that every Windows 10 has, so it
//! starts without the Visual C++ Redistributable installed (doc 07 §13.1 asked to decide this; the
//! answer is today's). The C++ dependencies (basisu) compiled `/MD` still import `msvcp140.dll` from
//! the redistributable, so the release build is made with `-C target-feature=+crt-static`, which links
//! every part's runtime statically; the hybrid is then left out (`cargo xtask package nsis msi`
//! refuses an executable that imports the redistributable's DLLs).
//!
//! On macOS it compiles the native interface (`platform/apple`, `platform/macos/Host.swift`) with the
//! system's `swiftc` into a static library linked into the app; `crates/app/src/native.rs` calls it.
//!
//! On every other target it does nothing, so Linux, Android and iOS builds compile no resource tool:
//! `embed-resource` (the crate tauri-winres compiles with) is a build dependency on Windows hosts only.
//! A Windows target built from another host (a cross check) compiles the script with `llvm-rc` when
//! there is one and the target is MSVC's, else leaves the resources out with a warning; the packages
//! are made on Windows, and `cargo xtask package nsis msi` refuses an executable without them.

#[path = "../../platform/windows/resources.rs"]
mod resources;

use std::env;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../platform/windows/resources.rs");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        windows_resources();
        // with `+crt-static` rustc links the whole C runtime statically already (and the C and C++
        // dependencies follow it, which the hybrid below cannot make them do)
        let crt_static = env::var("CARGO_CFG_TARGET_FEATURE").is_ok_and(|f| f.split(',').any(|f| f == "crt-static"));
        if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") && !crt_static {
            static_vc_runtime();
        }
    }
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        swift_interface();
    }
}

/// The SwiftUI interface as `librustradar_native.a`. The Swift runtime it needs is the system's
/// (`/usr/lib/swift`, in macOS since 10.14.4).
fn swift_interface() {
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR")).join("../../platform");
    let sources = ["apple/Model.swift", "apple/Theme.swift", "apple/Pieces.swift", "apple/Views.swift", "apple/Pages.swift", "macos/Host.swift"].map(|f| root.join(f));
    for source in &sources {
        println!("cargo:rerun-if-changed={}", source.display());
    }
    println!("cargo:rerun-if-env-changed=MACOSX_DEPLOYMENT_TARGET");
    let xcrun = |args: &[&str]| -> String {
        let out = std::process::Command::new("xcrun").args(args).output().unwrap_or_else(|e| panic!("xcrun (Xcode's command line tools): {e}"));
        assert!(out.status.success(), "xcrun {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).expect("a path").trim().to_owned()
    };
    // SDKROOT, as clang takes it: the command line tools alone cannot build SwiftUI on the 27.0 SDK
    println!("cargo:rerun-if-env-changed=SDKROOT");
    let swiftc = xcrun(&["--sdk", "macosx", "--find", "swiftc"]);
    let sdk = env::var("SDKROOT").unwrap_or_else(|_| xcrun(&["--sdk", "macosx", "--show-sdk-path"]));
    let arch = env::var("CARGO_CFG_TARGET_ARCH").expect("cargo sets the target's architecture").replace("aarch64", "arm64");
    // Packager.toml's minimum system version, which a release build passes on
    let system = env::var("MACOSX_DEPLOYMENT_TARGET").unwrap_or_else(|_| "11.0".to_owned());
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    let mut command = std::process::Command::new(&swiftc);
    command.args(["-emit-library", "-static", "-parse-as-library", "-swift-version", "5", "-module-name", "RustRadarNative", "-sdk", &sdk]);
    command.args(["-target", &format!("{arch}-apple-macosx{system}")]);
    command.args(if env::var("PROFILE").as_deref() == Ok("release") { ["-O", "-wmo"] } else { ["-Onone", "-DDEBUG"] });
    command.arg("-o").arg(out.join("librustradar_native.a")).args(&sources);
    let status = command.status().unwrap_or_else(|e| panic!("{swiftc}: {e}"));
    assert!(status.success(), "the native interface does not compile: {status}");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=rustradar_native");
    // where the libraries its objects ask for are found, now and when the app runs
    println!("cargo:rustc-link-search=native={sdk}/usr/lib/swift");
    if let Some(toolchain) = Path::new(&swiftc).parent().and_then(Path::parent) {
        println!("cargo:rustc-link-search=native={}", toolchain.join("lib/swift/macosx").display());
    }
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
    // `if #available` asks clang's runtime, which rustc's link leaves out
    println!("cargo:rustc-link-arg={}/lib/darwin/libclang_rt.osx.a", xcrun(&["--sdk", "macosx", "clang", "-print-resource-dir"]));
}

/// tauri-build 2.7.1's `static_vcruntime::build` (from ChrisDenton's static_vcruntime): the static
/// vcruntime and C runtime start-up (libvcruntime, libcmt) with the dynamic Universal CRT (ucrt), and an
/// empty `msvcrt.lib` first on the library path in place of the one rustc names.
fn static_vc_runtime() {
    let machine: &[u8] = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => &[0x64, 0x86],
        Ok("x86") => &[0x4C, 0x01],
        _ => return,
    };
    let bytes: &[u8] = &[
        1, 0, 94, 3, 96, 98, 60, 0, 0, 0, 1, 0, 0, 0, 0, 0, 132, 1, 46, 100, 114, 101, 99, 116, 118, 101, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 60, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 10, 16, 0, 46, 100, 114, 101, 99, 116, 118, 101, 0,
        0, 0, 0, 1, 0, 0, 0, 3, 0, 4, 0, 0, 0,
    ];
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    std::fs::write(out.join("msvcrt.lib"), [machine, bytes].concat()).unwrap_or_else(|e| panic!("msvcrt.lib: {e}"));
    println!("cargo:rustc-link-search=native={}", out.display());
    for lib in ["libvcruntimed.lib", "vcruntime.lib", "vcruntimed.lib", "libcmtd.lib", "msvcrt.lib", "msvcrtd.lib", "libucrt.lib", "libucrtd.lib"] {
        println!("cargo:rustc-link-arg=/NODEFAULTLIB:{lib}");
    }
    for lib in ["libcmt.lib", "libvcruntime.lib", "ucrt.lib"] {
        println!("cargo:rustc-link-arg=/DEFAULTLIB:{lib}");
    }
}

/// Writes the manifest and the resource script into `OUT_DIR` and has them compiled and linked.
fn windows_resources() {
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    let crate_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    // the app icon (platform/icons)
    let icon = crate_dir.join("../../platform/icons/icon.ico");
    println!("cargo:rerun-if-changed={}", icon.display());
    let icon = icon.canonicalize().unwrap_or_else(|e| panic!("{}: {e}", icon.display()));
    let version = env::var("CARGO_PKG_VERSION").expect("cargo sets CARGO_PKG_VERSION");

    let manifest = out.join("rustradar.manifest");
    write(&manifest, resources::MANIFEST);
    let script = resources::resource_script(&version, &text(&icon), &text(&manifest)).unwrap_or_else(|e| panic!("{e}"));
    let rc = out.join("rustradar.rc");
    write(&rc, &script);
    compile(&rc, &out);
}

fn write(path: &Path, contents: &str) {
    std::fs::write(path, contents).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
}

/// A path as the resource script names it (without the `\\?\` that `canonicalize` puts on Windows).
fn text(path: &Path) -> String {
    let path = path.to_str().unwrap_or_else(|| panic!("{}: not UTF-8", path.display()));
    path.strip_prefix(r"\\?\").unwrap_or(path).to_owned()
}

/// On a Windows host: `embed-resource`, which finds the Windows SDK's `rc.exe` (or MinGW's windres);
/// a resource that does not compile fails the build.
#[cfg(windows)]
fn compile(rc: &Path, _out: &Path) {
    embed_resource::compile(rc, embed_resource::NONE)
        .manifest_required()
        .unwrap_or_else(|e| panic!("the Windows resources (icon, version information, manifest): {e}"));
}

/// On another host: `llvm-rc` for an MSVC target, whose linker takes the `.res` as it is (the script
/// includes nothing, so it is not preprocessed).
#[cfg(not(windows))]
fn compile(rc: &Path, out: &Path) {
    let res = out.join("rustradar.res");
    let msvc = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let compiled = msvc
        && std::process::Command::new("llvm-rc")
            .args(["--no-preprocess", "/FO"])
            .arg(&res)
            .arg(rc)
            .status()
            .is_ok_and(|status| status.success());
    if compiled {
        println!("cargo:rustc-link-arg-bins={}", res.display());
    } else {
        println!(
            "cargo:warning=the Windows resources (icon, version information, manifest) are left out of this cross build: \
             compile it on Windows, or for an MSVC target with llvm-rc on the PATH"
        );
    }
}
