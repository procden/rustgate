//! Files copied on a remote desktop, offered for download over a corner of its picture.
//! Taking room from the picture instead would change the size of the remote desktop.

use egui::{Align, Layout, RichText, Ui, vec2};
use rustgate_core::model::FileSettings;
use rustgate_proto::{files::JobState, rdp::RdpSession};

use crate::{explorer::{JobDo, downloads, job_row}, files, theme::{self, icon}, transfers};

/// What a button of the card asks the session for.
pub enum CardDo { Send, Paste }

/// How the card is shown.
#[derive(Default)]
pub struct Card { closed: bool, jobs: usize, /** An offer whose card was closed. */ unseen: u64 }

impl Card {
    pub fn ui(&mut self, ui: &Ui, session: &RdpSession, settings: &FileSettings) -> Option<CardDo> {
        let d = session.downloads.as_ref()?;
        let mut s = d.shown();
        s.jobs.retain(|j| !transfers::staged(j.here()));
        let ready = session.offers.as_ref().and_then(|o| o.current()).filter(|o| !o.done && o.id != self.unseen);
        if ready.is_some() { self.closed = false }
        if !s.offered && s.error.is_none() && s.jobs.is_empty() && ready.is_none() { return None }
        let mut out = None;
        // Something new is worth opening it for.
        if s.offered || s.jobs.len() > self.jobs { self.closed = false }
        self.jobs = s.jobs.len();
        let area = ui.max_rect();
        let width = (area.width() - 24.0).min(430.0);
        let id = ui.scope_id().with("downloads");
        egui::Area::new(id).order(egui::Order::Middle).pivot(egui::Align2::RIGHT_BOTTOM).fixed_pos(area.right_bottom() - vec2(12.0, 12.0)).constrain_to(area).show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).corner_radius(12).inner_margin(12).show(ui, |ui| {
                let active: Vec<_> = s.jobs.iter().filter(|j| j.active()).collect();
                let rate: f64 = active.iter().map(|j| j.rate).sum();
                if self.closed {
                    let text = if active.is_empty() { "Downloads".into() } else { format!("{} %  ·  {}/s", active.iter().map(|j| j.done).sum::<u64>() * 100 / active.iter().map(|j| j.total).sum::<u64>().max(1), theme::bytes(rate as u64)) };
                    if ui.button(format!("{}  {text}", icon::DOWNLOAD_SIMPLE)).on_hover_text("Show the downloads").clicked() { self.closed = false }
                    return;
                }
                ui.set_width(width);
                if let Some(o) = &ready {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(icon::PAPER_PLANE_TILT).size(20.0).color(theme::ACCENT));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if theme::icon_button(ui, icon::X, "Hide this. The files can still be pasted").clicked() { self.unseen = o.id }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.add(egui::Label::new(RichText::new(if o.sent > 0 { format!("Pasting {}", o.name) } else { format!("{} can be pasted here", o.name) }).strong()).truncate()));
                        });
                    });
                    if o.sent > 0 { ui.horizontal(|ui| { ui.add(egui::ProgressBar::new(o.sent as f32 / o.total.max(1) as f32).desired_width(width * 0.5).desired_height(6.0)); ui.weak(format!("{} of {}", theme::bytes(o.sent), theme::bytes(o.total))); }); }
                    else {
                        ui.add(egui::Label::new(RichText::new(format!("{}, {}. Open the folder on the server and press Ctrl+V there.", theme::count(o.files, "file", "files"), theme::bytes(o.total))).weak()).wrap());
                        if ui.add(theme::primary("Paste now")).on_hover_text("Presses Ctrl+V. The folder must be the window in front on the server").clicked() { out = Some(CardDo::Paste) }
                    }
                    if s.offered || s.error.is_some() || !s.jobs.is_empty() { ui.separator(); }
                }
                if let Some(e) = &s.error {
                    ui.horizontal_top(|ui| {
                        ui.add_sized([width - 40.0, 0.0], egui::Label::new(RichText::new(e).color(theme::danger(ui))).wrap());
                        if theme::icon_button(ui, icon::X, "Close").clicked() { d.dismiss() }
                    });
                }
                if s.offered {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(icon::FILES).size(20.0).color(theme::ACCENT));
                        ui.strong("Files copied on the server");
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| if theme::icon_button(ui, icon::X, "Not now").clicked() { d.dismiss() });
                    });
                    let to = downloads(settings);
                    ui.add(egui::Label::new(RichText::new(format!("Download them to {}. If the connection breaks, the download goes on where it stopped.", to.display())).weak()).wrap());
                    ui.horizontal(|ui| {
                        if s.asking { ui.spinner(); }
                        if ui.add_enabled(!s.asking, theme::primary(format!("{}  Download", icon::DOWNLOAD_SIMPLE))).clicked() { d.download(to) }
                        if files::supported() {
                            let clicked = ui.add_enabled(!s.asking, egui::Button::new("Download to…")).clicked();
                            if let Some(p) = files::folder_by(ui, clicked) { d.download(p) }
                        }
                        if ui.add_enabled(!s.asking, egui::Button::new(format!("{}  Send to…", icon::PAPER_PLANE_TILT))).on_hover_text("Copy them to another open connection").clicked() { out = Some(CardDo::Send) }
                    });
                }
                if s.jobs.is_empty() { return }
                if s.offered || s.error.is_some() { ui.separator(); }
                ui.horizontal(|ui| {
                    ui.strong("Downloads");
                    if rate > 0.0 { ui.weak(format!("{}/s", theme::bytes(rate as u64))); }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let ended = s.jobs.iter().any(|j| !j.active() && !matches!(j.state, JobState::Paused(_)));
                        if active.is_empty() && s.jobs.iter().all(|j| !matches!(j.state, JobState::Paused(_))) { if theme::icon_button(ui, icon::X, "Close").clicked() { d.clear(&transfers::root()) } }
                        else {
                            if theme::icon_button(ui, icon::MINUS, "Make this smaller").clicked() { self.closed = true }
                            if ended && ui.button("Clear finished").clicked() { d.clear(&transfers::root()) }
                        }
                    });
                });
                egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| for j in s.jobs.iter().rev() {
                    match job_row(ui, j) {
                        Some(JobDo::Cancel) => d.cancel(j.id),
                        Some(JobDo::Pause) => d.pause(j.id),
                        Some(JobDo::Continue) => d.resume(j.id),
                        None => {}
                    }
                });
            });
        });
        out
    }
}
