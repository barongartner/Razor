//! Razor's look. Near-neutral graphite so the grade isn't biased by the UI around the monitor,
//! with one warm accent: the yellow of the china marker film editors used to mark cuts on a
//! workprint. The playhead, selection, in/out and the active tool all wear that mark.
//!
//! Fonts: SF Pro Text for the UI (F:\Space\SF Pro Fonts) and Cascadia Mono for timecode, both
//! loaded at startup with egui's defaults kept as fallbacks.

use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Stroke, TextStyle, Vec2};
use razor_core::{ItemKind, Label, Stream};
use std::sync::Arc;

pub const BG0: Color32 = Color32::from_rgb(0x10, 0x11, 0x12);
pub const BG1: Color32 = Color32::from_rgb(0x17, 0x18, 0x1a);
pub const BG2: Color32 = Color32::from_rgb(0x1e, 0x1f, 0x22);
pub const BG3: Color32 = Color32::from_rgb(0x28, 0x29, 0x2d);
pub const BG4: Color32 = Color32::from_rgb(0x33, 0x35, 0x3a);
pub const LINE: Color32 = Color32::from_rgb(0x2c, 0x2e, 0x32);
pub const LINE_SOFT: Color32 = Color32::from_rgb(0x22, 0x23, 0x26);
pub const TEXT: Color32 = Color32::from_rgb(0xd8, 0xd9, 0xdb);
pub const TEXT_DIM: Color32 = Color32::from_rgb(0x8d, 0x90, 0x95);
pub const TEXT_FAINT: Color32 = Color32::from_rgb(0x5c, 0x5f, 0x65);
/// China marker yellow.
pub const ACCENT: Color32 = Color32::from_rgb(0xf0, 0xc2, 0x3c);
pub const ACCENT_DEEP: Color32 = Color32::from_rgb(0x8a, 0x6c, 0x1c);
pub const DANGER: Color32 = Color32::from_rgb(0xe0, 0x5a, 0x4e);
pub const OK: Color32 = Color32::from_rgb(0x6f, 0xbf, 0x86);
/// Snap indicator, distinct from the playhead.
pub const SNAP: Color32 = Color32::from_rgb(0xf4, 0xf4, 0xf0);

pub const VIDEO_CLIP: Color32 = Color32::from_rgb(0x3a, 0x52, 0x66);
pub const AUDIO_CLIP: Color32 = Color32::from_rgb(0x46, 0x5c, 0x44);
pub const TITLE_CLIP: Color32 = Color32::from_rgb(0x6a, 0x4a, 0x5d);
pub const NESTED_CLIP: Color32 = Color32::from_rgb(0x36, 0x60, 0x5c);
pub const GEN_CLIP: Color32 = Color32::from_rgb(0x58, 0x55, 0x44);
pub const ADJUST_CLIP: Color32 = Color32::from_rgb(0x55, 0x59, 0x60);

pub const MONO: &str = "mono";
pub const MEDIUM: &str = "medium";
pub const SEMIBOLD: &str = "semibold";

pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}
pub fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(MEDIUM.into()))
}
pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}
pub fn body(size: f32) -> FontId {
    FontId::proportional(size)
}

/// Clip body color for a label, or the item kind's color when unlabeled.
pub fn clip_color(kind: &ItemKind, label: Label) -> Color32 {
    if let Some(c) = label_color(label) {
        return muted(c);
    }
    match kind {
        ItemKind::Media { stream: Stream::Audio { .. }, .. } => AUDIO_CLIP,
        ItemKind::Media { .. } | ItemKind::Multicam { .. } => VIDEO_CLIP,
        ItemKind::Nested { .. } => NESTED_CLIP,
        ItemKind::Title(_) | ItemKind::Shape(_) => TITLE_CLIP,
        ItemKind::Generator(_) => GEN_CLIP,
        ItemKind::Adjustment => ADJUST_CLIP,
    }
}

/// Bright label swatch (markers, label menus). None for `Label::None`.
pub fn label_color(l: Label) -> Option<Color32> {
    Some(match l {
        Label::None => return None,
        Label::Red => Color32::from_rgb(0xd8, 0x55, 0x4c),
        Label::Orange => Color32::from_rgb(0xe0, 0x88, 0x3a),
        Label::Yellow => Color32::from_rgb(0xd9, 0xc2, 0x4a),
        Label::Green => Color32::from_rgb(0x6a, 0xb8, 0x5e),
        Label::Cyan => Color32::from_rgb(0x4c, 0xb8, 0xc2),
        Label::Blue => Color32::from_rgb(0x55, 0x86, 0xd6),
        Label::Purple => Color32::from_rgb(0x95, 0x6c, 0xd0),
        Label::Pink => Color32::from_rgb(0xd6, 0x6f, 0xa8),
        Label::Gray => Color32::from_rgb(0x8c, 0x8f, 0x94),
    })
}

