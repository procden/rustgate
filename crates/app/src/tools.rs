//! Small network tools.

use std::{collections::HashMap, sync::{Arc, Mutex}, time::Duration};

use egui::{RichText, TextEdit, Ui};
use rustgate_core::{Connection, Protocol};
use rustgate_proto::tools::{COMMON_PORTS, Running, Tool, parse_mac, reach, wake};
use tokio::runtime::Handle;

use crate::theme::{self, icon};

#[derive(Default)]
pub struct Tools { tool: Pick, host: String, ports: String, mac: String, running: Option<Running>, woke: Option<Result<(), String>> }

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Pick { #[default] Ping, Trace, Ports, Lookup, Wake }

impl Tools {
    pub fn look_at(&mut self, host: &str) { host.clone_into(&mut self.host); self.running = None }

    pub fn ui(&mut self, ui: &mut Ui, rt: &Handle, known: &[Connection]) {
        theme::card(ui, |ui| {
            let items = [(Pick::Ping, format!("{}  Ping", icon::PULSE)), (Pick::Trace, format!("{}  Trace route", icon::PATH)), (Pick::Ports, format!("{}  Open ports", icon::PLUG)), (Pick::Lookup, format!("{}  Name lookup", icon::GLOBE)), (Pick::Wake, format!("{}  Wake on LAN", icon::POWER))];
            if theme::segmented(ui, &mut self.tool, &items) { self.running = None }
            ui.weak(match self.tool {
                Pick::Ping => "Asks a computer five times whether it is there.",
                Pick::Trace => "Shows every router on the way to a computer.",
                Pick::Ports => "Finds which services of a computer answer. Check only computers you are responsible for.",
                Pick::Lookup => "Finds the addresses behind a name.",
                Pick::Wake => "Turns on a computer in the same network. It has to be set up for this in its firmware.",
            });
            ui.add_space(4.0);
            let mut go = false;
            let field = |ui: &mut Ui, value: &mut String, hint: &str, width: f32| {
                let r = ui.add(TextEdit::singleline(value).hint_text(hint).desired_width(width).margin(egui::vec2(8.0, 6.0)));
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, hint));
                r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
            };
            ui.horizontal(|ui| {
                if self.tool == Pick::Wake {
                    go = field(ui, &mut self.mac, "Hardware address, like 48:A9:8A:00:00:01", 320.0);
                } else {
                    go = field(ui, &mut self.host, "Host name or IP address", 280.0);
                    ui.add_enabled_ui(!known.is_empty(), |ui| ui.menu_button(icon::CARET_DOWN, |ui| {
                        ui.set_width(300.0);
                        egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| for c in known.iter().filter(|c| c.protocol != Protocol::Web) {
                            if (theme::Row { icon: theme::protocol_icon(c.protocol), color: Some(theme::protocol(ui, c.protocol)), text: c.display_name(), detail: &c.host, ..Default::default() }).show(ui).clicked() { self.host.clone_from(&c.host); ui.close() }
                        });
                    }).response.on_hover_text("Choose a saved connection"));
                    if self.tool == Pick::Ports { go |= field(ui, &mut self.ports, "Common ports, or 80, 8000-8100", 220.0); }
                }
                if self.running.as_ref().is_some_and(|r| !r.output.lock().expect("lock").done) {
                    if ui.button(format!("{}  Stop", icon::STOP)).clicked() { self.running = None }
                } else { go |= ui.add(theme::primary(if self.tool == Pick::Wake { "Wake up" } else { "Start" })).clicked() }
            });
            if self.tool == Pick::Ports && self.ports.is_empty() { ui.label(RichText::new(format!("Common ports: {COMMON_PORTS}")).size(12.0).weak()); }
            if !go { return }
            let tool = match self.tool {
                Pick::Ping => Tool::Ping, Pick::Trace => Tool::Trace, Pick::Ports => Tool::Ports, Pick::Lookup => Tool::Lookup,
                Pick::Wake => { self.woke = Some(match parse_mac(&self.mac) { Some(m) => rt.block_on(wake(m)).map_err(|e| format!("{e:#}")), None => Err("This is not a hardware address. It has six pairs like 48:A9:8A:00:00:01".into()) }); return }
            };
            let ctx = ui.ctx().clone();
            self.running = Some(Running::start(rt, tool, self.host.clone(), self.ports.clone(), move || ctx.request_repaint()));
        });
        if self.tool == Pick::Wake {
            match &self.woke {
                Some(Ok(())) => theme::notice(ui, theme::ok(ui), icon::CHECK_CIRCLE, "Sent. The computer needs a moment to start."),
                Some(Err(e)) => theme::notice(ui, theme::danger(ui), icon::WARNING_CIRCLE, e),
                None => {}
            }
            return;
        }
        let Some(r) = &self.running else { return };
        ui.add_space(8.0);
        let o = r.output.lock().expect("lock");
        egui::Frame::new().fill(ui.visuals().extreme_bg_color).corner_radius(8).inner_margin(12).show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::vertical().max_height((ui.ctx().content_rect().height() - 330.0).max(160.0)).stick_to_bottom(true).auto_shrink([false, true]).show(ui, |ui| for l in &o.lines { ui.add(egui::Label::new(RichText::new(l).monospace()).wrap()); });
            if !o.done { ui.spinner(); }
        });
        if o.done && ui.button(format!("{}  Copy", icon::COPY)).clicked() { ui.ctx().copy_text(o.lines.join("\n")) }
    }
}

/// Whether computers answer, by connection. An entry without a value is being asked now.
#[derive(Clone, Default)]
pub struct Checks(Arc<Mutex<HashMap<String, Option<Result<Duration, String>>>>>);

impl Checks {
    pub fn start(&self, ctx: &egui::Context, rt: &Handle, c: &Connection) {
        if c.protocol == Protocol::Web || !c.via.is_empty() || matches!(self.get(&c.id), Some(None)) { return }
        self.0.lock().expect("lock").insert(c.id.clone(), None);
        let (map, id, host, port, ctx) = (self.0.clone(), c.id.clone(), c.host.clone(), c.used_port(), ctx.clone());
        rt.spawn(async move {
            let r = reach(&host, port).await.map_err(|e| format!("{e:#}"));
            map.lock().expect("lock").insert(id, Some(r));
            ctx.request_repaint();
        });
    }

    pub fn get(&self, id: &str) -> Option<Option<Result<Duration, String>>> { self.0.lock().expect("lock").get(id).cloned() }

    /// A mark and a few words about one computer.
    pub fn show(&self, ui: &mut Ui, id: &str) {
        match self.get(id) {
            Some(None) => { ui.add(egui::Spinner::new().size(13.0)); ui.weak("Checking"); }
            Some(Some(Ok(t))) => { theme::dot(ui, theme::ok(ui)); ui.label(format!("Answers in {} ms", t.as_millis().max(1))); }
            Some(Some(Err(e))) => { theme::dot(ui, theme::danger(ui)); ui.label("No answer").on_hover_text(e); }
            None => { ui.weak("Not checked"); }
        }
    }
}
