//! MikroTik panel: WinBox-style sections over the WinBox port or the RouterOS API, and a terminal.

use std::time::{Duration, Instant};

use egui::{RichText, Ui};
use egui_extras::{Column, TableBuilder};
use rustgate_proto::{routeros::{RouterSession, Row, get}, terminal::{Console, Shell, Size}};

use crate::{session::Look, term::TermView, theme::{self, icon}};

struct Section { group: &'static str, name: &'static str, path: &'static str, first: &'static [&'static str], edit: bool }

const fn s(group: &'static str, name: &'static str, path: &'static str, first: &'static [&'static str], edit: bool) -> Section {
    Section { group, name, path, first, edit }
}

impl Section {
    fn icon(&self) -> &'static str {
        match self.name {
            "Resources" => icon::GAUGE, "Log" => icon::LIST_BULLETS, "Users" => icon::USERS, "Services" => icon::PLUGS, "Files" => icon::FILES, "Packages" => icon::PACKAGE,
            "Neighbors" => icon::BINOCULARS, "Routes" => icon::SIGNPOST, "DHCP leases" => icon::IDENTIFICATION_CARD, "DNS static" => icon::GLOBE,
            _ => match self.group { "Interfaces" => icon::PLUGS_CONNECTED, "IP" => icon::HASH, "Firewall" => icon::WALL, "PPP" => icon::KEY, _ => icon::QUEUE },
        }
    }
}

const SECTIONS: &[Section] = &[
    s("System", "Resources", "/system/resource", &[], false),
    s("System", "Log", "/log", &["time", "topics", "message"], false),
    s("System", "Users", "/user", &["name", "group", "address", "last-logged-in"], true),
    s("System", "Services", "/ip/service", &["name", "port", "address", "certificate"], true),
    s("System", "Files", "/file", &["name", "type", "size", "creation-time"], false),
    s("System", "Packages", "/system/package", &["name", "version", "build-time"], false),
    s("Interfaces", "Interfaces", "/interface", &["name", "type", "actual-mtu", "rx-byte", "tx-byte", "mac-address"], true),
    s("Interfaces", "Bridges", "/interface/bridge", &["name", "protocol-mode", "mac-address"], true),
    s("Interfaces", "Bridge ports", "/interface/bridge/port", &["interface", "bridge", "pvid"], true),
    s("Interfaces", "VLAN", "/interface/vlan", &["name", "vlan-id", "interface"], true),
    s("Interfaces", "WireGuard", "/interface/wireguard", &["name", "listen-port", "public-key"], true),
    s("Interfaces", "WireGuard peers", "/interface/wireguard/peers", &["interface", "name", "allowed-address", "current-endpoint-address", "last-handshake"], true),
    s("IP", "Addresses", "/ip/address", &["address", "network", "interface"], true),
    s("IP", "Routes", "/ip/route", &["dst-address", "gateway", "distance", "routing-table"], true),
    s("IP", "ARP", "/ip/arp", &["address", "mac-address", "interface"], true),
    s("IP", "DHCP leases", "/ip/dhcp-server/lease", &["address", "mac-address", "host-name", "server", "status", "expires-after"], true),
    s("IP", "DNS static", "/ip/dns/static", &["name", "address", "type", "ttl"], true),
    s("IP", "Neighbors", "/ip/neighbor", &["identity", "address", "interface", "platform", "version"], false),
    s("Firewall", "Filter", "/ip/firewall/filter", &["chain", "action", "src-address", "dst-address", "protocol", "dst-port", "in-interface", "bytes", "packets"], true),
    s("Firewall", "NAT", "/ip/firewall/nat", &["chain", "action", "src-address", "dst-address", "protocol", "dst-port", "to-addresses", "to-ports", "out-interface"], true),
    s("Firewall", "Mangle", "/ip/firewall/mangle", &["chain", "action", "new-routing-mark", "new-connection-mark"], true),
    s("Firewall", "Address lists", "/ip/firewall/address-list", &["list", "address", "timeout"], true),
    s("Firewall", "Connections", "/ip/firewall/connection", &["src-address", "dst-address", "protocol", "tcp-state", "timeout"], false),
    s("PPP", "Secrets", "/ppp/secret", &["name", "service", "profile", "remote-address", "last-logged-out"], true),
    s("PPP", "Active", "/ppp/active", &["name", "service", "address", "uptime", "caller-id"], false),
    s("Queues", "Simple queues", "/queue/simple", &["name", "target", "max-limit", "rate"], true),
];

/// Values never shown in the table.
const SENSITIVE: &[&str] = &["password", "private-key", "preshared-key", "secret"];

struct Edit { id: Option<String>, original: Row, fields: Row }

pub struct RouterView {
    /// The console, once opened. It keeps running while a list is shown.
    terminal: Option<(Console, TermView)>,
    in_terminal: bool,
    section: usize,
    rows: Vec<Row>,
    columns: Vec<String>,
    /// Reply expected for the current list; replies to older ones are ignored.
    list: Option<u64>,
    loaded: Option<Instant>,
    /// How long the router took for the last list.
    took: Duration,
    /// Length of the whole list, if only a part was read.
    total: Option<usize>,
    auto: bool,
    filter: String,
    selected: Option<String>,
    error: Option<String>,
    edit: Option<Edit>,
    remove: Option<(String, String)>,
}

impl RouterView {
    pub fn new() -> Self {
        Self {
            terminal: None, in_terminal: false, section: 0, rows: vec![], columns: vec![], list: None, loaded: None, took: Duration::ZERO, total: None, auto: true, filter: String::new(),
            selected: None, error: None, edit: None, remove: None,
        }
    }

    fn refresh(&mut self, s: &mut RouterSession) {
        self.list = Some(s.send(vec![format!("{}/print", SECTIONS[self.section].path)]));
        self.loaded = Some(Instant::now());
    }

    fn receive(&mut self, s: &mut RouterSession) {
        let mut changed = false;
        while let Ok(reply) = s.replies.try_recv() {
            match (Some(reply.id) == self.list, reply.result) {
                (true, Ok(rows)) => {
                    self.list = None;
                    self.total = reply.total;
                    self.took = self.loaded.map_or(Duration::ZERO, |t| t.elapsed());
                    self.columns = columns(&rows, SECTIONS[self.section].first);
                    self.rows = rows;
                    // The newest entry is the interesting one.
                    if SECTIONS[self.section].path == "/log" { self.rows.reverse() }
                }
                (true, Err(e)) => {
                    // Usually a feature this router does not have, so polling it again is pointless.
                    (self.list, self.auto, self.error) = (None, false, Some(e));
                    self.rows.clear();
                }
                (false, Ok(_)) => changed = true,
                (false, Err(e)) => self.error = Some(e),
            }
        }
        if changed {
            self.refresh(s);
        }
    }

    /// The terminal, while it is on screen.
    pub fn terminal(&mut self) -> Option<(&Shell, &mut TermView)> { self.terminal.as_mut().filter(|_| self.in_terminal).map(|(c, v)| (&c.shell, v)) }

    /// `has_terminal` is false for the API, which offers none.
    pub fn ui(&mut self, ui: &mut Ui, s: &mut RouterSession, has_terminal: bool, look: &Look) {
        self.receive(s);
        // A slow router or a long list is asked less often.
        let every = Duration::from_secs(3).max(self.took * 6);
        if !self.in_terminal {
            if self.loaded.is_none() || self.auto && self.list.is_none() && self.loaded.is_some_and(|t| t.elapsed() >= every) { self.refresh(s) }
            if self.auto { ui.ctx().request_repaint_after(every) }
        }
        egui::Panel::left(ui.scope_id().with("menu")).resizable(false).exact_size(186.0).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                if has_terminal {
                    ui.add_space(8.0);
                    if (theme::Row { icon: icon::TERMINAL_WINDOW, text: "Terminal", selected: self.in_terminal, ..Default::default() }).show(ui).clicked() { self.in_terminal = true }
                }
                let mut group = "";
                for (i, x) in SECTIONS.iter().enumerate() {
                    if x.group != group {
                        group = x.group;
                        ui.add_space(8.0);
                        ui.label(RichText::new(group.to_uppercase()).size(11.0).weak());
                    }
                    if (theme::Row { icon: x.icon(), text: x.name, selected: i == self.section && !self.in_terminal, ..Default::default() }).show(ui).clicked() {
                        *self = Self { section: i, terminal: self.terminal.take(), ..Self::new() };
                        self.refresh(s);
                    }
                }
            });
        });
        if self.in_terminal { return self.console(ui, s, look) }
        egui::CentralPanel::default().show(ui, |ui| self.content(ui, s));
        self.dialogs(ui, s);
    }

    fn console(&mut self, ui: &mut Ui, s: &RouterSession, look: &Look) {
        let mut open = self.terminal.is_none();
        if self.terminal.as_ref().is_some_and(|(t, _)| t.is_closed()) {
            egui::Panel::bottom(ui.scope_id().with("ended")).show(ui, |ui| ui.horizontal(|ui| {
                ui.label("The terminal has ended.");
                open = ui.add(theme::primary("Open again")).clicked();
            }));
        }
        if open { self.terminal = Some((s.terminal(Size { cols: 80, rows: 24 }), TermView::new())) }
        if let Some((t, view)) = &mut self.terminal { egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| view.ui(ui, &t.shell, &look.terminal, look.font)); }
    }

    fn content(&mut self, ui: &mut Ui, s: &mut RouterSession) {
        let x = &SECTIONS[self.section];
        let row = self.selected.as_ref().and_then(|id| self.rows.iter().find(|r| get(r, ".id") == Some(id))).cloned();
        ui.horizontal(|ui| {
            ui.label(RichText::new(x.name).size(17.0).strong());
            if x.edit {
                if ui.add(theme::primary(format!("{}  Add", icon::PLUS))).clicked() {
                    let fields = x.first.iter().map(|k| ((*k).to_owned(), String::new())).collect();
                    self.edit = Some(Edit { id: None, original: vec![], fields });
                }
                ui.add_enabled_ui(row.is_some(), |ui| {
                    let (edit, disabled) = (ui.button("Edit").clicked(), row.as_ref().and_then(|r| get(r, "disabled")));
                    let id = || row.as_ref().and_then(|r| get(r, ".id")).unwrap_or_default().to_owned();
                    if edit { self.edit = row.as_ref().map(edit_row) }
                    if let Some(d) = disabled {
                        let (label, to) = if d == "true" { ("Enable", "no") } else { ("Disable", "yes") };
                        if ui.button(label).clicked() {
                            s.send(vec![format!("{}/set", x.path), format!("=.id={}", id()), format!("=disabled={to}")]);
                        }
                    }
                    if ui.button("Remove").clicked() {
                        let name = row.as_ref().map(|r| x.first.iter().filter_map(|k| get(r, k)).take(3).collect::<Vec<_>>().join(", "));
                        self.remove = Some((id(), name.unwrap_or_default()));
                    }
                });
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.checkbox(&mut self.auto, "Auto refresh");
                if ui.button("Refresh").clicked() { self.error = None; self.refresh(s) }
                ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("Filter").desired_width(160.0));
            });
        });
        if let Some(e) = &self.error {
            theme::notice(ui, theme::danger(ui), icon::WARNING_CIRCLE, e);
        }
        if let Some(n) = self.total {
            let which = if x.path == "/log" { "newest" } else { "first" };
            theme::notice(ui, theme::warn(ui), icon::WARNING, &format!("This list has {n} entries. The {which} {} are shown, to spare the router. Filter searches only these.", self.rows.len()));
        }
        ui.separator();
        if self.rows.is_empty() {
            ui.weak(if self.list.is_some() { "Loading" } else { "No entries" });
            return;
        }
        if self.rows.len() == 1 && get(&self.rows[0], ".id").is_none() {
            if x.path == "/system/resource" { overview(ui, &self.rows[0]) }
            egui::Grid::new("single").num_columns(2).striped(true).show(ui, |ui| {
                for (k, v) in &self.rows[0] {
                    ui.weak(k);
                    ui.label(readable(k, v));
                    ui.end_row();
                }
            });
            return;
        }
        self.table(ui, x.edit);
    }

    fn table(&mut self, ui: &mut Ui, editable: bool) {
        let filter = self.filter.to_lowercase();
        let shown: Vec<&Row> = self.rows.iter().filter(|r| filter.is_empty() || r.iter().any(|(k, v)| !SENSITIVE.contains(&k.as_str()) && v.to_lowercase().contains(&filter))).collect();
        let (mut select, mut edit) = (None, None);
        egui::ScrollArea::horizontal().show(ui, |ui| {
            let width = |c: &String| match c.as_str() { "message" => 560.0, "time" => 150.0, "comment" => 200.0, _ => 130.0 };
            let table = TableBuilder::new(ui).id_salt(self.section).cell_layout(egui::Layout::left_to_right(egui::Align::Center)).striped(true).sense(egui::Sense::click()).resizable(true)
                .column(Column::exact(34.0));
            self.columns.iter().fold(table, |t, c| t.column(Column::initial(width(c)).at_least(40.0).clip(true)))
                .header(24.0, |mut h| {
                    h.col(|_| {});
                    for c in &self.columns { h.col(|ui| { ui.strong(c); }); }
                })
                .body(|b| b.rows(22.0, shown.len(), |mut line| {
                    let r = shown[line.index()];
                    let id = get(r, ".id");
                    line.set_selected(id.is_some() && id == self.selected.as_deref());
                    let off = get(r, "disabled") == Some("true");
                    line.col(|ui| { ui.label(RichText::new(flags(r)).monospace().color(theme::ACCENT)).on_hover_text("X disabled, I invalid, D dynamic, R running, A active"); });
                    for c in &self.columns {
                        line.col(|ui| {
                            let v = get(r, c).unwrap_or_default();
                            let v = if SENSITIVE.contains(&c.as_str()) && !v.is_empty() { "••••••".into() } else { readable(c, v) };
                            let color = if off { ui.visuals().weak_text_color() } else { ui.visuals().text_color() };
                            ui.add(egui::Label::new(RichText::new(v).color(color)).selectable(false).truncate());
                        });
                    }
                    let response = line.response();
                    if response.clicked() { select = id.map(str::to_owned) }
                    if response.double_clicked() && editable && id.is_some() { edit = Some(edit_row(r)) }
                }));
        });
        if select.is_some() { self.selected = select }
        if edit.is_some() { self.edit = edit }
    }

    fn dialogs(&mut self, ui: &Ui, s: &mut RouterSession) {
        let path = SECTIONS[self.section].path;
        if let Some((id, name)) = self.remove.clone() {
            let mut done = false;
            let modal = theme::modal(ui.ctx(), "router remove").show(ui.ctx(), |ui| {
                ui.heading("Remove this entry?");
                ui.label(format!("{path}: {name}"));
                ui.colored_label(theme::warn(ui), "It takes effect on the router immediately and cannot be undone.");
                ui.horizontal(|ui| {
                    if ui.add(theme::destructive("Remove")).clicked() {
                        s.send(vec![format!("{path}/remove"), format!("=.id={id}")]);
                        done = true;
                    }
                    done |= ui.button("Cancel").clicked();
                });
            });
            if done || modal.should_close() { self.remove = None }
        }
        let Some(e) = &mut self.edit else { return };
        let mut done = false;
        let modal = theme::modal(ui.ctx(), "router edit").show(ui.ctx(), |ui| {
            ui.set_width(460.0);
            ui.heading(if e.id.is_some() { "Edit entry" } else { "New entry" });
            ui.weak(path);
            egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                egui::Grid::new("fields").num_columns(2).show(ui, |ui| {
                    for (i, (k, v)) in e.fields.iter_mut().enumerate() {
                        if e.id.is_none() { ui.add(egui::TextEdit::singleline(k).id_salt(("k", i)).desired_width(150.0)); } else { ui.label(k.as_str()); }
                        ui.add(egui::TextEdit::singleline(v).id_salt(("v", i)).password(SENSITIVE.contains(&k.as_str())).desired_width(260.0));
                        ui.end_row();
                    }
                });
                if ui.button("Add property").clicked() { e.fields.push((String::new(), String::new())) }
            });
            ui.horizontal(|ui| {
                let words = change(path, e);
                if ui.add_enabled(words.is_some(), theme::primary("Apply")).clicked() && let Some(w) = words {
                    s.send(w);
                    done = true;
                }
                done |= ui.button("Cancel").clicked();
            });
        });
        if done || modal.should_close() { self.edit = None }
    }
}

