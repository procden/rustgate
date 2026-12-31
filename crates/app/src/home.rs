//! What is shown while no session is: the start page, or what was chosen in the list.

use std::collections::BTreeSet;

use egui::{Align, Align2, FontId, Layout, RichText, Sense, TextEdit, Ui, vec2};
use rustgate_core::{Connection, Protocol, model::{Database, LoginFrom, OpenIn, in_folder}};

use crate::{quick, settings::Page, sidebar::{Action, item}, theme::{self, icon}, tools::Checks};

pub struct Home { text: String, protocol: Protocol, tried: bool }

impl Default for Home {
    fn default() -> Self { Self { text: String::new(), protocol: Protocol::Rdp, tried: false } }
}

/// A page of limited width in the middle.
fn page(ui: &mut Ui, id: &str, add: impl FnOnce(&mut Ui)) {
    egui::ScrollArea::vertical().id_salt(id).auto_shrink(false).show(ui, |ui| {
        let width = (ui.available_width() - 48.0).min(880.0);
        ui.add_space(22.0);
        ui.horizontal(|ui| {
            ui.add_space(((ui.available_width() - width) / 2.0).max(16.0));
            ui.vertical(|ui| { ui.set_width(width); add(ui); ui.add_space(24.0) });
        });
    });
}

impl Home {
    pub fn ui(&mut self, ui: &mut Ui, db: &Database, selected: &BTreeSet<String>, folder: Option<&str>, open: &BTreeSet<&str>, checks: &Checks) -> Option<Action> {
        let mut action = None;
        let chosen: Vec<&Connection> = db.connections.iter().filter(|c| selected.contains(&c.id)).collect();
        match (&chosen[..], folder) {
            ([c], _) => page(ui, &c.id, |ui| details(ui, db, c, open.contains(c.id.as_str()), checks, &mut action)),
            ([_, ..], _) => page(ui, "many", |ui| {
                title(ui, icon::SELECTION_ALL, theme::ACCENT, &format!("{} connections", chosen.len()), "");
                many(ui, &chosen, &mut action);
                table(ui, db, &chosen, open, checks, &mut action);
            }),
            ([], Some(f)) => page(ui, f, |ui| folder_page(ui, db, f, open, checks, &mut action)),
            _ => page(ui, "home", |ui| self.start(ui, db, &mut action)),
        }
        action
    }

    fn start(&mut self, ui: &mut Ui, db: &Database, action: &mut Option<Action>) {
        let all = &db.connections;
        self.connect(ui, action);
        if all.is_empty() { return first(ui, action) }
        let mut recent: Vec<&Connection> = all.iter().filter(|c| c.last_used > 0).collect();
        recent.sort_by_key(|c| std::cmp::Reverse(c.last_used));
        recent.truncate(6);
        cards(ui, "Recent", &recent, true, action);
        let favorites: Vec<&Connection> = all.iter().filter(|c| c.favorite).take(12).collect();
        cards(ui, "Favorites", &favorites, false, action);
        if recent.is_empty() && favorites.is_empty() { ui.weak("Double-click a connection on the left to open it. Recent connections and favorites appear here."); }
    }

    fn connect(&mut self, ui: &mut Ui, action: &mut Option<Action>) {
        theme::section(ui, "Quick connect", "Type an address to connect without saving it, for example admin@192.0.2.1:2222.", |ui| {
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("quick protocol").width(120.0).selected_text(format!("{}  {}", theme::protocol_icon(self.protocol), self.protocol.label())).show_ui(ui, |ui| {
                    for p in Protocol::ALL { ui.selectable_value(&mut self.protocol, p, format!("{}  {}", theme::protocol_icon(p), p.label())); }
                });
                let r = ui.add(TextEdit::singleline(&mut self.text).hint_text(if self.protocol == Protocol::Web { "https://…" } else { "user@address:port" }).desired_width(ui.available_width() - 120.0).margin(vec2(10.0, 7.0)));
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Quick connect address"));
                let go = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if r.changed() { self.tried = false }
                if ui.add(theme::primary("Connect").min_size(vec2(100.0, 32.0))).clicked() || go {
                    match quick::parse(&self.text, self.protocol) {
                        Some(c) => { *action = Some(Action::Quick(Box::new(c))); self.text.clear() }
                        None => self.tried = true,
                    }
                }
            });
            if self.tried { theme::notice(ui, theme::danger(ui), icon::WARNING_CIRCLE, "That is not an address. Use user@address:port, where only the address is needed."); }
        });
    }
}

