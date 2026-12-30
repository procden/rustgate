//! The list of saved connections.

use std::collections::{BTreeMap, BTreeSet};

use egui::{Key, RichText, TextEdit, Ui};
use rustgate_core::{Connection, Protocol, model::{Database, LoginFrom, OpenIn, in_folder}};

use crate::{quick, settings::Page, theme::{self, Row, icon}};

/// Everything the lists and pages can ask the application to do.
pub enum Action {
    Open(String), OpenIn(String, OpenIn), OpenMany(Vec<String>), Quick(Box<Connection>),
    /// Shows a connection, or goes to its tab if it has one.
    Show(String),
    New(Protocol, String), NewLogin, NewFolder(String), Edit(String), EditMany(Vec<String>), Duplicate(String), Beside(String), Favorite(String),
    Mstsc(String), Winbox(String), Wake(String), Check(Vec<String>),
    CopyAddress(String), CopyUser(String), CopyPassword(String),
    Remove(Vec<String>), Move(Vec<String>, String), AskMove(Vec<String>),
    RenameFolder(String), DeleteFolder(String), FolderLogin(String, Option<String>), ExportFolder(String),
    Page(Page), Search, Lock,
}

#[derive(Default)]
pub struct Sidebar {
    pub search: String,
    filter: Option<Protocol>,
    pub selected: BTreeSet<String>,
    /// The folder chosen last, if that was later than any connection.
    pub folder: Option<String>,
    /// Where a range of chosen connections begins, and the order they are shown in.
    anchor: Option<String>,
    order: Vec<String>,
    focus_search: bool,
}

/// Connections being dragged.
#[derive(Clone)]
struct Dragged(Vec<String>);

#[derive(Default)]
struct Folder<'a> { folders: BTreeMap<String, Folder<'a>>, items: Vec<&'a Connection> }

impl<'a> Folder<'a> {
    fn insert(&mut self, path: &str, c: &'a Connection) {
        match path.split_once('/') {
            _ if path.is_empty() => self.items.push(c),
            Some((head, rest)) => self.folders.entry(head.into()).or_default().insert(rest, c),
            None => self.folders.entry(path.into()).or_default().items.push(c),
        }
    }
    fn reserve(&mut self, path: &str) {
        let (head, rest) = path.split_once('/').unwrap_or((path, ""));
        if !head.is_empty() { self.folders.entry(head.into()).or_default().reserve(rest) }
    }
    fn count(&self) -> usize { self.items.len() + self.folders.values().map(Self::count).sum::<usize>() }
}

impl Sidebar {
    pub fn focus_search(&mut self) { self.focus_search = true }

    pub fn clear(&mut self) { *self = Self::default() }

    /// The buttons at the bottom.
    pub fn footer(ui: &mut Ui, deleted: usize) -> Option<Action> {
        let mut action = None;
        ui.add_space(3.0);
        ui.columns_const(|[a, b, c, d, e]: &mut [Ui; 5]| {
            if nav(a, icon::KEY, "Logins", "User names and passwords shared by connections") { action = Some(Action::Page(Page::Logins)) }
            if nav(b, icon::WRENCH, "Tools", "Ping, trace, ports, lookup and Wake on LAN") { action = Some(Action::Page(Page::Tools)) }
            if nav(c, icon::CLOCK_COUNTER_CLOCKWISE, "History", if deleted > 0 { "What was opened, and the recycle bin" } else { "What was opened, and when" }) { action = Some(Action::Page(Page::History)) }
            if nav(d, icon::GEAR_SIX, "Settings", "Settings, import and export") { action = Some(Action::Page(Page::General)) }
            if nav(e, icon::LOCK_KEY, "Lock", "Lock (Ctrl+Shift+L)") { action = Some(Action::Lock) }
        });
        ui.add_space(1.0);
        action
    }