/// The command for an edit, holding only what changed; `None` if nothing did.
fn change(path: &str, e: &Edit) -> Option<Vec<String>> {
    let changed: Vec<String> = e.fields.iter()
        .filter(|(k, v)| !k.trim().is_empty() && match &e.id { Some(_) => get(&e.original, k).unwrap_or_default() != v, None => !v.is_empty() })
        .map(|(k, v)| format!("={}={v}", k.trim())).collect();
    if changed.is_empty() {
        return None;
    }
    let head = match &e.id { Some(id) => vec![format!("{path}/set"), format!("=.id={id}")], None => vec![format!("{path}/add")] };
    Some([head, changed].concat())
}

fn edit_row(r: &Row) -> Edit {
    let mut fields: Row = r.iter().filter(|(k, _)| !k.starts_with('.') && !measured(k)).cloned().collect();
    if get(r, "comment").is_none() { fields.push(("comment".into(), String::new())) }
    Edit { id: get(r, ".id").map(str::to_owned), original: r.clone(), fields }
}

/// Counters and states the router reports but does not let anyone set.
fn measured(key: &str) -> bool {
    const KEYS: &[&str] = &["running", "dynamic", "active", "invalid", "slave", "bytes", "packets", "rate", "packet-rate", "queued-bytes", "queued-packets", "dropped",
        "actual-mtu", "actual-interface", "link-downs", "creation-time", "last-logged-in", "last-logged-out", "last-handshake", "last-seen", "expires-after", "status"];
    KEYS.contains(&key) || key.starts_with("last-link-") || key.starts_with("current-") || key.starts_with("active-")
        || (key.starts_with("rx-") || key.starts_with("tx-")) && ["byte", "packet", "drop", "error"].iter().any(|e| key.ends_with(e))
}

