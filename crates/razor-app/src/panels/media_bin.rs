//! Media bin: a bins tree (nested bins, smart bins), a list or thumbnail view of the media in
//! the chosen bin, search, sorting, labels, ratings and notes, proxy and analysis status, and
//! import. Rows drag out as `MediaDrag` (onto the timeline, or onto a bin to move them);
//! double-click opens a clip in the source monitor. Files dropped from Explorer onto the bin
//! are imported.

use super::dialogs::{self, Pending};
use super::edit;
use super::analysis_status;
use super::hooks::Picture;
use super::style::{self, Icon, ROW_H};
use super::MediaDrag;
use crate::ctx::{AppCtx, Command};
use crate::panel::Panel;
use eframe::egui::{self, Color32, Id, Rect, Sense, Stroke, Ui, pos2, vec2};
use razor_core::*;
use std::collections::HashSet;
use std::path::PathBuf;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Folder {
    All,
    Bin(BinId),
    Smart(BinId),
    Builtin(Builtin),
}

/// Smart bins every project has.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Builtin {
    Video,
    Audio,
    Stills,
    Favorites,
    Rejects,
    Offline,
}

impl Builtin {
    const ALL: [Builtin; 6] = [Builtin::Video, Builtin::Audio, Builtin::Stills, Builtin::Favorites, Builtin::Rejects, Builtin::Offline];
    fn name(self) -> &'static str {
        match self {
            Builtin::Video => "Video",
            Builtin::Audio => "Audio",
            Builtin::Stills => "Stills",
            Builtin::Favorites => "Favorites",
            Builtin::Rejects => "Rejects",
            Builtin::Offline => "Offline",
        }
    }
    fn matches(self, m: &MediaItem) -> bool {
        match self {
            Builtin::Video => m.info.kind == MediaKind::Video,
            Builtin::Audio => m.info.kind == MediaKind::Audio,
            Builtin::Stills => m.info.kind == MediaKind::Image,
            Builtin::Favorites => m.rating == Rating::Favorite,
            Builtin::Rejects => m.rating == Rating::Reject,
            Builtin::Offline => m.offline,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum SortCol {
    Name,
    Duration,
    Resolution,
    Fps,
    Codec,
    Audio,
    Rating,
    Label,
    /// Offline first, then proxy state, then how much analysis is done.
    Status,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum View {
    List,
    Grid,
}

/// A bin being dragged onto another bin.
#[derive(Clone, Copy, Debug)]
struct BinDrag(BinId);

#[derive(Clone, PartialEq)]
struct RowsKey {
    revision: u64,
    folder: Folder,
    search: String,
    sort: SortCol,
    asc: bool,
}

pub struct MediaBin {
    view: View,
    folder: Folder,
    search: String,
    sort: SortCol,
    asc: bool,
    thumb: f32,
    /// Indices into `project.media` for the current folder, search and sort.
    rows: Vec<usize>,
    key: Option<RowsKey>,
    anchor: Option<MediaId>,
    renaming_bin: Option<(BinId, String)>,
    renaming_media: Option<(MediaId, String)>,
    collapsed: HashSet<BinId>,
    import: Option<Pending<Vec<PathBuf>>>,
    acts: Vec<Act>,
    /// Footage search mode (dialogs/search.rs): what's on screen or said.
    footage: crate::dialogs::search::BinSearch,
    /// Sequences and adjustment layers, listed above the media in the All view.
    project_items: super::bin_project::ProjectItems,
}

impl Default for MediaBin {
    fn default() -> Self {
        MediaBin {
            view: View::List,
            folder: Folder::All,
            search: String::new(),
            sort: SortCol::Name,
            asc: true,
            thumb: 132.0,
            rows: Vec::new(),
            key: None,
            anchor: None,
            renaming_bin: None,
            renaming_media: None,
            collapsed: HashSet::new(),
            import: None,
            acts: Vec::new(),
            footage: Default::default(),
            project_items: Default::default(),
        }
    }
}

enum Act {
    Select(Vec<MediaId>),
    Open(MediaId),
    Import(Vec<PathBuf>),
    NewBin(Option<BinId>),
    RenameBin(BinId, String),
    DeleteBin(BinId),
    MoveBin(BinId, Option<BinId>),
    MoveMedia(Vec<MediaId>, Option<BinId>),
    Label(Vec<MediaId>, Label),
    Rating(Vec<MediaId>, Rating),
    Notes(MediaId, edit::Change<String>),
    RenameMedia(MediaId, String),
    Remove(Vec<MediaId>),
    SaveSearch(String),
    Analyze(Vec<MediaId>, AnalysisKind),
    Proxy(Vec<MediaId>),
}

/// Sort and filter media into row indices. Pure, so it's testable and cacheable.
pub fn build_rows(p: &Project, folder: Folder, search: &str, sort: SortCol, asc: bool, out: &mut Vec<usize>) {
    out.clear();
    let search = search.trim();
    for (i, m) in p.media.iter().enumerate() {
        let in_folder = match folder {
            Folder::All => true,
            Folder::Bin(b) => m.bin == Some(b),
            Folder::Builtin(b) => b.matches(m),
            Folder::Smart(id) => p.smart_bins.iter().find(|s| s.id == id).map(|s| s.rule.matches(m, None)).unwrap_or(false),
        };
        if !in_folder {
            continue;
        }
        if !search.is_empty() && !ops::text_matches(search, &[&m.name, &m.notes, &m.path]) {
            continue;
        }
        out.push(i);
    }
    let media = &p.media;
    let res = |m: &MediaItem| m.info.display_size().map(|(w, h)| w as u64 * h as u64).unwrap_or(0);
    let fps = |m: &MediaItem| m.info.video.as_ref().map(|v| v.rate.fps()).unwrap_or(0.0);
    // Lowercased names and codecs once per rebuild, not twice per comparison (this runs on
    // every revision, every frame while a slider is dragged).
    let lower: Vec<String> = match sort {
        SortCol::Name => out.iter().map(|&i| media[i].name.to_lowercase()).collect(),
        SortCol::Codec => out.iter().map(|&i| media[i].info.video.as_ref().map(|v| v.codec.to_ascii_lowercase()).unwrap_or_default()).collect(),
        _ => Vec::new(),
    };
    let mut pos = vec![0usize; if lower.is_empty() { 0 } else { media.len() }];
    if !lower.is_empty() {
        for (k, &i) in out.iter().enumerate() {
            pos[i] = k;
        }
    }
    let ach = |m: &MediaItem| m.info.audio.first().map(|a| a.channels as u32 * 1_000_000 + a.sample_rate).unwrap_or(0);
    let rating = |m: &MediaItem| match m.rating {
        Rating::Favorite => 0,
        Rating::None => 1,
        Rating::Reject => 2,
    };
    out.sort_by(|&a, &b| {
        let (ma, mb) = (&media[a], &media[b]);
        let o = match sort {
            SortCol::Name | SortCol::Codec => lower[pos[a]].cmp(&lower[pos[b]]),
            SortCol::Duration => ma.info.duration.cmp(&mb.info.duration),
            SortCol::Resolution => res(ma).cmp(&res(mb)),
            SortCol::Fps => fps(ma).total_cmp(&fps(mb)),
            SortCol::Audio => ach(ma).cmp(&ach(mb)),
            SortCol::Rating => rating(ma).cmp(&rating(mb)),
            SortCol::Label => (ma.label as u8).cmp(&(mb.label as u8)),
            SortCol::Status => status_key(mb).cmp(&status_key(ma)),
        }
        .then_with(|| ma.name.cmp(&mb.name));
        if asc { o } else { o.reverse() }
    });
}

fn status_key(m: &MediaItem) -> (bool, u8, usize) {
    let proxy = m.proxy.as_ref().map(|p| 1 + p.status as u8).unwrap_or(0);
    (m.offline, proxy, m.analysis.values().filter(|a| a.status == JobStatus::Done).count())
}

/// Selection after clicking `id` with modifiers, given the visible order.
pub fn click_select(rows: &[MediaId], current: &[MediaId], anchor: Option<MediaId>, id: MediaId, ctrl: bool, shift: bool) -> Vec<MediaId> {
    if shift {
        if let (Some(a), Some(b)) = (anchor.and_then(|a| rows.iter().position(|x| *x == a)), rows.iter().position(|x| *x == id)) {
            let (lo, hi) = (a.min(b), a.max(b));
            let mut out: Vec<MediaId> = if ctrl { current.to_vec() } else { Vec::new() };
            for x in &rows[lo..=hi] {
                if !out.contains(x) {
                    out.push(*x);
                }
            }
            return out;
        }
    }
    if ctrl {
        let mut out = current.to_vec();
        match out.iter().position(|x| *x == id) {
            Some(i) => {
                out.remove(i);
            }
            None => out.push(id),
        }
        return out;
    }
    vec![id]
}

pub fn duration_text(m: &MediaItem, rate: Rate) -> String {
    if m.info.duration >= Time::MAX {
        "Still".to_string()
    } else {
        m.info.duration.timecode(m.info.video.as_ref().map(|v| v.rate).unwrap_or(rate))
    }
}

fn fps_text(m: &MediaItem) -> String {
    match &m.info.video {
        Some(v) if m.info.kind == MediaKind::Video => {
            let f = v.rate.fps();
            if (f - f.round()).abs() < 0.005 { format!("{}", f.round()) } else { format!("{f:.2}") }
        }
        _ => String::new(),
    }
}

fn audio_text(m: &MediaItem) -> String {
    match m.info.audio.first() {
        Some(a) => {
            let ch = match a.channels {
                1 => "Mono".to_string(),
                2 => "Stereo".to_string(),
                n => format!("{n} ch"),
            };
            if m.info.audio.len() > 1 { format!("{ch} x{}", m.info.audio.len()) } else { ch }
        }
        None => String::new(),
    }
}

/// The proxy and analysis glyph, left-aligned in `r` under the Status header.
/// Returns the hover card's lines and the area that shows the card.
fn paint_status(ui: &Ui, r: Rect, m: &MediaItem, cx: &AppCtx) -> (Vec<analysis_status::Line>, Rect) {
    let g = Rect::from_min_size(pos2(r.left() + 6.0, r.center().y - 8.0), vec2(16.0, 16.0));
    (analysis_status::paint(ui, g, m, cx.panels.hooks.analysis.as_deref()), g.expand(3.0))
}

/// Show the analysis card while the pointer is on the status glyph.
fn status_card(resp: egui::Response, m: &MediaItem, lines: &[analysis_status::Line], hot: Rect) -> egui::Response {
    if resp.hover_pos().map(|p| hot.contains(p)).unwrap_or(false) {
        resp.on_hover_ui_at_pointer(|ui| analysis_status::card(ui, m, lines))
    } else {
        resp
    }
}

/// Which of `COLS` fit next to a name column at least `name_min` wide (the widest name in
/// view, within limits), most useful first. Status comes first: it's one glyph wide.
pub fn visible_columns(width: f32, name_min: f32) -> [bool; 7] {
    const PRIORITY: [usize; 7] = [6, 0, 1, 2, 5, 3, 4];
    let mut show = [false; 7];
    let mut used = 0.0;
    for i in PRIORITY {
        if name_min + used + COLS[i].2 + 8.0 <= width {
            show[i] = true;
            used += COLS[i].2;
        }
    }
    show
}

/// What the name column asks for: the widest name among the first rows plus the label stripe
/// and kind glyph in front of it, between 120 and 260 so a long name can't starve the rest.
fn name_min(name_widths: impl Iterator<Item = f32>) -> f32 {
    (name_widths.fold(0.0f32, f32::max) + 24.0 + 12.0).clamp(120.0, 260.0)
}

const COLS: [(SortCol, &str, f32); 7] = [
    (SortCol::Duration, "Duration", 84.0),
    (SortCol::Resolution, "Resolution", 80.0),
    (SortCol::Fps, "FPS", 44.0),
    (SortCol::Codec, "Codec", 60.0),
    (SortCol::Audio, "Audio", 66.0),
    (SortCol::Rating, "Rating", 46.0),
    (SortCol::Status, "Status", 48.0),
];

impl Panel for MediaBin {
    fn title(&self) -> &str {
        "Media"
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut AppCtx) {
        if let Some(p) = &self.import {
            if let Some(paths) = p.poll() {
                self.import = None;
                if !paths.is_empty() {
                    self.acts.push(Act::Import(paths));
                }
            }
        }
        self.footage.take_request(cx, &mut self.search);
        // Refresh the cached rows when anything they depend on changed.
        let same = self.key.as_ref().map(|k| k.revision == cx.project.revision && k.folder == self.folder && k.search == self.search && k.sort == self.sort && k.asc == self.asc).unwrap_or(false);
        if !same {
            build_rows(&cx.project, self.folder, &self.search, self.sort, self.asc, &mut self.rows);
            self.key = Some(RowsKey { revision: cx.project.revision, folder: self.folder, search: self.search.clone(), sort: self.sort, asc: self.asc });
        }

        self.toolbar(ui, cx);
        let bottom_h = if cx.selection.media.len() == 1 { 78.0 } else { 0.0 };
        let body = ui.available_rect_before_wrap();
        let tree_w = (body.width() * 0.26).clamp(120.0, 210.0);
        let tree_rect = Rect::from_min_size(body.min, vec2(tree_w, body.height() - bottom_h));
        let list_rect = Rect::from_min_max(pos2(body.left() + tree_w + 6.0, body.top()), pos2(body.right(), body.bottom() - bottom_h));
        ui.painter().vline(body.left() + tree_w + 3.0, tree_rect.y_range(), Stroke::new(1.0, style::line(ui)));
        let mut tree_ui = ui.new_child(egui::UiBuilder::new().max_rect(tree_rect).layout(egui::Layout::top_down(egui::Align::Min)).id_salt("bin_tree"));
        self.tree(&mut tree_ui, cx);
        let mut list_ui = ui.new_child(egui::UiBuilder::new().max_rect(list_rect).layout(egui::Layout::top_down(egui::Align::Min)).id_salt("bin_list"));
        if self.folder == Folder::All && !self.footage.on {
            let q = self.search.clone();
            self.project_items.ui(&mut list_ui, cx, &q);
        }
        match self.view {
            _ if self.footage.on => {
                let q = self.search.clone();
                self.footage.results_ui(&mut list_ui, cx, &q);
            }
            View::List => self.list(&mut list_ui, cx),
            View::Grid => self.grid(&mut list_ui, cx),
        }
        if bottom_h > 0.0 {
            let info_rect = Rect::from_min_max(pos2(body.left(), body.bottom() - bottom_h + 4.0), body.max);
            ui.painter().hline(body.x_range(), info_rect.top() - 2.0, Stroke::new(1.0, style::line(ui)));
            let mut info_ui = ui.new_child(egui::UiBuilder::new().max_rect(info_rect).layout(egui::Layout::top_down(egui::Align::Min)).id_salt("bin_info"));
            self.info(&mut info_ui, cx);
        }
        ui.allocate_rect(body, Sense::hover());

        // Files dragged in from Explorer.
        let dropped: Vec<PathBuf> = ui.input(|i| if i.pointer.hover_pos().map(|p| body.contains(p)).unwrap_or(false) { i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect() } else { Vec::new() });
        if !dropped.is_empty() {
            self.acts.push(Act::Import(dropped));
        }
        if ui.input(|i| !i.raw.hovered_files.is_empty()) && ui.rect_contains_pointer(body) {
            ui.painter().rect_stroke(body.shrink(1.0), 4.0, Stroke::new(2.0, style::ACCENT), egui::StrokeKind::Inside);
        }
        // Floating tag while media is dragged.
        if let Some(d) = egui::DragAndDrop::payload::<MediaDrag>(ui.ctx()) {
            if let Some(pos) = ui.ctx().pointer_interact_pos() {
                let layer = egui::LayerId::new(egui::Order::Tooltip, Id::unique("media_drag_tag"));
                let p = ui.ctx().layer_painter(layer);
                let txt = if d.media.len() == 1 { cx.project.media(d.media[0]).map(|m| m.name.clone()).unwrap_or_default() } else { format!("{} clips", d.media.len()) };
                let g = p.layout_no_wrap(txt, style::small(), crate::theme::TEXT_ON_ACCENT);
                let r = Rect::from_min_size(pos + vec2(14.0, 10.0), g.size() + vec2(10.0, 6.0));
                p.rect_filled(r, 3.0, style::ACCENT);
                p.galley(r.min + vec2(5.0, 3.0), g, crate::theme::TEXT_ON_ACCENT);
            }
        }
        self.apply(cx);
        self.project_items.apply(ui, cx);
    }
}

impl MediaBin {
    fn toolbar(&mut self, ui: &mut Ui, cx: &AppCtx) {
        style::toolbar(ui, |ui| {
            if style::icon_button(ui, Icon::Import, false, "Import media (Ctrl+I)").clicked() && self.import.is_none() {
                self.import = Some(dialogs::pick_media(ui.ctx()));
            }
            if style::icon_button(ui, Icon::Folder, false, "New bin").clicked() {
                let parent = match self.folder {
                    Folder::Bin(b) => Some(b),
                    _ => None,
                };
                self.acts.push(Act::NewBin(parent));
            }
            ui.add_space(4.0);
            let (r, _) = ui.allocate_exact_size(vec2(14.0, ROW_H), Sense::hover());
            style::paint_icon(ui.painter(), r, Icon::Search, style::dim(ui));
            // Room on the right for the footage toggle, the count and view buttons, plus the
            // size slider in thumbnail view (it used to draw over the search box).
            let w = (ui.available_width() - if self.view == View::Grid { 254.0 } else { 184.0 }).max(80.0);
            // At the default bin width the long hint was cut to "Search na...": a short one there,
            // the whole hint on hover.
            let hint = if w < 170.0 { self.footage.hint_short() } else { self.footage.hint() };
            let r = ui.add(egui::TextEdit::singleline(&mut self.search).hint_text(hint).font(style::small()).desired_width(w)).on_hover_text(self.footage.hint());
            self.footage.enter |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.footage.toggle_ui(ui);
                if style::icon_button(ui, Icon::Grid, self.view == View::Grid, "Thumbnail view").clicked() {
                    self.view = View::Grid;
                }
                if style::icon_button(ui, Icon::List, self.view == View::List, "List view").clicked() {
                    self.view = View::List;
                }
                if self.view == View::Grid {
                    ui.spacing_mut().slider_width = 60.0;
                    ui.add(egui::Slider::new(&mut self.thumb, 84.0..=260.0).show_value(false)).on_hover_text("Thumbnail size");
                }
                if ui.available_width() > 48.0 {
                    ui.label(egui::RichText::new(format!("{} of {}", self.rows.len(), cx.project.media.len())).font(style::small()).color(style::dim(ui)));
                }
            });
        });
    }

    fn folder_row(&mut self, ui: &mut Ui, depth: usize, folder: Folder, name: &str, icon: Icon, expander: Option<bool>) -> egui::Response {
        let w = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(vec2(w, ROW_H), Sense::click_and_drag());
        let p = ui.painter();
        let on = self.folder == folder;
        if on {
            p.rect_filled(rect, 2.0, style::selected_fill(ui).gamma_multiply(0.55));
        } else if resp.hovered() {
            p.rect_filled(rect, 2.0, style::hover_fill(ui));
        }
        let x0 = rect.left() + 4.0 + depth as f32 * 12.0;
        if let Some(open) = expander {
            let er = Rect::from_center_size(pos2(x0 + 5.0, rect.center().y), vec2(10.0, 10.0));
            style::paint_icon(p, er, if open { Icon::ChevronDown } else { Icon::ChevronRight }, style::dim(ui));
        }
        let ir = Rect::from_center_size(pos2(x0 + 18.0, rect.center().y), vec2(14.0, 14.0));
        style::paint_icon(p, ir, icon, if matches!(folder, Folder::Smart(_) | Folder::Builtin(_)) { style::dim(ui) } else { Color32::from_rgb(196, 164, 92) });
        if let (Folder::Bin(b), Some((rb, buf))) = (folder, self.renaming_bin.as_mut()) {
            if b == *rb {
                let tr = Rect::from_min_max(pos2(x0 + 28.0, rect.top() + 1.0), rect.max - vec2(2.0, 1.0));
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(tr).id_salt(("rename_bin", b)));
                let te = child.add(egui::TextEdit::singleline(buf).font(style::small()).desired_width(tr.width()));
                if !te.has_focus() && !te.lost_focus() {
                    te.request_focus();
                }
                if te.lost_focus() {
                    let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
                    let (b, name) = self.renaming_bin.take().unwrap();
                    if !esc {
                        self.acts.push(Act::RenameBin(b, name));
                    }
                }
                return resp;
            }
        }
        p.text(pos2(x0 + 28.0, rect.center().y), egui::Align2::LEFT_CENTER, name, style::small(), style::text(ui));
        if resp.clicked() {
            if let Some(open) = expander {
                if resp.interact_pointer_pos().map(|q| q.x < x0 + 11.0).unwrap_or(false) {
                    if let Folder::Bin(b) = folder {
                        if open {
                            self.collapsed.insert(b);
                        } else {
                            self.collapsed.remove(&b);
                        }
                    }
                    return resp;
                }
            }
            self.folder = folder;
        }
        // Drops: media into bins, bins into bins.
        let target = match folder {
            Folder::All => Some(None),
            Folder::Bin(b) => Some(Some(b)),
            _ => None,
        };
        if let Some(t) = target {
            let hovering = resp.dnd_hover_payload::<MediaDrag>().is_some() || resp.dnd_hover_payload::<BinDrag>().map(|d| Some(d.0) != t).unwrap_or(false);
            if hovering {
                ui.painter().rect_stroke(rect, 2.0, Stroke::new(1.5, style::ACCENT), egui::StrokeKind::Inside);
            }
            if let Some(d) = resp.dnd_release_payload::<MediaDrag>() {
                self.acts.push(Act::MoveMedia(d.media.clone(), t));
            }
            if let Some(d) = resp.dnd_release_payload::<BinDrag>() {
                if Some(d.0) != t {
                    self.acts.push(Act::MoveBin(d.0, t));
                }
            }
        }
        resp
    }

    fn bin_children(&mut self, ui: &mut Ui, cx: &AppCtx, parent: Option<BinId>, depth: usize) {
        if depth > 32 {
            return;
        }
        let mut kids: Vec<&Bin> = cx.project.bins.iter().filter(|b| b.parent == parent).collect();
        kids.sort_by_key(|b| b.name.to_lowercase());
        for b in kids {
            let has_kids = cx.project.bins.iter().any(|c| c.parent == Some(b.id));
            let open = !self.collapsed.contains(&b.id);
            let resp = self.folder_row(ui, depth, Folder::Bin(b.id), &b.name, Icon::Folder, has_kids.then_some(open));
            resp.dnd_set_drag_payload(BinDrag(b.id));
            if resp.double_clicked() {
                self.renaming_bin = Some((b.id, b.name.clone()));
            }
            resp.context_menu(|ui| {
                if ui.button("New Bin Inside").clicked() {
                    self.acts.push(Act::NewBin(Some(b.id)));
                    ui.close();
                }
                if ui.button("Rename").clicked() {
                    self.renaming_bin = Some((b.id, b.name.clone()));
                    ui.close();
                }
                if b.parent.is_some() && ui.button("Move to Top Level").clicked() {
                    self.acts.push(Act::MoveBin(b.id, None));
                    ui.close();
                }
                if ui.button("Delete Bin (keeps its media)").clicked() {
                    self.acts.push(Act::DeleteBin(b.id));
                    ui.close();
                }
            });
            if has_kids && open {
                self.bin_children(ui, cx, Some(b.id), depth + 1);
            }
        }
    }

    fn tree(&mut self, ui: &mut Ui, cx: &AppCtx) {
        egui::ScrollArea::vertical().id_salt("bins_scroll").auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let resp = self.folder_row(ui, 0, Folder::All, &cx.display_name(), Icon::Folder, None);
            resp.context_menu(|ui| {
                if ui.button("New Bin").clicked() {
                    self.acts.push(Act::NewBin(None));
                    ui.close();
                }
            });
            self.bin_children(ui, cx, None, 1);
            ui.add_space(6.0);
            ui.label(egui::RichText::new("  SMART BINS").font(egui::FontId::proportional(9.5)).color(style::dim(ui)));
            for b in Builtin::ALL {
                self.folder_row(ui, 0, Folder::Builtin(b), b.name(), Icon::SmartFolder, None);
            }
            for sb in &cx.project.smart_bins {
                let resp = self.folder_row(ui, 0, Folder::Smart(sb.id), &sb.name, Icon::SmartFolder, None);
                resp.context_menu(|ui| {
                    if ui.button("Delete Smart Bin").clicked() {
                        self.acts.push(Act::DeleteBin(sb.id));
                        ui.close();
                    }
                });
            }
            if !self.footage.on && !self.search.trim().is_empty() && style::button(ui, "Save search as smart bin").clicked() {
                self.acts.push(Act::SaveSearch(self.search.trim().to_string()));
            }
        });
    }

    /// Context menu shared by list rows and grid tiles.
    fn media_menu(&mut self, ui: &mut Ui, cx: &AppCtx, m: &MediaItem) {
        let ids: Vec<MediaId> = if cx.selection.media.contains(&m.id) { cx.selection.media.clone() } else { vec![m.id] };
        if ui.button("Open in Source Monitor").clicked() {
            self.acts.push(Act::Open(m.id));
            ui.close();
        }
        if ui.button("Rename").clicked() {
            self.renaming_media = Some((m.id, m.name.clone()));
            ui.close();
        }
        ui.menu_button("Label", |ui| {
            for l in style::LABELS {
                ui.horizontal(|ui| {
                    style::label_dot(ui, l);
                    if ui.selectable_label(m.label == l, style::label_name(l)).clicked() {
                        self.acts.push(Act::Label(ids.clone(), l));
                        ui.close();
                    }
                });
            }
        });
        ui.menu_button("Rating", |ui| {
            for (r, n) in [(Rating::Favorite, "Favorite"), (Rating::None, "Unrated"), (Rating::Reject, "Reject")] {
                if ui.selectable_label(m.rating == r, n).clicked() {
                    self.acts.push(Act::Rating(ids.clone(), r));
                    ui.close();
                }
            }
        });
        ui.menu_button("Move to Bin", |ui| {
            if ui.button("(Top level)").clicked() {
                self.acts.push(Act::MoveMedia(ids.clone(), None));
                ui.close();
            }
            for b in &cx.project.bins {
                if ui.button(b.name.as_str()).clicked() {
                    self.acts.push(Act::MoveMedia(ids.clone(), Some(b.id)));
                    ui.close();
                }
            }
        });
        let jobs = cx.panels.hooks.analysis.is_some();
        ui.add_enabled_ui(jobs, |ui| {
            ui.menu_button("Analyze on Helper", |ui| {
                for k in [AnalysisKind::Transcript, AnalysisKind::Silences, AnalysisKind::Scenes, AnalysisKind::Beats, AnalysisKind::Loudness] {
                    if ui.button(analysis_status::kind_name(k)).clicked() {
                        self.acts.push(Act::Analyze(ids.clone(), k));
                        ui.close();
                    }
                }
            });
            if ui.button("Create Proxy").clicked() {
                self.acts.push(Act::Proxy(ids.clone()));
                ui.close();
            }
        });
        if !jobs {
            ui.label(egui::RichText::new("Analysis jobs not connected").font(style::small()).color(style::dim(ui)));
        }
        ui.separator();
        if ui.button("Remove from Project").clicked() {
            self.acts.push(Act::Remove(ids));
            ui.close();
        }
    }

    fn row_interact(&mut self, ui: &Ui, cx: &AppCtx, resp: &egui::Response, m: &MediaItem) {
        if resp.clicked() || (resp.drag_started() && !cx.selection.media.contains(&m.id)) {
            let ids: Vec<MediaId> = self.rows.iter().map(|&i| cx.project.media[i].id).collect();
            let (ctrl, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
            let sel = click_select(&ids, &cx.selection.media, self.anchor, m.id, ctrl && resp.clicked(), shift && resp.clicked());
            if !shift {
                self.anchor = Some(m.id);
            }
            self.acts.push(Act::Select(sel));
        }
        if resp.double_clicked() {
            self.acts.push(Act::Open(m.id));
        }
        let ids: Vec<MediaId> = if cx.selection.media.contains(&m.id) { cx.selection.media.clone() } else { vec![m.id] };
        if resp.drag_started() {
            resp.dnd_set_drag_payload(MediaDrag { media: ids });
        }
    }

    fn list(&mut self, ui: &mut Ui, cx: &AppCtx) {
        let rate = cx.sequence().settings.rate;
        let w = ui.available_width();
        let widths = self.rows.iter().take(200).filter_map(|&i| cx.project.media.get(i)).map(|m| ui.painter().layout_no_wrap(m.name.clone(), style::small(), Color32::WHITE).size().x);
        let show = visible_columns(w, name_min(widths));
        let fixed: f32 = COLS.iter().zip(show).filter(|(_, on)| *on).map(|(c, _)| c.2).sum();
        let name_w = (w - fixed - 8.0).max(120.0);
        // Header.
        let (hr, _) = ui.allocate_exact_size(vec2(w, ROW_H), Sense::hover());
        ui.painter().rect_filled(hr, 0.0, ui.visuals().widgets.inactive.bg_fill.gamma_multiply(0.6));
        let mut x = hr.left();
        let mut header = |ui: &mut Ui, col: SortCol, title: &str, cw: f32, x: &mut f32| {
            let r = Rect::from_min_size(pos2(*x, hr.top()), vec2(cw, ROW_H));
            let resp = ui.interact(r, Id::unique(("bin_hdr", title)), Sense::click());
            let on = self.sort == col;
            let p = ui.painter().with_clip_rect(r.intersect(ui.clip_rect()));
            let tc = if on { style::text(ui) } else { style::dim(ui) };
            let g = p.layout_no_wrap(title.to_string(), style::small(), tc);
            let tw = g.size().x;
            p.galley(pos2(r.left() + 6.0, r.center().y - g.size().y / 2.0), g, tc);
            if on {
                let ir = Rect::from_center_size(pos2(r.left() + 6.0 + tw + 8.0, r.center().y), vec2(12.0, 12.0));
                style::paint_icon(&p, ir, if self.asc { Icon::SortUp } else { Icon::SortDown }, style::dim(ui));
            }
            ui.painter().vline(r.right(), r.y_range(), Stroke::new(1.0, style::line(ui)));
            if resp.clicked() {
                if on {
                    self.asc = !self.asc;
                } else {
                    self.sort = col;
                    self.asc = true;
                }
            }
            *x += cw;
        };
        header(ui, SortCol::Name, "Name", name_w, &mut x);
        for ((c, t, cw), on) in COLS.into_iter().zip(show) {
            if on {
                header(ui, c, t, cw, &mut x);
            }
        }
        if self.rows.is_empty() {
            style::empty_note(ui, if cx.project.media.is_empty() { "No media yet" } else { "Nothing here" }, if cx.project.media.is_empty() { "Import footage, music and images with the import button or by dropping files here." } else { "No clips match this bin and search." });
            return;
        }
        let row_h = ROW_H;
        let n = self.rows.len();
        egui::ScrollArea::vertical().id_salt("bin_rows").auto_shrink([false, false]).show_rows(ui, row_h, n, |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for ri in range {
                let Some(m) = self.rows.get(ri).and_then(|&i| cx.project.media.get(i)) else { continue };
                let (rect, resp) = ui.allocate_exact_size(vec2(w, row_h), Sense::click_and_drag());
                let selected = cx.selection.media.contains(&m.id);
                let p = ui.painter().clone();
                if selected {
                    p.rect_filled(rect, 0.0, style::selected_fill(ui).gamma_multiply(0.6));
                } else if resp.hovered() {
                    p.rect_filled(rect, 0.0, style::hover_fill(ui));
                } else if ri % 2 == 1 {
                    p.rect_filled(rect, 0.0, ui.visuals().faint_bg_color);
                }
                let mut x = rect.left();
                // Name cell: label stripe, kind glyph, name.
                if m.label != Label::None {
                    p.rect_filled(Rect::from_min_size(pos2(x + 2.0, rect.top() + 3.0), vec2(3.0, row_h - 6.0)), 1.0, style::label_color(m.label));
                }
                let glyph = match m.info.kind {
                    MediaKind::Video => Icon::Video,
                    MediaKind::Audio => Icon::Audio,
                    MediaKind::Image => Icon::Image,
                };
                style::paint_icon(&p, Rect::from_center_size(pos2(x + 15.0, rect.center().y), vec2(12.0, 12.0)), glyph, style::dim(ui));
                let renaming = self.renaming_media.as_ref().map(|(id, _)| *id == m.id).unwrap_or(false);
                if renaming {
                    let tr = Rect::from_min_size(pos2(x + 26.0, rect.top() + 1.0), vec2(name_w - 30.0, row_h - 2.0));
                    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(tr).id_salt(("rename_media", m.id)));
                    let buf = &mut self.renaming_media.as_mut().unwrap().1;
                    let te = child.add(egui::TextEdit::singleline(buf).font(style::small()).desired_width(tr.width()));
                    if !te.has_focus() && !te.lost_focus() {
                        te.request_focus();
                    }
                    if te.lost_focus() {
                        let (id, name) = self.renaming_media.take().unwrap();
                        if !ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                            self.acts.push(Act::RenameMedia(id, name));
                        }
                    }
                } else {
                    let col = if m.offline { style::BAD } else { style::text(ui) };
                    let g = p.layout_no_wrap(m.name.clone(), style::small(), col);
                    p.with_clip_rect(Rect::from_min_size(pos2(x, rect.top()), vec2(name_w - 4.0, row_h))).galley(pos2(x + 26.0, rect.center().y - g.size().y / 2.0), g, col);
                }
                x += name_w;
                let res = m.info.display_size().map(|(a, b)| format!("{a}x{b}")).unwrap_or_default();
                let codec = m.info.video.as_ref().map(|v| v.codec.clone()).or_else(|| m.info.audio.first().map(|a| a.codec.clone())).unwrap_or_default();
                let cells = [duration_text(m, rate), res, fps_text(m), codec, audio_text(m)];
                for (k, txt) in cells.into_iter().enumerate() {
                    if !show[k] {
                        continue;
                    }
                    let cw = COLS[k].2;
                    let font = if k == 0 { style::mono() } else { style::small() };
                    p.with_clip_rect(Rect::from_min_size(pos2(x, rect.top()), vec2(cw - 2.0, row_h))).text(pos2(x + 6.0, rect.center().y), egui::Align2::LEFT_CENTER, txt, font, style::dim(ui));
                    x += cw;
                }
                if show[5] {
                    let rr = Rect::from_center_size(pos2(x + 14.0, rect.center().y), vec2(12.0, 12.0));
                    match m.rating {
                        Rating::Favorite => style::paint_icon(&p, rr, Icon::Star, style::WARN),
                        Rating::Reject => style::paint_icon(&p, rr, Icon::Reject, style::BAD),
                        Rating::None => {}
                    }
                    x += COLS[5].2;
                }
                // Status always gets drawn (it's the proxy and analysis state); when its column
                // doesn't fit it overlays the end of the name cell.
                let st_x = if show[6] { x } else { rect.left() + name_w - COLS[6].2 };
                let (lines, hot) = paint_status(ui, Rect::from_min_size(pos2(st_x, rect.top()), vec2(COLS[6].2, row_h)), m, cx);
                let resp = status_card(resp, m, &lines, hot);
                self.row_interact(ui, cx, &resp, m);
                resp.context_menu(|ui| self.media_menu(ui, cx, m));
            }
        });
    }

    fn grid(&mut self, ui: &mut Ui, cx: &AppCtx) {
        if self.rows.is_empty() {
            style::empty_note(ui, "Nothing here", "No clips match this bin and search.");
            return;
        }
        let rate = cx.sequence().settings.rate;
        let w = ui.available_width();
        let tile_w = self.thumb;
        let thumb_h = (tile_w * 9.0 / 16.0).round();
        let tile_h = thumb_h + 32.0;
        let cols = ((w + 6.0) / (tile_w + 6.0)).floor().max(1.0) as usize;
        let nrows = self.rows.len().div_ceil(cols);
        egui::ScrollArea::vertical().id_salt("bin_grid").auto_shrink([false, false]).show_rows(ui, tile_h + 6.0, nrows, |ui, range| {
            for r in range {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for c in 0..cols {
                        let Some(m) = self.rows.get(r * cols + c).and_then(|&i| cx.project.media.get(i)) else { break };
                        let (rect, resp) = ui.allocate_exact_size(vec2(tile_w, tile_h), Sense::click_and_drag());
                        let selected = cx.selection.media.contains(&m.id);
                        let thumb = Rect::from_min_size(rect.min, vec2(tile_w, thumb_h));
                        let p = ui.painter();
                        p.rect_filled(thumb, 3.0, Color32::from_gray(12));
                        // Hover scrubs through the clip, like Premiere's hover scrub.
                        let dur = if m.info.duration >= Time::MAX { Time::ZERO } else { m.info.duration };
                        let at = match resp.hover_pos() {
                            Some(hp) if thumb.contains(hp) && dur > Time::ZERO => dur.scale(((hp.x - thumb.left()) / thumb.width()).clamp(0.0, 1.0) as f64),
                            _ => dur.scale(0.1).min(Time::from_secs(1.0)),
                        };
                        let pic = match (m.info.kind, cx.panels.hooks.frames.as_ref()) {
                            (MediaKind::Audio, _) | (_, None) => Picture::Unavailable,
                            (_, Some(fs)) => fs.picture(m.id, at, tile_w as u32),
                        };
                        match pic {
                            Picture::Ready { texture, size } => {
                                let aspect = size[0] as f32 / size[1].max(1) as f32;
                                let fit = if aspect > thumb.width() / thumb.height() { vec2(thumb.width(), thumb.width() / aspect) } else { vec2(thumb.height() * aspect, thumb.height()) };
                                let ir = Rect::from_center_size(thumb.center(), fit);
                                p.image(texture, ir, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                            }
                            Picture::Pending => {
                                p.text(thumb.center(), egui::Align2::CENTER_CENTER, "...", style::small(), style::dim(ui));
                            }
                            Picture::Unavailable => {
                                let icon = match m.info.kind {
                                    MediaKind::Video => Icon::Video,
                                    MediaKind::Audio => Icon::Audio,
                                    MediaKind::Image => Icon::Image,
                                };
                                let txt = match m.info.kind {
                                    MediaKind::Audio => "Audio",
                                    _ if cx.panels.hooks.frames.is_none() => "Thumbnails not connected",
                                    _ => "No picture",
                                };
                                style::paint_icon(p, Rect::from_center_size(thumb.center() - vec2(0.0, 6.0), vec2(20.0, 20.0)), icon, style::dim(ui));
                                p.text(thumb.center() + vec2(0.0, 12.0), egui::Align2::CENTER_CENTER, txt, egui::FontId::proportional(9.5), style::dim(ui));
                            }
                        }
                        if resp.hovered() && dur > Time::ZERO {
                            if let Some(hp) = resp.hover_pos().filter(|hp| thumb.contains(*hp)) {
                                p.vline(hp.x, thumb.y_range(), Stroke::new(1.0, style::PLAYHEAD));
                            }
                        }
                        // Duration badge.
                        let dt = duration_text(m, rate);
                        let g = p.layout_no_wrap(dt, egui::FontId::monospace(9.5), Color32::WHITE);
                        let br = Rect::from_min_size(thumb.right_bottom() - g.size() - vec2(8.0, 6.0), g.size() + vec2(6.0, 3.0));
                        p.rect_filled(br, 2.0, Color32::from_black_alpha(170));
                        p.galley(br.min + vec2(3.0, 1.5), g, Color32::WHITE);
                        if m.label != Label::None {
                            p.rect_filled(Rect::from_min_size(thumb.min, vec2(thumb.width(), 3.0)), 0.0, style::label_color(m.label));
                        }
                        if selected {
                            p.rect_stroke(thumb, 3.0, Stroke::new(2.0, style::ACCENT), egui::StrokeKind::Outside);
                        } else if resp.hovered() {
                            p.rect_stroke(thumb, 3.0, Stroke::new(1.0, style::line(ui)), egui::StrokeKind::Outside);
                        }
                        let name_r = Rect::from_min_size(pos2(rect.left(), thumb.bottom() + 2.0), vec2(tile_w, 14.0));
                        let col = if m.offline { style::BAD } else { style::text(ui) };
                        let g = p.layout_no_wrap(m.name.clone(), style::small(), col);
                        p.with_clip_rect(name_r).galley(name_r.min, g, col);
                        // paint_status insets its glyph 6 px; this lines it up with the name.
                        let st = Rect::from_min_size(pos2(rect.left() - 6.0, name_r.bottom()), vec2(tile_w, 16.0));
                        let (lines, hot) = paint_status(ui, st, m, cx);
                        if m.rating != Rating::None {
                            let rr = Rect::from_center_size(pos2(rect.right() - 8.0, st.center().y), vec2(12.0, 12.0));
                            style::paint_icon(p, rr, if m.rating == Rating::Favorite { Icon::Star } else { Icon::Reject }, if m.rating == Rating::Favorite { style::WARN } else { style::BAD });
                        }
                        let resp = status_card(resp, m, &lines, hot);
                        self.row_interact(ui, cx, &resp, m);
                        resp.context_menu(|ui| self.media_menu(ui, cx, m));
                    }
                });
            }
        });
    }

    fn info(&mut self, ui: &mut Ui, cx: &AppCtx) {
        let Some(m) = cx.selection.media.first().and_then(|id| cx.project.media(*id)) else { return };
        ui.spacing_mut().item_spacing = vec2(4.0, 3.0);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(&m.name).font(style::body()).strong());
            ui.label(egui::RichText::new(&m.path).font(style::small()).color(style::dim(ui))).on_hover_text(&m.path);
        });
        ui.horizontal(|ui| {
            let mut tech = Vec::new();
            if let Some(v) = &m.info.video {
                let (w, h) = m.info.display_size().unwrap_or((v.width, v.height));
                tech.push(format!("{w}x{h}  {}  {} {}-bit", fps_text(m), v.codec, v.bit_depth));
                if v.rotation != 0 {
                    tech.push(format!("rotated {}\u{b0}", v.rotation));
                }
                if !v.color_transfer.is_empty() {
                    tech.push(v.color_transfer.clone());
                }
            }
            for a in &m.info.audio {
                tech.push(format!("{} {} Hz {}ch", a.codec, a.sample_rate, a.channels));
            }
            tech.push(format!("{:.1} MB", m.info.file_size as f64 / 1_048_576.0));
            ui.label(egui::RichText::new(tech.join("   ")).font(style::small()).color(style::dim(ui)));
        });
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt(("label", m.id)).width(84.0).selected_text(egui::RichText::new(style::label_name(m.label)).font(style::small()).color(if m.label == Label::None { style::dim(ui) } else { style::label_color(m.label) })).show_ui(ui, |ui| {
                for l in style::LABELS {
                    if ui.selectable_label(m.label == l, egui::RichText::new(style::label_name(l)).color(if l == Label::None { style::text(ui) } else { style::label_color(l) })).clicked() {
                        self.acts.push(Act::Label(vec![m.id], l));
                    }
                }
            });
            if style::tinted_icon_button(ui, Icon::Star, if m.rating == Rating::Favorite { style::WARN } else { style::dim(ui) }, "Favorite").clicked() {
                self.acts.push(Act::Rating(vec![m.id], if m.rating == Rating::Favorite { Rating::None } else { Rating::Favorite }));
            }
            if style::tinted_icon_button(ui, Icon::Reject, if m.rating == Rating::Reject { style::BAD } else { style::dim(ui) }, "Reject").clicked() {
                self.acts.push(Act::Rating(vec![m.id], if m.rating == Rating::Reject { Rating::None } else { Rating::Reject }));
            }
            let mut notes = m.notes.clone();
            let r = ui.add(egui::TextEdit::singleline(&mut notes).hint_text("Notes").font(style::small()).desired_width(ui.available_width()));
            let ch = edit::track_with(ui, r.id, &m.notes, r.changed().then_some(notes), r.has_focus());
            if !ch.is_none() {
                self.acts.push(Act::Notes(m.id, ch));
            }
        });
    }

    fn apply(&mut self, cx: &mut AppCtx) {
        for a in std::mem::take(&mut self.acts) {
            match a {
                Act::Select(ids) => {
                    cx.selection.media = ids;
                }
                Act::Open(id) => cx.commands.push(Command::OpenSource(id)),
                Act::Import(paths) => cx.commands.push(Command::Import(paths)),
                Act::NewBin(parent) => {
                    let n = cx.project.bins.len() + 1;
                    if let Some(id) = cx.edit("New bin", |p| p.add_bin(&format!("Bin {n}"), parent)) {
                        if let Some(b) = parent {
                            self.collapsed.remove(&b);
                        }
                        self.renaming_bin = Some((id, format!("Bin {n}")));
                    }
                }
                Act::RenameBin(id, name) => {
                    cx.edit("Rename bin", |p| p.rename_bin(id, &name));
                }
                Act::DeleteBin(id) => {
                    if cx.edit("Delete bin", |p| if p.smart_bins.iter().any(|s| s.id == id) { p.remove_smart_bin(id) } else { p.remove_bin(id) }).is_some() && matches!(self.folder, Folder::Bin(b) | Folder::Smart(b) if b == id) {
                        self.folder = Folder::All;
                    }
                }
                Act::MoveBin(id, parent) => {
                    cx.edit("Move bin", |p| p.move_bin(id, parent));
                }
                Act::MoveMedia(ids, bin) => {
                    cx.edit("Move to bin", |p| p.move_to_bin(&ids, bin));
                }
                Act::Label(ids, l) => {
                    cx.edit("Label", |p| p.set_media_label(&ids, l));
                }
                Act::Rating(ids, r) => {
                    cx.edit("Rating", |p| p.set_media_rating(&ids, r));
                }
                Act::Notes(id, ch) => edit::apply(cx, "Notes", ch, |p, n| p.set_media_notes(id, &n)),
                Act::RenameMedia(id, name) => {
                    cx.edit("Rename clip", |p| p.rename_media(id, &name));
                }
                Act::Remove(ids) => {
                    if cx.edit("Remove from project", |p| p.remove_media(&ids, false)).is_some() {
                        cx.selection.media.retain(|m| !ids.contains(m));
                    }
                }
                Act::SaveSearch(q) => {
                    if let Some(id) = cx.edit("New smart bin", |p| Ok(p.add_smart_bin(&q, SmartRule::Text { query: q.clone() }))) {
                        self.folder = Folder::Smart(id);
                        self.search.clear();
                    }
                }
                Act::Analyze(ids, k) => {
                    if let Some(j) = cx.panels.hooks.analysis.as_mut() {
                        for id in ids {
                            j.request(id, k);
                        }
                    }
                }
                Act::Proxy(ids) => {
                    if let Some(j) = cx.panels.hooks.analysis.as_mut() {
                        for id in ids {
                            j.make_proxy(id);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add(p: &mut Project, name: &str, kind: MediaKind, secs: f64, w: u32) -> MediaId {
        let id: MediaId = p.alloc();
        p.media.push(MediaItem {
            id,
            path: format!("F:/x/{name}"),
            name: name.into(),
            bin: None,
            info: MediaInfo {
                kind,
                duration: Time::from_secs(secs),
                video: (kind != MediaKind::Audio).then(|| VideoInfo { width: w, height: w * 9 / 16, ..Default::default() }),
                audio: vec![],
                container: "mp4".into(),
                creation_time: None,
                timecode: None,
                file_size: 0,
            },
            proxy: None,
            label: Label::None,
            rating: Rating::None,
            notes: String::new(),
            analysis: Default::default(),
            offline: false,
            markers: vec![],
            audio_role: None,
        });
        id
    }

    #[test]
    fn rows_filter_and_sort() {
        let mut p = Project::new("t");
        let a = add(&mut p, "b roll", MediaKind::Video, 10.0, 1920);
        let b = add(&mut p, "A Song", MediaKind::Audio, 200.0, 0);
        let c = add(&mut p, "Celly", MediaKind::Video, 3.0, 3840);
        let bin = p.add_bin("Day 1", None).unwrap();
        p.move_to_bin(&[a, c], Some(bin)).unwrap();
        p.set_media_rating(&[c], Rating::Favorite).unwrap();
        let mut rows = Vec::new();
        let ids = |rows: &[usize], p: &Project| rows.iter().map(|&i| p.media[i].id).collect::<Vec<_>>();
        build_rows(&p, Folder::All, "", SortCol::Name, true, &mut rows);
        assert_eq!(ids(&rows, &p), vec![b, a, c], "case-insensitive name order");
        build_rows(&p, Folder::All, "", SortCol::Duration, false, &mut rows);
        assert_eq!(ids(&rows, &p), vec![b, a, c]);
        build_rows(&p, Folder::Bin(bin), "", SortCol::Resolution, true, &mut rows);
        assert_eq!(ids(&rows, &p), vec![a, c]);
        build_rows(&p, Folder::Builtin(Builtin::Favorites), "", SortCol::Name, true, &mut rows);
        assert_eq!(ids(&rows, &p), vec![c]);
        build_rows(&p, Folder::All, "CEL", SortCol::Name, true, &mut rows);
        assert_eq!(ids(&rows, &p), vec![c]);
        let sb = p.add_smart_bin("Songs", SmartRule::Kind { kind: MediaKind::Audio });
        build_rows(&p, Folder::Smart(sb), "", SortCol::Name, true, &mut rows);
        assert_eq!(ids(&rows, &p), vec![b]);
    }

    #[test]
    fn columns_drop_by_priority() {
        assert_eq!(visible_columns(2000.0, 150.0), [true; 7]);
        let narrow = visible_columns(150.0 + 84.0 + 48.0 + 10.0, 150.0);
        assert_eq!(narrow, [true, false, false, false, false, false, true], "status and duration first");
        assert_eq!(visible_columns(100.0, 150.0), [false; 7]);
        // A longer name keeps its room and pushes optional columns out instead.
        let long = visible_columns(150.0 + 84.0 + 48.0 + 10.0, 200.0);
        assert_eq!(long, [false, false, false, false, false, false, true]);
    }

    #[test]
    fn name_column_fits_the_widest_name() {
        assert_eq!(name_min([40.0, 70.0].into_iter()), 120.0);
        assert_eq!(name_min([180.0].into_iter()), 216.0);
        assert_eq!(name_min([900.0].into_iter()), 260.0);
    }

    #[test]
    fn selection_clicks() {
        let rows: Vec<MediaId> = (1..=5).map(MediaId).collect();
        assert_eq!(click_select(&rows, &[], None, MediaId(3), false, false), vec![MediaId(3)]);
        assert_eq!(click_select(&rows, &[MediaId(3)], Some(MediaId(3)), MediaId(5), false, true), vec![MediaId(3), MediaId(4), MediaId(5)]);
        assert_eq!(click_select(&rows, &[MediaId(3)], Some(MediaId(3)), MediaId(1), true, false), vec![MediaId(3), MediaId(1)]);
        assert_eq!(click_select(&rows, &[MediaId(3), MediaId(1)], Some(MediaId(3)), MediaId(3), true, false), vec![MediaId(1)]);
    }
}
