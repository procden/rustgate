//! The list of saved connections.

use std::collections::{BTreeMap, BTreeSet};

use egui::{Key, RichText, TextEdit, Ui};
use rustgate_core::{Connection, Protocol, model::{Database, LoginFrom, OpenIn, in_folder, parent}};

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
    /// Puts connections before or after another one.
    Place(Vec<String>, String, bool),
    /// Puts a folder into another one, and before or after one of those in it.
    PlaceFolder(String, String, Option<(String, bool)>),
    /// Moves a connection or a folder one place up, or down.
    Shift(String, bool), ShiftFolder(String, bool),
    /// Orders what is in a folder by name again.
    SortByName(String),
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
    /// Folders that show what is in them. All others are closed.
    opened: BTreeSet<String>,
    /// While only one kind is shown it is the other way round, as its connections would be hidden otherwise.
    shut: BTreeSet<String>,
    /// A closed folder that something is held over, and since when.
    held: Option<(String, f64)>,
}

/// What is being dragged.
enum Dragged { Items(Vec<String>), Folder(String) }

/// Where it would land on an entry.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Spot { Before, Into, After }

/// The place on an entry that the pointer is over. Near its edges it means the gap between two entries.
fn spot(r: &egui::Response, edge: f32) -> Option<Spot> {
    let y = (r.ctx.pointer_interact_pos()?.y - r.rect.top()) / r.rect.height();
    Some(if y < edge { Spot::Before } else if y > 1.0 - edge { Spot::After } else { Spot::Into })
}

/// Names what is being dragged, beside the pointer.
fn carried(r: &egui::Response, text: &str) { egui::Tooltip::always_open(r.ctx.clone(), r.layer_id, r.id.with("carried"), egui::PopupAnchor::Pointer).gap(14.0).show(|ui| ui.label(text)); }

/// Shows where something would land.
fn show_spot(ui: &Ui, r: egui::Rect, depth: usize, at: Spot) {
    if at == Spot::Into { ui.painter().rect_stroke(r, 6.0, (1.5, theme::ACCENT), egui::StrokeKind::Inside); return }
    let (x, y) = (r.left() + 8.0 + depth as f32 * 16.0, if at == Spot::Before { r.top() - 0.5 } else { r.bottom() + 0.5 });
    // The next entry must not cover it.
    let p = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("spot"))).with_clip_rect(ui.clip_rect());
    p.hline(x + 3.0..=r.right() - 4.0, y, (2.0, theme::ACCENT));
    p.circle_stroke(egui::pos2(x, y), 3.0, (2.0, theme::ACCENT));
}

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
    fn has(&self, open: &BTreeSet<&str>) -> bool { self.items.iter().any(|c| open.contains(c.id.as_str())) || self.folders.values().any(|f| f.has(open)) }
    fn paths(&self, above: &str, out: &mut BTreeSet<String>) {
        for (name, f) in &self.folders {
            let full = if above.is_empty() { name.clone() } else { format!("{above}/{name}") };
            f.paths(&full, out);
            out.insert(full);
        }
    }
    fn count(&self) -> usize { self.items.len() + self.folders.values().map(Self::count).sum::<usize>() }
}

impl Sidebar {
    pub fn focus_search(&mut self) { self.focus_search = true }

    /// Forgets what was chosen. Folders stay as they are.
    pub fn clear(&mut self) { *self = Self { opened: std::mem::take(&mut self.opened), ..Self::default() } }

    fn is_open(&self, folder: &str) -> bool { if self.filter.is_some() { !self.shut.contains(folder) } else { self.opened.contains(folder) } }

    fn set_open(&mut self, folder: &str, open: bool) {
        let (set, add) = if self.filter.is_some() { (&mut self.shut, !open) } else { (&mut self.opened, open) };
        if add { set.insert(folder.into()); } else { set.remove(folder); }
    }

    /// Opens a folder and those it is in, to show something new.
    pub fn reveal(&mut self, folder: &str) {
        let mut at = Some(folder);
        while let Some(f) = at { if !f.is_empty() { self.set_open(f, true) } at = parent(f); }
    }

    /// Opens or closes all folders.
    pub fn open_all(&mut self, db: &Database, open: bool) {
        let all = || db.all_folders().into_iter().collect();
        if self.filter.is_some() { self.shut = if open { BTreeSet::new() } else { all() } } else { self.opened = if open { all() } else { BTreeSet::new() } }
    }