fn columns(rows: &[Row], first: &[&str]) -> Vec<String> {
    const FLAGS: &[&str] = &["disabled", "running", "dynamic", "active", "invalid"];
    let mut out: Vec<String> = first.iter().filter(|c| rows.iter().any(|r| get(r, c).is_some())).map(|c| (*c).to_owned()).collect();
    for (k, _) in rows.iter().take(200).flatten() {
        if !k.starts_with('.') && !FLAGS.contains(&k.as_str()) && !out.contains(k) { out.push(k.clone()) }
    }
    out
}

/// Byte counters with a unit; everything else as the router wrote it.
fn readable(key: &str, value: &str) -> String {
    let counts = key.ends_with("-byte") || key.ends_with("-memory") || key.ends_with("-hdd-space") || matches!(key, "bytes" | "size" | "bytes-in" | "bytes-out");
    match value.parse() { Ok(n) if counts => theme::bytes(n), _ => value.into() }
}

/// Load, memory and storage at a glance.
fn overview(ui: &mut Ui, r: &Row) {
    let number = |k: &str| get(r, k).and_then(|v| v.parse::<f32>().ok());
    let used = |total: &str, free: &str| { let (t, f) = (number(total)?, number(free)?); (t > 0.0).then_some((t - f) / t) };
    let meters = [
        (icon::CPU, "Processor", number("cpu-load").map(|v| v / 100.0)),
        (icon::MEMORY, "Memory", used("total-memory", "free-memory")),
        (icon::HARD_DRIVE, "Storage", used("total-hdd-space", "free-hdd-space")),
    ];
    let facts = [("board-name", "Model"), ("version", "RouterOS"), ("uptime", "Running for")];
    let width = ((ui.available_width() - 32.0) / 3.0).min(300.0);
    let tile = |ui: &mut Ui, add: &mut dyn FnMut(&mut Ui)| ui.allocate_ui(egui::vec2(width, 76.0), |ui| theme::card(ui, |ui| { ui.set_min_height(44.0); ui.vertical(|ui| add(ui)); }));
    ui.horizontal_top(|ui| for (key, name) in facts { tile(ui, &mut |ui| { ui.weak(name); ui.add(egui::Label::new(RichText::new(get(r, key).unwrap_or("Unknown")).size(16.0).strong()).truncate()); }); });
    ui.horizontal_top(|ui| for (glyph, name, share) in meters { let Some(v) = share else { continue }; tile(ui, &mut |ui| {
        ui.horizontal(|ui| { ui.weak(format!("{glyph}  {name}")); ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.strong(format!("{:.0}%", v * 100.0))); });
        ui.add(egui::ProgressBar::new(v).desired_height(8.0).fill(if v > 0.9 { theme::danger(ui) } else if v > 0.75 { theme::warn(ui) } else { theme::ok(ui) }));
    }); });
    ui.add_space(10.0);
}