    pub fn ui(&mut self, ui: &mut Ui, db: &Database, open: &BTreeSet<&str>) -> Option<Action> {
        let all = &db.connections[..];
        let mut action = None;
        self.selected.retain(|id| all.iter().any(|c| c.id == *id));
        ui.horizontal(|ui| {
            egui::containers::menu::MenuButton::from_button(theme::primary(format!("{}  New  {}", icon::PLUS, icon::CARET_DOWN))).ui(ui, |ui| {
                ui.set_width(210.0);
                let folder = self.folder.clone().unwrap_or_default();
                for p in Protocol::ALL { if item(ui, theme::protocol_icon(p), &format!("{} connection", p.label()).replace("Website connection", "Website")) { action = Some(Action::New(p, folder.clone())) } }
                ui.separator();
                if item(ui, icon::FOLDER_PLUS, "Folder") { action = Some(Action::NewFolder(folder)) }
                if item(ui, icon::KEY, "Saved login") { action = Some(Action::NewLogin) }
                ui.separator();
                if item(ui, icon::DOWNLOAD_SIMPLE, "Import…") { action = Some(Action::Page(Page::Import)) }
            }).0.on_hover_text("New connection (Ctrl+Shift+N)");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| if ui.button(format!("{}  Search  /", icon::MAGNIFYING_GLASS)).on_hover_text("Press / to search tabs, connections, commands and settings").clicked() { action = Some(Action::Search) });
        });
        let r = ui.add(TextEdit::singleline(&mut self.search).hint_text("Filter, or type an address").desired_width(f32::INFINITY).margin(egui::Margin::symmetric(8, 6)));
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Filter connections"));
        if std::mem::take(&mut self.focus_search) { r.request_focus() }
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        if r.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) { self.search.clear() }
        // Only kinds that exist; with a single one there is nothing to choose.
        let kinds: BTreeSet<Protocol> = all.iter().map(|c| c.protocol).collect();
        if self.filter.is_some_and(|f| !kinds.contains(&f)) { self.filter = None }
        if kinds.len() > 1 {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(1.0, 2.0);
                ui.spacing_mut().button_padding.x = 6.0;
                if ui.add(egui::Button::selectable(self.filter.is_none(), "All")).clicked() { self.filter = None }
                for p in kinds {
                    let on = self.filter == Some(p);
                    let r = ui.add(egui::Button::selectable(on, RichText::new(theme::protocol_icon(p)).size(16.0).color(theme::protocol(ui, p))));
                    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, p.label()));
                    if r.on_hover_text(format!("Only {}", p.label())).clicked() { self.filter = (!on).then_some(p) }
                }
            });
        }
        ui.add_space(2.0);

        let query = self.search.trim().to_owned();
        let mut found: Vec<&Connection> = all.iter().filter(|c| self.filter.is_none_or(|p| c.protocol == p) && c.matches(&query)).collect();
        found.sort_by_key(|c| c.display_name().to_lowercase());
        self.order.clear();
        let range = ui.data_mut(|d| d.remove_temp::<(String, String)>(egui::Id::unique("range")));
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            if all.is_empty() && db.folders.is_empty() && query.is_empty() {
                theme::empty(ui, icon::PLUGS_CONNECTED, "Nothing saved yet", "Add a connection, or bring your list from another program.");
                ui.vertical_centered(|ui| {
                    ui.add_space(6.0);
                    if ui.button(format!("{}  Import", icon::DOWNLOAD_SIMPLE)).clicked() { action = Some(Action::Page(Page::Import)) }
                });
                return;
            }
            if !query.is_empty() {
                if enter && let [c, ..] = found[..] { action = Some(Action::Open(c.id.clone())) }
                for c in &found { self.entry(ui, c, 0, open, &mut action) }
                if found.is_empty() { ui.weak("No saved connection matches."); }
                if (found.is_empty() || query.contains(['.', ':', '@', ' '])) && let Some(c) = quick::parse(&query, self.filter.unwrap_or(Protocol::Ssh)) {
                    ui.add_space(6.0);
                    let text = format!("Connect to {}", c.host);
                    let r = Row { icon: icon::LIGHTNING, color: Some(theme::protocol(ui, c.protocol)), text: &text, detail: c.protocol.label(), ..Default::default() }.show(ui);
                    if r.clicked() || enter && found.is_empty() { action = Some(Action::Quick(Box::new(c))) }
                }
                return;
            }
            if found.iter().any(|c| c.favorite) {
                heading(ui, "FAVORITES");
                ui.push_id("favorites", |ui| for c in found.iter().filter(|c| c.favorite) { self.entry(ui, c, 0, open, &mut action) });
                heading(ui, "ALL CONNECTIONS");
                self.order.clear();
            }
            let mut root = Folder::default();
            for c in found { root.insert(&c.folder, c) }
            // Folders without connections are shown unless only one kind is wanted.
            if self.filter.is_none() { for f in db.folders.keys() { root.reserve(f) } }
            self.folder(ui, &root, "", 0, db, open, &mut action);
            // Dropping on the empty space below moves to the top level.
            let rest = ui.available_size().max(egui::vec2(10.0, 40.0));
            let (rect, r) = ui.allocate_exact_size(rest, egui::Sense::click());
            if r.dnd_hover_payload::<Dragged>().is_some() { ui.painter().text(rect.center_top() + egui::vec2(0.0, 16.0), egui::Align2::CENTER_CENTER, "Move to the top level", egui::FontId::proportional(12.0), ui.visuals().weak_text_color()); }
            if let Some(d) = r.dnd_release_payload::<Dragged>() { action = Some(Action::Move(d.0.clone(), String::new())) }
            if r.clicked() { self.selected.clear(); self.folder = None }
            r.context_menu(|ui| {
                ui.set_width(200.0);
                if item(ui, icon::PLUS, "New connection") { action = Some(Action::New(Protocol::Rdp, String::new())) }
                if item(ui, icon::FOLDER_PLUS, "New folder") { action = Some(Action::NewFolder(String::new())) }
            });
        });
        if let Some((a, b)) = range && let (Some(a), Some(b)) = (self.order.iter().position(|x| *x == a), self.order.iter().position(|x| *x == b)) { self.selected = self.order[a.min(b)..=a.max(b)].iter().cloned().collect() }
        action
    }

    #[expect(clippy::too_many_arguments)]
    fn folder(&mut self, ui: &mut Ui, f: &Folder<'_>, path: &str, depth: usize, db: &Database, open: &BTreeSet<&str>, action: &mut Option<Action>) {
        for (name, sub) in &f.folders {
            let full = if path.is_empty() { name.clone() } else { format!("{path}/{name}") };
            let id = ui.make_persistent_id(("folder", &full));
            let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, true);
            let count = sub.count().to_string();
            // Drawn with last frame's hover state, which is what the pointer sees.
            let drop = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
            let r = Row { depth, icon: if state.is_open() { icon::FOLDER_OPEN } else { icon::FOLDER }, text: name, detail: &count, drop, selected: self.folder.as_deref() == Some(&full), ..Default::default() }.show(ui);
            let hovered = r.dnd_hover_payload::<Dragged>().is_some();
            ui.data_mut(|d| d.insert_temp(id, hovered));
            if let Some(d) = r.dnd_release_payload::<Dragged>() { *action = Some(Action::Move(d.0.clone(), full.clone())) }
            if r.clicked() {
                // The first click shows what is inside; the next one, or one on the picture, folds it.
                let on_icon = r.interact_pointer_pos().is_some_and(|p| p.x < r.rect.left() + 30.0 + depth as f32 * 16.0);
                if on_icon || !state.is_open() || self.folder.as_deref() == Some(&full) { state.toggle(ui) }
                self.selected.clear();
                self.folder = Some(full.clone());
                *action = Some(Action::Show(String::new()));
            }
            r.context_menu(|ui| {
                ui.set_width(210.0);
                if item(ui, icon::PLUS, "New connection here") { *action = Some(Action::New(Protocol::Rdp, full.clone())) }
                if item(ui, icon::FOLDER_PLUS, "New folder here") { *action = Some(Action::NewFolder(full.clone())) }
                if item(ui, icon::PLAY, "Connect to all") { *action = Some(Action::OpenMany(db.connections.iter().filter(|c| in_folder(&c.folder, &full)).map(|c| c.id.clone()).collect())) }
                ui.menu_button(format!("{}   Login for this folder", icon::KEY), |ui| {
                    let now = db.folders.get(&full).and_then(|f| f.login.clone());
                    if ui.radio(now.is_none(), "Same as the folder above").clicked() { *action = Some(Action::FolderLogin(full.clone(), None)) }
                    for l in &db.logins { if ui.radio(now.as_deref() == Some(&l.id), l.display_name()).clicked() { *action = Some(Action::FolderLogin(full.clone(), Some(l.id.clone()))) } }
                    if db.logins.is_empty() && ui.button("New saved login…").clicked() { *action = Some(Action::NewLogin) }
                });
                ui.separator();
                if item(ui, icon::PENCIL_SIMPLE, "Rename or move") { *action = Some(Action::RenameFolder(full.clone())) }
                if item(ui, icon::UPLOAD_SIMPLE, "Export this folder") { *action = Some(Action::ExportFolder(full.clone())) }
                if item(ui, icon::TRASH, "Delete folder") { *action = Some(Action::DeleteFolder(full.clone())) }
            });
            if state.is_open() { self.folder(ui, sub, &full, depth + 1, db, open, action) }
            state.store(ui.ctx());
        }
        for c in &f.items { self.entry(ui, c, depth, open, action) }
    }

    fn entry(&mut self, ui: &mut Ui, c: &Connection, depth: usize, open: &BTreeSet<&str>, action: &mut Option<Action>) {
        self.order.push(c.id.clone());
        let selected = self.selected.contains(&c.id);
        let detail = if c.name.is_empty() { "" } else { c.host.as_str() };
        let r = ui.push_id(&c.id, |ui| Row {
            depth, icon: theme::protocol_icon(c.protocol), color: Some(theme::protocol(ui, c.protocol)), text: c.display_name(), detail, selected,
            marker: open.contains(c.id.as_str()).then(|| theme::ok(ui)), stripe: theme::mark(ui, c.color), ..Default::default()
        }.show(ui)).inner;
        if r.drag_started() && !selected { self.selected = [c.id.clone()].into() }
        if r.dragged() {
            r.dnd_set_drag_payload(Dragged(self.selected.iter().cloned().collect()));
            let n = self.selected.len();
            r.clone().show_tooltip_text(if n > 1 { format!("Move {n} connections") } else { format!("Move {}", c.display_name()) });
        }
        if r.clicked() {
            r.request_focus();
            self.folder = None;
            let m = ui.input(|i| i.modifiers);
            if m.shift && let Some(from) = &self.anchor {
                // The entries below this one are not drawn yet, so the range is taken from the last frame.
                *action = Some(Action::Show(String::new()));
                ui.data_mut(|d| d.insert_temp(egui::Id::unique("range"), (from.clone(), c.id.clone())));
            } else if m.command {
                if selected { self.selected.remove(&c.id); } else { self.selected.insert(c.id.clone()); }
                self.anchor = Some(c.id.clone());
            } else {
                (self.selected, self.anchor) = ([c.id.clone()].into(), Some(c.id.clone()));
                *action = Some(Action::Show(c.id.clone()));
            }
        }
        if r.secondary_clicked() && !selected { self.selected = [c.id.clone()].into() }
        if r.double_clicked() { *action = Some(Action::Open(c.id.clone())) }
        let ids = || if self.selected.contains(&c.id) { self.selected.iter().cloned().collect() } else { vec![c.id.clone()] };
        if r.has_focus() && ui.memory(|m| m.top_modal_layer().is_none()) {
            let key = |k| ui.input(|i| i.key_pressed(k));
            if key(Key::Enter) { *action = Some(Action::Open(c.id.clone())) }
            if key(Key::F2) { *action = Some(Action::Edit(c.id.clone())) }
            if key(Key::Delete) { *action = Some(Action::Remove(ids())) }
        }
        let r = if self.selected.len() > 1 { r } else {
            let port = format!("{} {}", if c.protocol != Protocol::Mikrotik { "Port" } else if c.mikrotik.api { "API port" } else { "WinBox port" }, c.used_port());
            r.on_hover_ui(|ui| {
                ui.strong(c.display_name());
                ui.label(format!("{} {}{}", c.protocol.label(), if c.username.is_empty() { String::new() } else { format!("{}@", c.username) }, c.host));
                if c.protocol != Protocol::Web { ui.weak(port); }
                if !c.tags.is_empty() { ui.weak(format!("Tags: {}", c.tags)); }
                if !c.notes.is_empty() { ui.weak(&c.notes); }
            })
        };
        r.context_menu(|ui| {
            ui.set_width(230.0);
            let many = ids();
            if many.len() > 1 {
                ui.weak(format!("{} selected", many.len()));
                if item(ui, icon::PLAY, "Connect to all") { *action = Some(Action::OpenMany(ids())) }
                if item(ui, icon::PENCIL_SIMPLE, "Edit together…") { *action = Some(Action::EditMany(ids())) }
                if item(ui, icon::FOLDER_SIMPLE_PLUS, "Move to folder…") { *action = Some(Action::AskMove(ids())) }
                ui.separator();
                if item(ui, icon::TRASH, "Delete") { *action = Some(Action::Remove(ids())) }
                return;
            }
            let mut act = |ui: &mut Ui, glyph, label, make: fn(String) -> Action| if item(ui, glyph, label) { *action = Some(make(c.id.clone())) };
            act(ui, icon::PLAY, if c.protocol == Protocol::Web { "Open in the browser" } else { "Connect" }, Action::Open);
            if c.protocol != Protocol::Web {
                act(ui, icon::PLUS_SQUARE, "Open in a new tab", |id| Action::OpenIn(id, OpenIn::Tab));
                act(ui, icon::SQUARE_SPLIT_HORIZONTAL, "Open beside the current tab", Action::Beside);
                act(ui, icon::ARROW_SQUARE_OUT, "Open in its own window", |id| Action::OpenIn(id, OpenIn::Window));
                act(ui, icon::CORNERS_OUT, "Open in full screen", |id| Action::OpenIn(id, OpenIn::FullScreen));
            }
            if cfg!(windows) && c.protocol == Protocol::Rdp { act(ui, icon::ARROW_SQUARE_OUT, "Open in Microsoft client", Action::Mstsc) }
            if c.protocol == Protocol::Mikrotik { act(ui, icon::ARROW_SQUARE_OUT, "Open in WinBox", Action::Winbox) }
            ui.separator();
            act(ui, icon::COPY, "Copy address", Action::CopyAddress);
            if !c.username.is_empty() || c.login != LoginFrom::Own { act(ui, icon::USER, "Copy user name", Action::CopyUser) }
            if !c.password.is_empty() || c.login != LoginFrom::Own { act(ui, icon::KEY, "Copy password", Action::CopyPassword) }
            if !c.mac.is_empty() { act(ui, icon::POWER, "Wake up", Action::Wake) }
            ui.separator();
            act(ui, icon::PENCIL_SIMPLE, "Edit", Action::Edit);
            act(ui, icon::COPY_SIMPLE, "Copy as a new connection", Action::Duplicate);
            act(ui, icon::STAR, if c.favorite { "Remove from favorites" } else { "Add to favorites" }, Action::Favorite);
            act(ui, icon::FOLDER_SIMPLE_PLUS, "Move to folder…", |id| Action::AskMove(vec![id]));
            ui.separator();
            act(ui, icon::TRASH, "Delete", |id| Action::Remove(vec![id]));
        });
    }
}

