//! Embeds the app icon, the .razorproj project icon and the version info into Razor.exe, and sets
//! `razor_panels` when the panels agent's `src/panels/mod.rs` exists so the shell hosts
//! `panels::all()` without a hand edit.
//!
//! Icon group 1 is the app icon (Explorer, taskbar, Start menu, Alt+Tab).
//! Icon group 2 is the .razorproj document icon; the installer points the file
//! association at it as `Razor.exe,-2`.
//!
//! On the GNU toolchain winresource runs `windres` and `ar` from PATH. The
//! WinLibs copies in F:\Space\WinLibs\mingw64\bin are put on PATH by
//! F:\Space\Razor\Toolchain\env.sh (lowcargo.sh sources it). Set WINDRES or AR
//! to use other ones. If the resource compiler is missing the build still
//! succeeds with a warning and the exe just has no icon;
//! packaging/build-release.sh refuses to ship an exe like that.

use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));

    // Panels from the panels agent, picked up when they exist.
    println!("cargo::rustc-check-cfg=cfg(razor_panels)");
    println!("cargo:rerun-if-changed=src/panels");
    if manifest_dir.join("src").join("panels").join("mod.rs").exists() {
        println!("cargo:rustc-cfg=razor_panels");
    }

    let app_dir = manifest_dir.join("..").join("..").join("assets").join("app");
    let app_icon = app_dir.join("razor.ico");
    let project_icon = app_dir.join("razor-project.ico");

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", app_icon.display());
    println!("cargo:rerun-if-changed={}", project_icon.display());
    println!("cargo:rerun-if-env-changed=WINDRES");
    println!("cargo:rerun-if-env-changed=AR");

    // build.rs runs on the host, so check the target, not cfg!(windows).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    // windres reads the generated .rc file; forward slashes keep backslashes
    // in Windows paths from being read as escapes.
    let rc_path = |p: &PathBuf| p.to_string_lossy().replace('\\', "/");

    let mut res = winresource::WindowsResource::new();
    res.set_icon_with_id(&rc_path(&app_icon), "1")
        .set_icon_with_id(&rc_path(&project_icon), "2")
        .set("ProductName", "Razor")
        // FileDescription is the name Task Manager and the taskbar jump list show.
        .set("FileDescription", "Razor")
        .set("InternalName", "Razor")
        .set("OriginalFilename", "Razor.exe")
        .set("CompanyName", "Baron Gartner")
        .set("LegalCopyright", "Copyright 2026 Baron Gartner")
        .set("Comments", "Video editor with an Ask AI box that edits the timeline.")
        .set_language(0x0409);

    if let Err(e) = res.compile() {
        println!("cargo:warning=Razor.exe will have no icon or version info: resource compile failed: {e}");
    }
}
