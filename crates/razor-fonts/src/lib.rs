//! The fonts Razor draws text with, in one place so the renderer (razor-render, which draws
//! titles) and the template measurer (razor-templates, which places them) always load the same
//! faces in the same order. Without that, a template sized with Anton would be drawn in a
//! fallback face and its text would spill out of its boxes.
//!
//! Load order (both crates, through `extra_dirs` and `BUNDLED`):
//! 1. The system fonts (`FontSystem::new`).
//! 2. `FONT_DIRS` that exist: SF Pro from `F:\Space\SF Pro Fonts` (Apple's license: local use
//!    only, never bundled).
//! 3. The folders in `RAZOR_FONT_DIRS` (`;` separated).
//! 4. `BUNDLED`: Anton and Barlow Condensed (SIL Open Font License, `assets/fonts/OFL.txt`),
//!    which the McKnight Mustangs templates use.
//!
//! No dependencies: callers hand the folders and bytes to their own font database
//! (`db.load_fonts_dir`, `db.load_font_data`).

/// Folders searched for extra fonts.
pub const FONT_DIRS: &[&str] = &[r"F:\Space\SF Pro Fonts"];

/// Fonts shipped inside the exe (SIL Open Font License, see `assets/fonts/OFL.txt`).
pub const BUNDLED: &[(&str, &[u8])] = &[
    ("Anton-Regular.ttf", include_bytes!("../../../assets/fonts/Anton-Regular.ttf")),
    ("BarlowCondensed-Medium.ttf", include_bytes!("../../../assets/fonts/BarlowCondensed-Medium.ttf")),
    ("BarlowCondensed-SemiBold.ttf", include_bytes!("../../../assets/fonts/BarlowCondensed-SemiBold.ttf")),
    ("BarlowCondensed-Bold.ttf", include_bytes!("../../../assets/fonts/BarlowCondensed-Bold.ttf")),
    ("BarlowCondensed-ExtraBold.ttf", include_bytes!("../../../assets/fonts/BarlowCondensed-ExtraBold.ttf")),
];

/// Families in `BUNDLED`.
pub const BUNDLED_FAMILIES: &[&str] = &["Anton", "Barlow Condensed"];

/// The extra font folders to load after the system fonts, in order: `FONT_DIRS` that exist,
/// then `RAZOR_FONT_DIRS`.
pub fn extra_dirs() -> Vec<String> {
    let mut dirs: Vec<String> = FONT_DIRS.iter().filter(|d| std::path::Path::new(d).is_dir()).map(|d| d.to_string()).collect();
    if let Ok(extra) = std::env::var("RAZOR_FONT_DIRS") {
        dirs.extend(extra.split(';').filter(|s| !s.is_empty()).map(str::to_string));
    }
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_fonts_are_real_font_files() {
        for (name, data) in BUNDLED {
            // TrueType files start with 0x00010000 or "true"; OpenType CFF with "OTTO".
            let magic = &data[..4];
            assert!(magic == [0, 1, 0, 0] || magic == b"true" || magic == b"OTTO", "{name}: {magic:?}");
            assert!(data.len() > 10_000, "{name} is {} bytes", data.len());
        }
    }
}