fn flags(r: &Row) -> String {
    [("disabled", 'X'), ("invalid", 'I'), ("dynamic", 'D'), ("running", 'R'), ("active", 'A')].iter().filter(|(k, _)| get(r, k) == Some("true")).map(|(_, c)| c).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(p: &[(&str, &str)]) -> Row { p.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() }

    #[test]
    fn edits_send_only_changes() {
        let mut e = edit_row(&row(&[(".id", "*3"), ("name", "ether1"), ("mtu", "1500"), ("rx-byte", "7"), ("running", "true")]));
        assert_eq!(change("/interface", &e), None);
        e.fields[0].1 = "wan".into();
        e.fields.last_mut().unwrap().1 = "up=link".into();
        assert_eq!(change("/interface", &e).unwrap(), ["/interface/set", "=.id=*3", "=name=wan", "=comment=up=link"]);
        let new = Edit { id: None, original: vec![], fields: row(&[("address", "10.0.0.1/24"), ("network", "")]) };
        assert_eq!(change("/ip/address", &new).unwrap(), ["/ip/address/add", "=address=10.0.0.1/24"]);
    }

    #[test]
    fn columns_and_flags() {
        let rows = [row(&[(".id", "*1"), ("type", "ether"), ("name", "e1"), ("running", "true"), ("dynamic", "true")])];
        assert_eq!(columns(&rows, &["name", "mtu"]), ["name", "type"]);
        assert_eq!(flags(&rows[0]), "DR");
        assert_eq!((readable("rx-byte", "1536"), readable("mtu", "1500"), readable("bytes", "x")), ("1.5 KiB".into(), "1500".into(), "x".into()));
    }
}