fn first(ui: &mut Ui, action: &mut Option<Action>) {
    theme::section(ui, "Start your list", "Everything you save is encrypted with your master password.", |ui| ui.horizontal(|ui| {
        if ui.add(theme::primary(format!("{}  New connection", icon::PLUS))).clicked() { *action = Some(Action::New(Protocol::Rdp, String::new())) }
        if ui.button(format!("{}  Import from another program", icon::DOWNLOAD_SIMPLE)).clicked() { *action = Some(Action::Page(Page::Import)) }
    }));
    ui.weak("Import reads Remote Desktop Manager, mRemoteNG, WinBox, PuTTY, .rdp files, OpenSSH and CSV.");
}

fn title(ui: &mut Ui, glyph: &str, color: egui::Color32, text: &str, below: &str) {
    ui.horizontal(|ui| {
        egui::Frame::new().fill(color.gamma_multiply(0.15)).corner_radius(12).inner_margin(11).show(ui, |ui| ui.label(RichText::new(glyph).size(28.0).color(color)));
        ui.vertical(|ui| {
            ui.add_space(3.0);
            ui.add(egui::Label::new(theme::name(text, 23.0, Some(ui.visuals().strong_text_color()))).truncate());
            if !below.is_empty() { ui.weak(below); }
        });
    });
    ui.add_space(8.0);
}

fn line(ui: &mut Ui, name: &str, value: &str, copy: Option<(&str, Action)>, action: &mut Option<Action>) {
    ui.weak(name);
    ui.horizontal(|ui| {
        ui.add(egui::Label::new(value).truncate());
        if let Some((help, a)) = copy && theme::icon_button(ui, icon::COPY, help).clicked() { *action = Some(a) }
    });
    ui.end_row();
}