fn nav(ui: &mut Ui, glyph: &str, name: &str, help: &str) -> bool {
    let (rect, r) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 42.0), egui::Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    let v = ui.visuals();
    if r.hovered() { ui.painter().rect_filled(rect, 7.0, v.widgets.hovered.weak_bg_fill); }
    if r.has_focus() { ui.painter().rect_stroke(rect, 7.0, (1.0, theme::ACCENT), egui::StrokeKind::Inside); }
    let color = if r.hovered() { v.strong_text_color() } else { v.weak_text_color() };
    ui.painter().text(rect.center_top() + egui::vec2(0.0, 14.0), egui::Align2::CENTER_CENTER, glyph, egui::FontId::proportional(18.0), color);
    ui.painter().text(rect.center_bottom() - egui::vec2(0.0, 9.0), egui::Align2::CENTER_CENTER, name, egui::FontId::proportional(11.0), color);
    r.on_hover_text(help).clicked()
}

fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(8.0);
    ui.label(RichText::new(text).size(11.0).weak());
    ui.add_space(2.0);
}

pub fn item(ui: &mut Ui, glyph: &str, label: &str) -> bool {
    ui.add(egui::Button::new(format!("{glyph}   {label}")).frame_when_inactive(false).min_size(egui::vec2(ui.available_width(), 0.0))).clicked()
}
