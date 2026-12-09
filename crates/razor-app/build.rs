//! Sets `razor_panels` when the panels agent's `src/panels/mod.rs` exists, so the shell hosts
//! `panels::all()` without a hand edit after the merge.

fn main() {
    println!("cargo::rustc-check-cfg=cfg(razor_panels)");
    println!("cargo::rerun-if-changed=src/panels");
    if std::path::Path::new("src/panels/mod.rs").exists() {
        println!("cargo::rustc-cfg=razor_panels");
    }
}