    /// A folder has another path now, and so has everything in it.
    pub fn renamed(&mut self, from: &str, to: &str) {
        for set in [&mut self.opened, &mut self.shut] { *set = std::mem::take(set).into_iter().map(|f| if in_folder(&f, from) { format!("{to}{}", &f[from.len()..]) } else { f }).collect() }
        if let Some(f) = self.folder.as_mut().filter(|f| in_folder(f, from)) { *f = format!("{to}{}", &f[from.len()..]) }
    }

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
        let was = self.filter;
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
        if self.filter != was { self.shut.clear() }
        ui.add_space(2.0);

        let query = self.search.trim().to_owned();
        let mut found: Vec<&Connection> = all.iter().filter(|c| self.filter.is_none_or(|p| c.protocol == p) && c.matches(&query)).collect();
        if query.is_empty() { found.sort_by_cached_key(|c| Database::order(c)) } else { found.sort_by_cached_key(|c| c.display_name().to_lowercase()) }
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
                for c in &found { self.entry(ui, c, 0, false, open, &mut action) }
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
                let mut favorites: Vec<&&Connection> = found.iter().filter(|c| c.favorite).collect();
                favorites.sort_by_cached_key(|c| c.display_name().to_lowercase());
                ui.push_id("favorites", |ui| for c in favorites { self.entry(ui, c, 0, false, open, &mut action) });
                if db.all_folders().is_empty() { heading(ui, "ALL CONNECTIONS") }
                self.order.clear();
            }
            let mut root = Folder::default();
            for c in found { root.insert(&c.folder, c) }
            // Folders without connections are shown unless only one kind is wanted.
            if self.filter.is_none() { for f in db.folders.keys() { root.reserve(f) } }
            if !root.folders.is_empty() {
                let mut paths = BTreeSet::new();
                root.paths("", &mut paths);
                let (some, all) = (paths.iter().any(|p| self.is_open(p)), paths.iter().all(|p| self.is_open(p)));
                ui.horizontal(|ui| {
                    ui.label(RichText::new("ALL CONNECTIONS").size(11.0).weak());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        if ui.add_enabled_ui(some, |ui| theme::icon_button(ui, icon::ARROWS_IN_LINE_VERTICAL, "Collapse all folders")).inner.clicked() { self.open_all(db, false) }
                        if ui.add_enabled_ui(!all, |ui| theme::icon_button(ui, icon::ARROWS_OUT_LINE_VERTICAL, "Expand all folders")).inner.clicked() { self.open_all(db, true) }
                    });
                });
            }
            self.folder(ui, &root, "", 0, db, open, &mut action);
            // What is dragged to the edge moves the list on.
            if egui::DragAndDrop::has_payload_of_type::<Dragged>(ui.ctx()) && let Some(p) = ui.ctx().pointer_interact_pos() {
                let view = ui.clip_rect();
                let by = if !view.x_range().contains(p.x) { 0.0 } else if p.y < view.top() + 24.0 { 6.0 } else if p.y > view.bottom() - 24.0 { -6.0 } else { 0.0 };
                if by != 0.0 { ui.scroll_with_delta(egui::vec2(0.0, by)); ui.ctx().request_repaint() }
            } else { self.held = None }
            // Dropping on the empty space below moves to the top level.
            let rest = ui.available_size().max(egui::vec2(10.0, 40.0));
            let (rect, r) = ui.allocate_exact_size(rest, egui::Sense::click());
            if r.dnd_hover_payload::<Dragged>().is_some() { show_spot(ui, rect.with_max_y(rect.top()), 0, Spot::Before); ui.painter().text(rect.center_top() + egui::vec2(0.0, 16.0), egui::Align2::CENTER_CENTER, "Move to the top level", egui::FontId::proportional(12.0), ui.visuals().weak_text_color()); }
            if let Some(d) = r.dnd_release_payload::<Dragged>() { action = Some(match &*d { Dragged::Items(ids) => Action::Move(ids.clone(), String::new()), Dragged::Folder(f) => Action::PlaceFolder(f.clone(), String::new(), db.folders_in("").into_iter().rfind(|x| x != f).map(|x| (x, true))) }) }
            if r.clicked() { self.selected.clear(); self.folder = None }
            r.context_menu(|ui| {
                ui.set_width(200.0);
                if item(ui, icon::PLUS, "New connection") { action = Some(Action::New(Protocol::Rdp, String::new())) }
                if item(ui, icon::FOLDER_PLUS, "New folder") { action = Some(Action::NewFolder(String::new())) }
                ui.separator();
                self.all_items(ui, db, "", &mut action);
            });
        });
        if let Some((a, b)) = range && let (Some(a), Some(b)) = (self.order.iter().position(|x| *x == a), self.order.iter().position(|x| *x == b)) { self.selected = self.order[a.min(b)..=a.max(b)].iter().cloned().collect() }
        action
    }

    #[expect(clippy::too_many_arguments)]
    fn folder(&mut self, ui: &mut Ui, f: &Folder<'_>, path: &str, depth: usize, db: &Database, open: &BTreeSet<&str>, action: &mut Option<Action>) {
        let mut folders: Vec<(String, &String, &Folder)> = f.folders.iter().map(|(name, sub)| (if path.is_empty() { name.clone() } else { format!("{path}/{name}") }, name, sub)).collect();
        folders.sort_by_cached_key(|(full, ..)| db.folder_order(full));
        for (full, name, sub) in folders {
            let is_open = self.is_open(&full);
            let count = sub.count().to_string();
            // A closed folder tells that a session of it is open.
            let marker = (!is_open && sub.has(open)).then(|| theme::ok(ui));
            let r = ui.push_id(("folder", &full), |ui| Row { depth, icon: if is_open { icon::FOLDER_OPEN } else { icon::FOLDER }, text: name, detail: &count, marker, selected: self.folder.as_deref() == Some(&full), ..Default::default() }.show(ui)).inner;
            if r.drag_started() {
                r.dnd_set_drag_payload(Dragged::Folder(full.clone()));
                self.selected.clear();
                self.folder = Some(full.clone());
            }
            if r.dragged() { carried(&r, &format!("Move {name}")) }
            if let Some(d) = r.dnd_hover_payload::<Dragged>() {
                let at = match &*d {
                    Dragged::Items(_) => Some(Spot::Into),
                    Dragged::Folder(from) if in_folder(&full, from) => None,
                    // Below an open folder comes what is in it.
                    Dragged::Folder(_) => spot(&r, 0.3).map(|s| if s == Spot::After && is_open && sub.count() + sub.folders.len() > 0 { Spot::Into } else { s }),
                };
                if let Some(at) = at { show_spot(ui, r.rect, depth, at) }
                // Held there for a moment, a closed folder opens.
                if at == Some(Spot::Into) && !is_open {
                    let now = ui.input(|i| i.time);
                    match &self.held { Some((f, since)) if *f == full => if now - since > 0.8 { self.set_open(&full, true); self.held = None }, _ => self.held = Some((full.clone(), now)) }
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
                } else { self.held = None }
                if r.dnd_release_payload::<Dragged>().is_some() {
                    match (&*d, at) {
                        (Dragged::Items(ids), _) => *action = Some(Action::Move(ids.clone(), full.clone())),
                        (Dragged::Folder(from), Some(Spot::Into)) => *action = Some(Action::PlaceFolder(from.clone(), full.clone(), None)),
                        (Dragged::Folder(from), Some(at)) => *action = Some(Action::PlaceFolder(from.clone(), path.into(), Some((full.clone(), at == Spot::After)))),
                        _ => {}
                    }
                }
            }
            if r.has_focus() && ui.memory(|m| m.top_modal_layer().is_none()) {
                for (key, up) in [(Key::ArrowUp, true), (Key::ArrowDown, false)] { if ui.input_mut(|i| i.consume_key(egui::Modifiers::ALT, key)) { *action = Some(Action::ShiftFolder(full.clone(), up)) } }
            }
            if r.clicked() {
                // The first click shows what is inside; the next one, or one on the picture, folds it.
                let on_icon = r.interact_pointer_pos().is_some_and(|p| p.x < r.rect.left() + 30.0 + depth as f32 * 16.0);
                r.request_focus();
                if on_icon || !is_open || self.folder.as_deref() == Some(&full) { self.set_open(&full, !is_open) }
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
                if item(ui, icon::ARROW_UP, "Move up   (Alt+Up)") { *action = Some(Action::ShiftFolder(full.clone(), true)) }
                if item(ui, icon::ARROW_DOWN, "Move down   (Alt+Down)") { *action = Some(Action::ShiftFolder(full.clone(), false)) }
                self.all_items(ui, db, &full, action);
                ui.separator();
                if item(ui, icon::PENCIL_SIMPLE, "Rename or move") { *action = Some(Action::RenameFolder(full.clone())) }
                if item(ui, icon::UPLOAD_SIMPLE, "Export this folder") { *action = Some(Action::ExportFolder(full.clone())) }
                if item(ui, icon::TRASH, "Delete folder") { *action = Some(Action::DeleteFolder(full.clone())) }
            });
            if is_open { self.folder(ui, sub, &full, depth + 1, db, open, action) }
        }
        for c in &f.items { self.entry(ui, c, depth, true, open, action) }
    }

    /// What a menu offers for all folders, and for the order in this one.
    fn all_items(&mut self, ui: &mut Ui, db: &Database, folder: &str, action: &mut Option<Action>) {
        if item(ui, icon::ARROWS_OUT_LINE_VERTICAL, "Expand all folders") { self.open_all(db, true) }
        if item(ui, icon::ARROWS_IN_LINE_VERTICAL, "Collapse all folders") { self.open_all(db, false) }
        if db.is_arranged(folder) && item(ui, icon::SORT_ASCENDING, if folder.is_empty() { "Sort the top level by name" } else { "Sort what is in it by name" }) { *action = Some(Action::SortByName(folder.into())) }
    }

    /// `tree` is the list with folders, in which entries can be arranged.
    fn entry(&mut self, ui: &mut Ui, c: &Connection, depth: usize, tree: bool, open: &BTreeSet<&str>, action: &mut Option<Action>) {
        self.order.push(c.id.clone());
        let selected = self.selected.contains(&c.id);
        let detail = if c.name.is_empty() { "" } else { c.host.as_str() };
        let r = ui.push_id(&c.id, |ui| Row {
            depth, icon: theme::protocol_icon(c.protocol), color: Some(theme::protocol(ui, c.protocol)), text: c.display_name(), detail, selected,
            marker: open.contains(c.id.as_str()).then(|| theme::ok(ui)), stripe: theme::mark(ui, c.color), ..Default::default()
        }.show(ui)).inner;
        if r.drag_started() {
            self.folder = None;
            if !selected { self.selected = [c.id.clone()].into() }
        }
        if r.dragged() {
            r.dnd_set_drag_payload(Dragged::Items(self.selected.iter().cloned().collect()));
            let n = self.selected.len();
            carried(&r, &if n > 1 { format!("Move {n} connections") } else { format!("Move {}", c.display_name()) });
        }
        if tree && let Some(d) = r.dnd_hover_payload::<Dragged>() && let (Dragged::Items(ids), Some(at)) = (&*d, spot(&r, 0.5)) && ids[..] != [c.id.clone()] {
            show_spot(ui, r.rect, depth, at);
            if r.dnd_release_payload::<Dragged>().is_some() { *action = Some(Action::Place(ids.clone(), c.id.clone(), at != Spot::Before)) }
        }
        if tree && r.has_focus() && ui.memory(|m| m.top_modal_layer().is_none()) {
            for (key, up) in [(Key::ArrowUp, true), (Key::ArrowDown, false)] { if ui.input_mut(|i| i.consume_key(egui::Modifiers::ALT, key)) { *action = Some(Action::Shift(c.id.clone(), up)) } }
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
            if tree {
                act(ui, icon::ARROW_UP, "Move up   (Alt+Up)", |id| Action::Shift(id, true));
                act(ui, icon::ARROW_DOWN, "Move down   (Alt+Down)", |id| Action::Shift(id, false));
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_are_closed_until_somebody_opens_them() {
        let mut db = Database::default();
        for f in ["A/B", "C"] { db.connections.push(Connection { folder: f.into(), ..Connection::default() }) }
        let mut s = Sidebar::default();
        assert!(!s.is_open("A") && !s.is_open("C"));
        s.reveal("A/B");
        assert!(s.is_open("A") && s.is_open("A/B") && !s.is_open("C"));
        s.renamed("A", "D");
        assert!(s.is_open("D/B") && !s.is_open("A/B"));
        // Locking keeps them as they are.
        s.clear();
        assert!(s.is_open("D"));
        s.open_all(&db, true);
        assert!(s.is_open("A/B") && s.is_open("C"));
        s.open_all(&db, false);
        assert!(!s.is_open("A"));
        // One kind alone shows its connections at once.
        s.filter = Some(Protocol::Rdp);
        assert!(s.is_open("A"));
        s.set_open("A", false);
        assert!(!s.is_open("A") && s.is_open("C"));
        s.filter = None;
        assert!(!s.is_open("C"));
    }
}