fn details(ui: &mut Ui, db: &Database, c: &Connection, open: bool, checks: &Checks, action: &mut Option<Action>) {
    let id = || c.id.clone();
    let full = db.with_login(c);
    let below = [c.protocol.label(), if c.folder.is_empty() { "" } else { &c.folder }].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("  ·  ");
    title(ui, theme::protocol_icon(c.protocol), theme::protocol(ui, c.protocol), c.display_name(), &below);
    if open || !c.tags.is_empty() {
        ui.horizontal_wrapped(|ui| {
            if open { theme::chip(ui, "Connected", theme::ok(ui)) }
            for t in c.tags.split(',').map(str::trim).filter(|t| !t.is_empty()) { theme::chip(ui, t, ui.visuals().weak_text_color()) }
        });
        ui.add_space(4.0);
    }
    ui.horizontal(|ui| {
        let web = c.protocol == Protocol::Web;
        if ui.add(theme::primary(format!("{}  {}", icon::PLAY, if web { "Open in the browser" } else if open { "Go to the session" } else { "Connect" })).min_size(vec2(140.0, 34.0))).clicked() { *action = Some(Action::Open(id())) }
        if !web {
            if open && ui.button(format!("{}  New tab", icon::PLUS_SQUARE)).on_hover_text("Open it a second time").clicked() { *action = Some(Action::OpenIn(id(), OpenIn::Tab)) }
            if ui.button(format!("{}  Own window", icon::ARROW_SQUARE_OUT)).clicked() { *action = Some(Action::OpenIn(id(), OpenIn::Window)) }
            if ui.button(format!("{}  Full screen", icon::CORNERS_OUT)).clicked() { *action = Some(Action::OpenIn(id(), OpenIn::FullScreen)) }
        }
        if ui.button(format!("{}  Edit", icon::PENCIL_SIMPLE)).clicked() { *action = Some(Action::Edit(id())) }
        if theme::toggle(ui, c.favorite, icon::STAR, "", "Favorite").clicked() { *action = Some(Action::Favorite(id())) }
        ui.menu_button(icon::DOTS_THREE, |ui| {
            ui.set_width(220.0);
            if cfg!(windows) && c.protocol == Protocol::Rdp && item(ui, icon::ARROW_SQUARE_OUT, "Open in Microsoft client") { *action = Some(Action::Mstsc(id())) }
            if c.protocol == Protocol::Mikrotik && item(ui, icon::ARROW_SQUARE_OUT, "Open in WinBox") { *action = Some(Action::Winbox(id())) }
            if item(ui, icon::COPY_SIMPLE, "Copy as a new connection") { *action = Some(Action::Duplicate(id())) }
            if item(ui, icon::FOLDER_SIMPLE_PLUS, "Move to folder…") { *action = Some(Action::AskMove(vec![id()])) }
            ui.separator();
            if item(ui, icon::TRASH, "Delete") { *action = Some(Action::Remove(vec![id()])) }
        });
    });
    ui.add_space(12.0);
    theme::section(ui, "Access", "", |ui| egui::Grid::new("access").num_columns(2).min_col_width(130.0).spacing([16.0, 5.0]).show(ui, |ui| {
        line(ui, "Address", &c.address(), Some(("Copy address", Action::CopyAddress(id()))), action);
        if !c.via.is_empty() { line(ui, "Goes through", db.find(&c.via).map_or("A connection that was deleted", |v| v.display_name()), None, action) }
        if c.protocol == Protocol::Web { return }
        let source = match (&c.login, db.login_of(c)) {
            (LoginFrom::Own, _) => String::new(),
            (LoginFrom::Folder, Some(l)) => format!("{}, from the folder", l.display_name()),
            (LoginFrom::Folder, None) => "From the folder, which has none yet".into(),
            (LoginFrom::Saved(_), Some(l)) => l.display_name().into(),
            (LoginFrom::Saved(_), None) => "A saved login that was deleted".into(),
        };
        if !source.is_empty() { line(ui, "Login", &source, None, action) }
        if full.username.is_empty() { line(ui, "User name", "Asked when connecting", None, action) } else { line(ui, "User name", &full.username, Some(("Copy user name", Action::CopyUser(id()))), action) }
        if !full.password.is_empty() { line(ui, "Password", "••••••••••", Some(("Copy password", Action::CopyPassword(id()))), action) }
        if !full.ssh.key_path.is_empty() && c.protocol.is_ssh() { line(ui, "Private key", &full.ssh.key_path, None, action) }
    }));
    if c.protocol != Protocol::Web {
        theme::section(ui, "Status", "", |ui| ui.horizontal(|ui| {
            if c.via.is_empty() {
                checks.show(ui, &c.id);
                if ui.button("Check now").clicked() { *action = Some(Action::Check(vec![id()])) }
            } else { ui.weak("Only reachable through another server, so it cannot be checked from here."); }
            if !c.mac.is_empty() && ui.button(format!("{}  Wake up", icon::POWER)).clicked() { *action = Some(Action::Wake(id())) }
        }));
    }
    if c.protocol.is_ssh() && !c.ssh.forwards.is_empty() {
        theme::section(ui, "Tunnels", "Open while the connection is.", |ui| for f in &c.ssh.forwards { ui.label(format!("{}  {}", icon::PATH, f.describe())); });
    }
    if !c.notes.trim().is_empty() { theme::section(ui, "Notes", "", |ui| ui.add(egui::Label::new(&c.notes).wrap())); }
    let visits: Vec<_> = db.history.iter().rev().filter(|v| v.id == c.id).take(5).collect();
    if !visits.is_empty() {
        theme::section(ui, "Last visits", "", |ui| for v in visits {
            ui.horizontal(|ui| {
                let (g, color) = if v.error.is_some() { (icon::WARNING_CIRCLE, theme::warn(ui)) } else { (icon::CHECK_CIRCLE, theme::ok(ui)) };
                ui.label(RichText::new(g).color(color));
                ui.label(theme::date(v.at as i64, "%Y-%m-%d %H:%M"));
                ui.weak(if v.seconds > 0 { theme::duration(v.seconds) } else { String::new() });
                if let Some(e) = &v.error { ui.add(egui::Label::new(RichText::new(e).weak()).truncate()).on_hover_text(e); }
            });
        });
    }
}