/// Marker color: the label, or a cool teal so unlabeled markers never read as the playhead.
pub fn marker_color(l: Label) -> Color32 {
    label_color(l).unwrap_or(Color32::from_rgb(0x58, 0xc4, 0xb0))
}

pub const LABELS: [Label; 10] = [
    Label::None,
    Label::Red,
    Label::Orange,
    Label::Yellow,
    Label::Green,
    Label::Cyan,
    Label::Blue,
    Label::Purple,
    Label::Pink,
    Label::Gray,
];

/// A label swatch pushed down to clip-body brightness.
pub fn muted(c: Color32) -> Color32 {
    let k = 0.55;
    let g = 0.18;
    let f = |v: u8| ((v as f32 * k) + 255.0 * g * 0.25) as u8;
    Color32::from_rgb(f(c.r()), f(c.g()), f(c.b()))
}

pub fn lighten(c: Color32, k: f32) -> Color32 {
    let f = |v: u8| (v as f32 + (255.0 - v as f32) * k) as u8;
    Color32::from_rgba_unmultiplied(f(c.r()), f(c.g()), f(c.b()), c.a())
}

pub fn darken(c: Color32, k: f32) -> Color32 {
    let f = |v: u8| (v as f32 * (1.0 - k)) as u8;
    Color32::from_rgba_unmultiplied(f(c.r()), f(c.g()), f(c.b()), c.a())
}

pub fn alpha(c: Color32, a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (a.clamp(0.0, 1.0) * 255.0) as u8)
}

const SF_DIR: &str = r"F:\Space\SF Pro Fonts";

fn read_font(path: &str) -> Option<Arc<FontData>> {
    std::fs::read(path).ok().map(|b| Arc::new(FontData::from_owned(b)))
}

/// Which fonts loaded, for the About box.
#[derive(Clone, Debug, Default)]
pub struct FontReport {
    pub ui: String,
    pub mono: String,
}

pub fn install_fonts(ctx: &egui::Context) -> FontReport {
    let mut defs = FontDefinitions::default();
    let mut report = FontReport { ui: "egui default".into(), mono: "egui default".into() };
    let fallback_prop = defs.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let fallback_mono = defs.families.get(&FontFamily::Monospace).cloned().unwrap_or_default();

    let sf = |w: &str| read_font(&format!(r"{SF_DIR}\SF-Pro-Text-{w}.otf"));
    let (regular, med, semi) = (sf("Regular"), sf("Medium"), sf("Semibold"));
    let mut fam = |name: &str, data: Option<Arc<FontData>>, key: &str| -> Vec<String> {
        let mut list = Vec::new();
        if let Some(d) = data {
            defs.font_data.insert(key.to_string(), d);
            list.push(key.to_string());
        }
        let _ = name;
        list.extend(fallback_prop.iter().cloned());
        list
    };
    let reg_list = fam("regular", regular.clone(), "sf-text");
    let med_list = fam("medium", med.or(regular.clone()), "sf-text-medium");
    let semi_list = fam("semibold", semi.or(regular.clone()), "sf-text-semibold");
    if regular.is_some() {
        report.ui = "SF Pro Text".into();
    }
    defs.families.insert(FontFamily::Proportional, reg_list);
    defs.families.insert(FontFamily::Name(MEDIUM.into()), med_list);
    defs.families.insert(FontFamily::Name(SEMIBOLD.into()), semi_list);

    let mut mono_list = Vec::new();
    for (key, path) in [("cascadia", r"C:\Windows\Fonts\CascadiaMono.ttf"), ("fira-mono", r"C:\Windows\Fonts\FiraMono-Regular.ttf")] {
        if let Some(d) = read_font(path) {
            defs.font_data.insert(key.into(), d);
            mono_list.push(key.to_string());
            report.mono = if key == "cascadia" { "Cascadia Mono".into() } else { "Fira Mono".into() };
            break;
        }
    }
    mono_list.extend(fallback_mono);
    defs.families.insert(FontFamily::Monospace, mono_list);
    ctx.set_fonts(defs);
    report
}

