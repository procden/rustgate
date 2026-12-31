//! What an agent has changed in its folder.

use std::sync::{Arc, Mutex};

use egui::{FontId, RichText, Ui, vec2};
use rustgate_proto::work::{self, Change, Changes, How, Reach};
use tokio::runtime::Handle;

use crate::{agents::sentence, theme::{self, icon}};

/// Something that a server is being asked for.
struct Answer<T>(Arc<Mutex<Option<Result<T, String>>>>);

impl<T: Send + 'static> Answer<T> {
    fn wait(rt: &Handle, ctx: &egui::Context, work: impl Future<Output = anyhow::Result<T>> + Send + 'static) -> Self {
        let a = Self(Arc::default());
        let (to, ctx) = (a.0.clone(), ctx.clone());
        rt.spawn(async move { let r = work.await.map_err(|e| format!("{e:#}")); *to.lock().expect("lock") = Some(r); ctx.request_repaint(); });
        a
    }
}

pub struct ChangesView { name: String, folder: String, list: Answer<Changes>, chosen: Option<Change>, difference: Option<Answer<String>>, /** Files can be opened in the editor. */ edits: bool }

impl ChangesView {
    pub fn open(name: String, folder: String, rt: &Handle, ctx: &egui::Context, to: Reach) -> Self {
        let (f, edits) = (folder.clone(), matches!(to, Reach::Server(_)));
        Self { edits, name, list: Answer::wait(rt, ctx, async move { work::changes(to, &f).await }), folder, chosen: None, difference: None }
    }

    fn choose(&mut self, c: Change, rt: &Handle, ctx: &egui::Context, to: Reach) {
        let (f, of) = (self.folder.clone(), c.clone());
        self.difference = Some(Answer::wait(rt, ctx, async move { work::difference(to, &f, &of).await }));
        self.chosen = Some(c);
    }

    /// Returns whether it stays open, and the path of a file to edit.
    pub fn ui(&mut self, ctx: &egui::Context, rt: &Handle, to: impl Fn() -> Option<Reach>) -> (bool, Option<String>) {
        let (mut open, mut edit, mut again, mut choose) = (true, None, false, None);
        let room = ctx.content_rect().size();
        let size = vec2((room.x - 80.0).clamp(300.0, 1100.0), (room.y - 110.0).clamp(200.0, 720.0));
        let modal = theme::modal(ctx, "changes").show(ctx, |ui| {
            ui.set_width(size.x);
            let list = self.list.0.lock().expect("lock");
            ui.horizontal(|ui| {
                ui.label(RichText::new("What has changed").size(18.0).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::icon_button(ui, icon::X, "Close").clicked() { open = false }
                    if theme::icon_button(ui, icon::ARROW_CLOCKWISE, "Look again now").clicked() { again = true }
                    let what = match &*list { Some(Ok(c)) => format!("{}   {}  {}", self.name, icon::GIT_BRANCH, c.branch), _ => self.name.clone() };
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| ui.add(egui::Label::new(theme::name(&what, 14.0, Some(ui.visuals().weak_text_color()))).truncate()).on_hover_text(&self.folder));
                });
            });
            ui.add_space(6.0);
            let c = match &*list {
                None => { ui.horizontal(|ui| { ui.spinner(); ui.weak("Asking the server…"); }); return }
                Some(Err(e)) => { theme::empty(ui, icon::GIT_BRANCH, "Nothing to show", &sentence(e)); ui.add_space(20.0); return }
                Some(Ok(c)) => c,
            };
            if c.files.is_empty() { theme::empty(ui, icon::CHECK_CIRCLE, "Nothing has changed", "Everything is as it was in the last commit."); ui.add_space(20.0); return }
            // The first file is shown without asking.
            if self.chosen.is_none() { choose = Some(c.files[0].clone()) }
            let height = size.y - 60.0;
            ui.horizontal_top(|ui| {
                ui.allocate_ui(vec2((size.x * 0.32).clamp(150.0, 340.0), height), |ui| ui.vertical(|ui| {
                    let (a, b) = c.files.iter().filter_map(|f| f.lines).fold((0, 0), |s, l| (s.0 + l.0, s.1 + l.1));
                    ui.horizontal(|ui| { ui.weak(if c.more { format!("The first {} files", c.files.len()) } else { theme::count(c.files.len(), "file", "files") }); lines(ui, (a, b)); });
                    egui::ScrollArea::vertical().id_salt("files").auto_shrink(false).max_height(height - 24.0).show_rows(ui, 24.0, c.files.len(), |ui, rows| {
                        for f in &c.files[rows] { if file(ui, f, self.chosen.as_ref() == Some(f)).clicked() { choose = Some(f.clone()) } }
                    });
                }));
                ui.separator();
                ui.vertical(|ui| {
                    let Some(f) = &self.chosen else { return };
                    ui.horizontal(|ui| ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.edits && f.how != How::Removed && ui.button(format!("{}  Edit", icon::PENCIL_SIMPLE)).on_hover_text("Opens the file in the editor").clicked() { edit = Some(format!("{}/{}", c.top.trim_end_matches('/'), f.path)); open = false }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| ui.add(egui::Label::new(theme::name(&f.path, 14.0, Some(ui.visuals().strong_text_color()))).truncate()).on_hover_text(&f.path));
                    }));
                    let d = self.difference.as_ref().map(|d| d.0.lock().expect("lock"));
                    match d.as_ref().and_then(|d| d.as_ref()) {
                        None => { ui.horizontal(|ui| { ui.spinner(); ui.weak("Asking the server…"); }); }
                        Some(Err(e)) => theme::notice(ui, theme::danger(ui), icon::WARNING_CIRCLE, &sentence(e)),
                        Some(Ok(t)) => text(ui, t, height - 34.0),
                    }
                });
            });
        });
        if modal.should_close() { open = false }
        if again && let Some(to) = to() { *self = Self::open(std::mem::take(&mut self.name), self.folder.clone(), rt, ctx, to) }
        if let Some(c) = choose && let Some(to) = to() { self.choose(c, rt, ctx, to) }
        (open, edit)
    }
}