fn many(ui: &mut Ui, chosen: &[&Connection], action: &mut Option<Action>) {
    let ids = || chosen.iter().map(|c| c.id.clone()).collect::<Vec<_>>();
    ui.horizontal_wrapped(|ui| {
        if ui.add(theme::primary(format!("{}  Connect to all", icon::PLAY)).min_size(vec2(140.0, 34.0))).clicked() { *action = Some(Action::OpenMany(ids())) }
        if ui.button(format!("{}  Edit together", icon::PENCIL_SIMPLE)).clicked() { *action = Some(Action::EditMany(ids())) }
        if ui.button(format!("{}  Move", icon::FOLDER_SIMPLE_PLUS)).clicked() { *action = Some(Action::AskMove(ids())) }
        if ui.button(format!("{}  Check all", icon::PULSE)).on_hover_text("Finds out which of them answer").clicked() { *action = Some(Action::Check(ids())) }
        if ui.button(format!("{}  Delete", icon::TRASH)).clicked() { *action = Some(Action::Remove(ids())) }
    });
    ui.add_space(10.0);
}

fn folder_page(ui: &mut Ui, db: &Database, path: &str, open: &BTreeSet<&str>, checks: &Checks, action: &mut Option<Action>) {
    let inside: Vec<&Connection> = db.connections.iter().filter(|c| in_folder(&c.folder, path)).collect();
    let (above, name) = path.rsplit_once('/').unwrap_or(("", path));
    title(ui, icon::FOLDER_OPEN, theme::ACCENT, name, &[above, &theme::count(inside.len(), "connection", "connections")].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("  ·  "));
    if inside.is_empty() {
        ui.horizontal(|ui| {
            if ui.add(theme::primary(format!("{}  New connection here", icon::PLUS))).clicked() { *action = Some(Action::New(Protocol::Rdp, path.into())) }
            if ui.button(format!("{}  Delete folder", icon::TRASH)).clicked() { *action = Some(Action::DeleteFolder(path.into())) }
        });
        ui.add_space(8.0);
    } else { many(ui, &inside, action) }
    theme::section(ui, "Login for this folder", "Connections below can use it by choosing \"From the folder\" as their login. Change it here once, and it changes for all of them.", |ui| ui.horizontal(|ui| {
        let own = db.folders.get(path).and_then(|f| f.login.as_ref());
        let shown = match own { Some(id) => db.logins.iter().find(|l| l.id == *id).map_or("Deleted", |l| l.display_name()).to_owned(), None => db.folder_login(path).map_or("None".into(), |l| format!("{} (from the folder above)", l.display_name())) };
        egui::ComboBox::from_id_salt("folder login").width(280.0).selected_text(shown).show_ui(ui, |ui| {
            if ui.selectable_label(own.is_none(), "Same as the folder above").clicked() { *action = Some(Action::FolderLogin(path.into(), None)) }
            for l in &db.logins { if ui.selectable_label(own == Some(&l.id), l.display_name()).clicked() { *action = Some(Action::FolderLogin(path.into(), Some(l.id.clone()))) } }
        });
        if ui.button("New login").clicked() { *action = Some(Action::NewLogin) }
    }));
    table(ui, db, &inside, open, checks, action);
}