pub fn apply(ctx: &egui::Context) {
    ctx.options_mut(|o| {
        o.zoom_with_keyboard = false;
    });
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Heading, FontId::new(14.0, FontFamily::Name(SEMIBOLD.into()))),
            (TextStyle::Body, FontId::proportional(12.5)),
            (TextStyle::Button, FontId::proportional(12.5)),
            (TextStyle::Small, FontId::proportional(10.5)),
            (TextStyle::Monospace, FontId::monospace(12.0)),
        ]
        .into();
        s.animation_time = 0.08;
        let sp = &mut s.spacing;
        sp.item_spacing = Vec2::new(6.0, 4.0);
        sp.button_padding = Vec2::new(7.0, 2.0);
        sp.interact_size = Vec2::new(36.0, 20.0);
        sp.menu_margin = Margin::same(5);
        sp.window_margin = Margin::same(8);
        sp.indent = 14.0;
        sp.slider_width = 120.0;
        sp.combo_height = 300.0;
        sp.menu_width = 220.0;

        let v = &mut s.visuals;
        v.dark_mode = true;
        v.override_text_color = None;
        v.panel_fill = BG1;
        v.window_fill = BG2;
        v.faint_bg_color = BG2;
        v.extreme_bg_color = BG0;
        v.text_edit_bg_color = Some(BG0);
        v.window_stroke = Stroke::new(1.0, LINE);
        v.window_corner_radius = CornerRadius::same(5);
        v.menu_corner_radius = CornerRadius::same(4);
        v.window_shadow = egui::Shadow { offset: [0, 6], blur: 18, spread: 0, color: Color32::from_black_alpha(120) };
        v.popup_shadow = egui::Shadow { offset: [0, 4], blur: 12, spread: 0, color: Color32::from_black_alpha(110) };
        v.hyperlink_color = ACCENT;
        v.selection.bg_fill = alpha(ACCENT, 0.30);
        v.selection.stroke = Stroke::new(1.0, ACCENT);
        v.warn_fg_color = ACCENT;
        v.error_fg_color = DANGER;
        v.striped = true;
        v.slider_trailing_fill = true;
        v.indent_has_left_vline = false;

        let w = &mut v.widgets;
        let r = CornerRadius::same(3);
        w.noninteractive.bg_fill = BG1;
        w.noninteractive.weak_bg_fill = BG1;
        w.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
        w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_DIM);
        w.noninteractive.corner_radius = r;
        w.inactive.bg_fill = BG3;
        w.inactive.weak_bg_fill = BG3;
        w.inactive.bg_stroke = Stroke::NONE;
        w.inactive.fg_stroke = Stroke::new(1.0, TEXT);
        w.inactive.corner_radius = r;
        w.hovered.bg_fill = BG4;
        w.hovered.weak_bg_fill = BG4;
        w.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x46, 0x48, 0x4e));
        w.hovered.fg_stroke = Stroke::new(1.0, Color32::WHITE);
        w.hovered.corner_radius = r;
        w.hovered.expansion = 0.0;
        w.active.bg_fill = Color32::from_rgb(0x3d, 0x3f, 0x45);
        w.active.weak_bg_fill = Color32::from_rgb(0x3d, 0x3f, 0x45);
        w.active.bg_stroke = Stroke::new(1.0, ACCENT_DEEP);
        w.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
        w.active.corner_radius = r;
        w.active.expansion = 0.0;
        w.open.bg_fill = BG4;
        w.open.weak_bg_fill = BG4;
        w.open.bg_stroke = Stroke::new(1.0, LINE);
        w.open.fg_stroke = Stroke::new(1.0, TEXT);
        w.open.corner_radius = r;
    });
}

/// Dock styling to match.
pub fn dock_style(style: &egui::Style) -> egui_dock::Style {
    let mut d = egui_dock::Style::from_egui(style);
    d.main_surface_border_stroke = Stroke::NONE;
    d.main_surface_border_rounding = CornerRadius::ZERO;
    d.dock_area_padding = None;
    d.separator.width = 3.0;
    d.separator.extra = 120.0;
    d.separator.color_idle = BG0;
    d.separator.color_hovered = ACCENT_DEEP;
    d.separator.color_dragged = ACCENT;
    d.tab_bar.bg_fill = BG0;
    d.tab_bar.height = 24.0;
    d.tab_bar.hline_color = BG0;
    d.tab_bar.corner_radius = CornerRadius::ZERO;
    d.tab.tab_body.bg_fill = BG1;
    d.tab.tab_body.stroke = Stroke::NONE;
    d.tab.tab_body.corner_radius = CornerRadius::ZERO;
    d.tab.tab_body.inner_margin = Margin::same(0);
    d.tab.active.bg_fill = BG1;
    d.tab.active.text_color = TEXT;
    d.tab.active.outline_color = BG1;
    d.tab.active.corner_radius = CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 };
    d.tab.inactive.bg_fill = BG0;
    d.tab.inactive.text_color = TEXT_FAINT;
    d.tab.inactive.outline_color = BG0;
    d.tab.focused.bg_fill = BG1;
    d.tab.focused.text_color = Color32::WHITE;
    d.tab.focused.outline_color = BG1;
    d.tab.hovered.bg_fill = BG2;
    d.tab.hovered.text_color = TEXT;
    d.tab.hovered.outline_color = BG2;
    d.tab.hline_below_active_tab_name = true;
    d.tab.tab_body.stroke = Stroke::NONE;
    d.buttons.close_tab_color = TEXT_FAINT;
    d.buttons.close_tab_active_color = TEXT;
    d.overlay.selection_color = alpha(ACCENT, 0.18);
    d
}