pub fn lines(ui: &mut Ui, (added, removed): (u32, u32)) {
    if added > 0 { ui.label(RichText::new(format!("+{added}")).size(12.5).color(theme::ok(ui))); }
    if removed > 0 { ui.label(RichText::new(format!("−{removed}")).size(12.5).color(theme::danger(ui))); }
}

fn file(ui: &mut Ui, f: &Change, selected: bool) -> egui::Response {
    let (glyph, color) = match f.how { How::Added => (icon::FILE_PLUS, theme::ok(ui)), How::Removed => (icon::FILE_X, theme::danger(ui)), How::Renamed => (icon::FILE_ARROW_UP, theme::warn(ui)), How::Changed => (icon::FILE_TEXT, theme::warn(ui)) };
    let detail = f.lines.map_or_else(|| if f.new { "new".into() } else { String::new() }, |(a, b)| format!("+{a} −{b}"));
    // The name matters more than where it is.
    let (dir, name) = f.path.trim_end_matches('/').rsplit_once('/').unwrap_or(("", &f.path));
    let shown = if dir.is_empty() { name.to_owned() } else { format!("{name}   {dir}") };
    let what = match f.how { How::Added => "Added", How::Removed => "Removed", How::Renamed => "Renamed", How::Changed => "Changed" };
    theme::Row { icon: glyph, color: Some(color), text: &shown, detail: &detail, selected, ..Default::default() }.show(ui).on_hover_text(format!("{what}: {}", f.path))
}

pub fn text(ui: &mut Ui, t: &str, height: f32) {
    let font = FontId::monospace(13.0);
    let row = ui.fonts_mut(|f| f.row_height(&font)) + 2.0;
    let all: Vec<&str> = t.lines().collect();
    egui::Frame::new().fill(ui.visuals().extreme_bg_color).corner_radius(6).inner_margin(6).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::both().id_salt("text").auto_shrink(false).max_height(height - 12.0).show_rows(ui, row, all.len(), |ui, rows| {
            for l in &all[rows] {
                let color = match l.as_bytes().first() { Some(b'+') => theme::ok(ui), Some(b'-') => theme::danger(ui), Some(b'@' | b'\\') => ui.visuals().weak_text_color(), _ => ui.visuals().text_color() };
                let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), row), egui::Sense::hover());
                if l.starts_with(['+', '-']) { ui.painter().rect_filled(rect.with_max_x(ui.clip_rect().right()), 0.0, color.gamma_multiply(0.13)); }
                let shown: String = l.chars().take(2000).collect::<String>().replace('\t', "    ");
                let g = ui.painter().layout_no_wrap(shown, font.clone(), color);
                // Makes room for scrolling to the side.
                ui.expand_to_include_x(rect.left() + g.size().x + 8.0);
                ui.painter().galley(rect.min + vec2(2.0, 1.0), g, color);
            }
        });
    });
}