fn table(ui: &mut Ui, db: &Database, items: &[&Connection], open: &BTreeSet<&str>, checks: &Checks, action: &mut Option<Action>) {
    if items.is_empty() { return }
    let mut sorted = items.to_vec();
    sorted.sort_by_cached_key(|c| (c.folder.to_lowercase(), Database::order(c)));
    theme::card(ui, |ui| {
        let width = ui.available_width();
        for c in sorted.iter().take(300) {
            let (rect, r) = ui.allocate_exact_size(vec2(width, 32.0), Sense::click());
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, c.display_name()));
            if r.hovered() { ui.painter().rect_filled(rect, 6.0, ui.visuals().widgets.hovered.weak_bg_fill); }
            ui.scope_builder(egui::UiBuilder::new().max_rect(rect.shrink2(vec2(6.0, 0.0))).layout(Layout::left_to_right(Align::Center)), |ui| {
                ui.label(RichText::new(theme::protocol_icon(c.protocol)).size(17.0).color(theme::protocol(ui, c.protocol)));
                let cell = |ui: &mut Ui, w: f32, text: egui::WidgetText| { ui.allocate_ui_with_layout(vec2(w, 28.0), Layout::left_to_right(Align::Center), |ui| { ui.set_min_width(w); ui.add(egui::Label::new(text).truncate().selectable(false)) }); };
                cell(ui, width * 0.30, theme::name(c.display_name(), 14.0, None));
                cell(ui, width * 0.26, RichText::new(c.address()).weak().into());
                cell(ui, width * 0.15, RichText::new(db.with_login(c).username.clone()).weak().into());
                if open.contains(c.id.as_str()) { theme::dot(ui, theme::ok(ui)); ui.label("Connected"); } else if c.protocol != Protocol::Web && c.via.is_empty() { checks.show(ui, &c.id) }
            });
            if r.double_clicked() { *action = Some(Action::Open(c.id.clone())) } else if r.clicked() { *action = Some(Action::Show(c.id.clone())) }
        }
        if sorted.len() > 300 { ui.weak(format!("and {} more", sorted.len() - 300)); }
    });
}

fn cards(ui: &mut Ui, title: &str, items: &[&Connection], ago: bool, action: &mut Option<Action>) {
    if items.is_empty() { return }
    ui.add_space(8.0);
    ui.label(RichText::new(title).size(16.0).strong());
    let columns = ((ui.available_width() / 260.0) as usize).max(1);
    let width = (ui.available_width() - 10.0 * (columns - 1) as f32) / columns as f32;
    egui::Grid::new(title).spacing(vec2(10.0, 10.0)).show(ui, |ui| for (i, c) in items.iter().enumerate() {
        if card(ui, c, width, ago).clicked() { *action = Some(Action::Open(c.id.clone())) }
        if (i + 1) % columns == 0 { ui.end_row() }
    });
}

fn card(ui: &mut Ui, c: &Connection, width: f32, ago: bool) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(width, 62.0), Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Connect to {}", c.display_name())));
    let v = ui.visuals();
    let p = ui.painter().with_clip_rect(rect);
    p.rect_filled(rect, 9.0, if r.hovered() { v.widgets.hovered.weak_bg_fill } else { v.window_fill });
    p.rect_stroke(rect, 9.0, if r.has_focus() { egui::Stroke::new(1.0, theme::ACCENT) } else { v.widgets.noninteractive.bg_stroke }, egui::StrokeKind::Inside);
    if let Some(m) = theme::mark(ui, c.color) { p.rect_filled(egui::Rect::from_min_size(rect.min + vec2(0.0, 14.0), vec2(3.0, rect.height() - 28.0)), 2.0, m); }
    p.text(rect.left_center() + vec2(14.0, 0.0), Align2::LEFT_CENTER, theme::protocol_icon(c.protocol), FontId::proportional(24.0), theme::protocol(ui, c.protocol));
    let x = rect.left() + 50.0;
    let line = |text: String, size: f32, color| theme::name(&text, size, Some(color)).into_galley(ui, Some(egui::TextWrapMode::Truncate), rect.right() - x - 10.0, FontId::proportional(size));
    p.galley(egui::pos2(x, rect.top() + 12.0), line(c.display_name().into(), 14.0, v.strong_text_color()), v.text_color());
    let mut detail = if c.name.is_empty() { c.protocol.label().to_owned() } else { c.host.clone() };
    if ago { detail += &format!("  ·  {}", theme::since(c.last_used)) }
    p.galley(egui::pos2(x, rect.top() + 34.0), line(detail, 12.0, v.weak_text_color()), v.weak_text_color());
    r
}
