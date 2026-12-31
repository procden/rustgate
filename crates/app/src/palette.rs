//! Search over everything: open tabs, connections, commands and settings.

use egui::{Key, RichText, TextEdit, Ui};
use rustgate_core::{Protocol, model::Database};

use crate::{quick, settings::{PAGES, Page}, sidebar::Action, theme::{self, Row, icon}};

#[derive(Default)]
pub struct Palette { text: String, at: usize }

/// What was chosen.
pub enum Chosen { Tab(u64), Act(Action), Command(Command) }

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Command { ToggleList, ExpandAll, CollapseAll, FullScreen, Detach, AttachAll, Reconnect, Disconnect, CloseTab, CloseAll, Home, Files, Find, Compose, EditFile, Duplicate, Columns, Rows, Grid, Alone }

struct Hit { score: u32, icon: &'static str, color: Option<egui::Color32>, text: String, detail: String, go: Chosen }

/// How well `text` answers `query`: every word has to appear. Beginnings count more.
pub fn score(query: &str, text: &str, more: &str) -> Option<u32> {
    let (text, more) = (text.to_lowercase(), more.to_lowercase());
    query.to_lowercase().split_whitespace().try_fold(0, |sum, w| {
        let s = if text.starts_with(w) { 8 } else if text.split(|c: char| !c.is_alphanumeric()).any(|t| t.starts_with(w)) { 5 } else if text.contains(w) { 3 } else if more.contains(w) { 1 } else { return None };
        Some(sum + s)
    })
}

const COMMANDS: [(Command, &str, &str, &str, bool); 20] = [
    (Command::FullScreen, icon::CORNERS_OUT, "Full screen", "Ctrl+Alt+Enter", true),
    (Command::Detach, icon::ARROW_SQUARE_OUT, "Move this tab to its own window", "detach", true),
    (Command::Duplicate, icon::COPY_SIMPLE, "Duplicate this tab", "second session same server again", true),
    (Command::Columns, icon::SQUARE_SPLIT_HORIZONTAL, "Show tabs side by side", "split view beside columns", true),
    (Command::Rows, icon::SQUARE_SPLIT_VERTICAL, "Show tabs one above the other", "split view rows stacked", true),
    (Command::Grid, icon::GRID_FOUR, "Show tabs in a grid", "split view tiles", true),
    (Command::Alone, icon::SQUARE, "Show one tab at a time", "split view end single", true),
    (Command::AttachAll, icon::ARROW_SQUARE_IN, "Bring all windows back", "attach", false),
    (Command::Files, icon::FOLDERS, "Show or hide the files of this server", "sftp", true),
    (Command::Compose, icon::PENCIL_SIMPLE, "Edit what I am typing in this terminal", "Ctrl+Shift+E text editor command", true),
    (Command::EditFile, icon::FILE_TEXT, "Edit a file on this server", "text editor open", true),
    (Command::Find, icon::MAGNIFYING_GLASS, "Find in this terminal", "Ctrl+Shift+F", true),
    (Command::Reconnect, icon::ARROW_CLOCKWISE, "Reconnect", "", true),
    (Command::Disconnect, icon::PLUGS, "Disconnect", "", true),
    (Command::CloseTab, icon::X, "Close tab", "Ctrl+Shift+W", true),
    (Command::CloseAll, icon::X_SQUARE, "Close all tabs", "", true),
    (Command::Home, icon::HOUSE, "Home", "", false),
    (Command::ExpandAll, icon::ARROWS_OUT_LINE_VERTICAL, "Expand all folders", "open list tree", false),
    (Command::CollapseAll, icon::ARROWS_IN_LINE_VERTICAL, "Collapse all folders", "close fold compact list tree", false),
    (Command::ToggleList, icon::SIDEBAR_SIMPLE, "Show or hide the list", "Ctrl+Shift+B", false),
];

impl Palette {
    /// `None` while it stays open; `Some(None)` closes it.
    pub fn ui(&mut self, ctx: &egui::Context, db: &Database, tabs: &[(u64, String, Protocol)], has_tab: bool) -> Option<Option<Chosen>> {
        let mut out = None;
        let area = egui::Modal::default_area(egui::Id::unique("palette")).anchor(egui::Align2::CENTER_TOP, [0.0, 70.0]);
        let modal = egui::Modal::new(egui::Id::unique("palette")).area(area).frame(egui::Frame::popup(&ctx.global_style()).inner_margin(12).corner_radius(12)).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 80.0).min(620.0));
            let step = |k| ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, k));
            let (down, up) = (step(Key::ArrowDown), step(Key::ArrowUp));
            let r = ui.add(TextEdit::singleline(&mut self.text).hint_text("Search connections, tabs, commands and settings").font(egui::FontId::proportional(17.0)).desired_width(f32::INFINITY).margin(egui::vec2(10.0, 9.0)));
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Search everything"));
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if r.changed() { self.at = 0 }
            if !r.has_focus() && !enter { r.request_focus() }
            let mut hits = self.hits(ui, db, tabs, has_tab);
            let n = hits.len();
            if n == 0 { theme::empty(ui, icon::MAGNIFYING_GLASS, "Nothing found", "Type part of a name, an address, a tag or a command."); return }
            if down { self.at = (self.at + 1) % n }
            if up { self.at = (self.at + n - 1) % n }
            self.at = self.at.min(n - 1);
            ui.add_space(4.0);
            let mut chosen = enter.then_some(self.at);
            egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                for (i, h) in hits.iter().enumerate() {
                    let r = Row { icon: h.icon, color: h.color, text: &h.text, detail: &h.detail, selected: i == self.at, ..Default::default() }.show(ui);
                    if i == self.at && (down || up) { r.scroll_to_me(None) }
                    if r.clicked() { chosen = Some(i) }
                }
            });
            ui.add_space(4.0);
            ui.label(RichText::new(format!("{} {}  to choose      Enter  to open      Esc  to close", icon::ARROW_UP, icon::ARROW_DOWN)).size(12.0).weak());
            if let Some(i) = chosen { out = Some(Some(hits.swap_remove(i).go)) }
        });
        if out.is_none() && modal.should_close() { out = Some(None) }
        out
    }

    fn hits(&self, ui: &Ui, db: &Database, tabs: &[(u64, String, Protocol)], has_tab: bool) -> Vec<Hit> {
        let q = self.text.trim();
        let mut v: Vec<Hit> = vec![];
        let color = |p| Some(theme::protocol(ui, p));
        for (id, name, p) in tabs {
            if let Some(s) = score(q, name, "open tab") { v.push(Hit { score: s * 4 + 6, icon: theme::protocol_icon(*p), color: color(*p), text: name.clone(), detail: "Open tab".into(), go: Chosen::Tab(*id) }) }
        }
        for c in &db.connections {
            let more = format!("{} {} {} {} {}", c.host, c.username, c.folder, c.tags, c.protocol.label());
            let Some(s) = score(q, c.display_name(), &more) else { continue };
            // Those used lately come first among equals.
            let recent = if c.last_used == 0 { 0 } else { 3 - (theme::now().saturating_sub(c.last_used) / 604_800).min(3) as u32 };
            v.push(Hit { score: s * 4 + 2 + recent, icon: theme::protocol_icon(c.protocol), color: color(c.protocol), text: c.display_name().into(), detail: if c.folder.is_empty() { c.host.clone() } else { format!("{}  ·  {}", c.host, c.folder) }, go: Chosen::Act(Action::Open(c.id.clone())) });
        }
        if !q.is_empty() {
            for (command, icon, name, more, tab) in COMMANDS {
                if (has_tab || !tab) && let Some(s) = score(q, name, more) { v.push(Hit { score: s * 4, icon, color: None, text: name.into(), detail: more.into(), go: Chosen::Command(command) }) }
            }
            for p in Protocol::ALL { if let Some(s) = score(q, &format!("New {} connection", p.label()), "add create") { v.push(Hit { score: s * 4, icon: icon::PLUS, color: None, text: format!("New {} connection", p.label()), detail: String::new(), go: Chosen::Act(Action::New(p, String::new())) }) } }
            if let Some(s) = score(q, "Lock", "Ctrl+Shift+L") { v.push(Hit { score: s * 4, icon: icon::LOCK_KEY, color: None, text: "Lock".into(), detail: "Ctrl+Shift+L".into(), go: Chosen::Act(Action::Lock) }) }
            for p in PAGES { if let Some(s) = score(q, p.name, &format!("{} {} settings", p.words, p.group)) { v.push(Hit { score: s * 4, icon: p.icon, color: None, text: p.name.into(), detail: p.group.into(), go: Chosen::Act(Action::Page(p.page)) }) } }
            if q.contains(['.', ':', '@']) && let Some(c) = quick::parse(q, Protocol::Ssh) { v.push(Hit { score: 1, icon: icon::LIGHTNING, color: color(c.protocol), text: format!("Connect to {}", c.host), detail: c.protocol.label().into(), go: Chosen::Act(Action::Quick(Box::new(c))) }) }
        } else { v.push(Hit { score: 0, icon: icon::GEAR_SIX, color: None, text: "Settings".into(), detail: String::new(), go: Chosen::Act(Action::Page(Page::General)) }) }
        v.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.text.to_lowercase().cmp(&b.text.to_lowercase())));
        v.truncate(60);
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beginnings_win_and_every_word_counts() {
        assert!(score("web", "Web server", "") > score("web", "Old web server", ""));
        assert!(score("web", "Old web server", "") > score("web", "Cobweb", ""));
        assert!(score("web", "Cobweb", "") > score("web", "Shop", "web.example.com"));
        assert_eq!((score("web mail", "Web server", ""), score("", "x", "")), (None, Some(0)));
    }
}
