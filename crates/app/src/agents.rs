//! The panel with the AI agents of a server.

use egui::{Color32, RichText, Ui, vec2};
use rustgate_proto::agents::{Agent, Agents, Limit, Place, State};

use crate::theme::{self, icon};

pub enum Do {
    /// It runs in the terminal beside this panel.
    Look,
    /// In a new tab.
    Open { name: String, command: String },
}

fn state(ui: &Ui, s: State) -> (Color32, &'static str) {
    match s {
        State::Waiting => (theme::warn(ui), "Needs you"),
        State::Working => (theme::ACCENT, "Working"),
        State::Idle => (theme::ok(ui), "Ready"),
        State::Running => (theme::ok(ui), "Running"),
        State::Ended => (ui.visuals().weak_text_color(), "Stopped"),
    }
}

/// What the button does, and what to know about it.
fn way(a: &Agent) -> (&'static str, &'static str) {
    match a.place {
        Place::Here => ("Go to it", "It runs in the terminal of this tab"),
        Place::Tmux { .. } | Place::Screen { .. } | Place::Background => ("Open", "Opens it in a new tab. It goes on there when you close the tab"),
        Place::Elsewhere if a.open().is_some() => ("Open a copy", "It runs in a terminal of another program, which only that one can type into. This goes on with a copy of the conversation, and leaves the original alone"),
        Place::Nowhere if a.open().is_some() => ("Resume", "It is not running. This goes on with the same conversation in a new tab"),
        _ => ("Open", "It runs in a terminal of another program, which only that one can type into"),
    }
}

fn place(a: &Agent) -> String {
    match &a.place {
        Place::Here => "in this tab".into(),
        Place::Tmux { session, .. } => format!("tmux: {session}"),
        Place::Screen { session, .. } => format!("screen: {}", session.split_once('.').map_or(session.as_str(), |s| s.1)),
        Place::Background => "in the background".into(),
        Place::Elsewhere => "in another terminal".into(),
        Place::Nowhere => "not running".into(),
    }
}

/// The end of a long path, which tells more than its beginning.
fn end(folder: &str) -> String {
    if folder.chars().count() <= 36 { return folder.into() }
    let mut parts: Vec<_> = folder.trim_end_matches('/').rsplit('/').take(2).collect();
    parts.reverse();
    format!("…/{}", parts.join("/"))
}

/// 303417 as "303K".
fn tokens(n: u64) -> String { match n { 0..1_000 => n.to_string(), 1_000..1_000_000 => format!("{}K", n / 1_000), _ => format!("{:.1}M", n as f64 / 1e6) } }

fn span(minutes: u64) -> String { match minutes { 0 => "Limit".into(), m if m % 1440 == 0 => theme::count(m as usize / 1440, "day", "days"), m if m % 60 == 0 => theme::count(m as usize / 60, "hour", "hours"), m => theme::count(m as usize, "minute", "minutes") } }

fn limit(ui: &mut Ui, l: &Limit) {
    let part = (l.percent / 100.0).clamp(0.0, 1.0) as f32;
    let color = if part > 0.9 { theme::danger(ui) } else if part > 0.7 { theme::warn(ui) } else { theme::ok(ui) };
    ui.horizontal(|ui| {
        ui.weak(span(l.minutes));
        ui.add(egui::ProgressBar::new(part).desired_width((ui.available_width() - 60.0).max(40.0)).desired_height(6.0).fill(color));
        ui.label(format!("{:.0}%", l.percent));
    }).response.on_hover_text(l.resets.map_or("Used of what the plan allows".into(), |t| format!("Used of what the plan allows. Starts again {}", theme::date(t, "%A %H:%M"))));
}

pub fn ui(ui: &mut Ui, agents: &Agents) -> Option<Do> {
    let mut out = None;
    let v = agents.view();
    let v = &*v;
    egui::Frame::new().inner_margin(12).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("AI agents").size(16.0).color(ui.visuals().strong_text_color()));
            let waiting = v.agents.iter().filter(|a| a.state == State::Waiting && a.pid.is_some()).count();
            if waiting > 0 { theme::chip(ui, &format!("{} you", if waiting == 1 { "1 needs".into() } else { format!("{waiting} need") }), theme::warn(ui)) }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| if theme::icon_button(ui, icon::ARROW_CLOCKWISE, "Look again now").clicked() { agents.refresh() });
        });
        ui.add_space(4.0);
        if let Some(e) = &v.problem { theme::notice(ui, theme::warn(ui), icon::WARNING, &format!("Not up to date: {e}")); ui.add_space(6.0) }
        if !v.known { if v.problem.is_none() { ui.horizontal(|ui| { ui.spinner(); ui.weak("Looking for agents…"); }); } return }
        if v.agents.is_empty() { theme::empty(ui, icon::ROBOT, "No agents on this server", "Claude Code, Codex, Gemini CLI and others appear here as soon as they run in this account."); return }
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let (on, off): (Vec<_>, Vec<_>) = v.agents.iter().partition(|a| a.pid.is_some());
            for a in on { one(ui, a, &mut out) }
            if !off.is_empty() {
                egui::CollapsingHeader::new(format!("Not running ({})", off.len())).id_salt("off").show_unindented(ui, |ui| for a in off { one(ui, a, &mut out) });
            }
        });
    });
    out
}

fn one(ui: &mut Ui, a: &Agent, out: &mut Option<Do>) {
    let v = ui.visuals();
    let edge = if a.state == State::Waiting && a.pid.is_some() { egui::Stroke::new(1.0, theme::warn(ui)) } else { v.widgets.noninteractive.bg_stroke };
    egui::Frame::new().fill(v.window_fill).stroke(edge).corner_radius(10).inner_margin(12).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 5.0;
        let (color, text) = state(ui, a.state);
        ui.horizontal(|ui| {
            theme::dot(ui, color);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                theme::chip(ui, text, color);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| ui.add(egui::Label::new(theme::name(&a.name, 14.0, Some(ui.visuals().strong_text_color()))).truncate()).on_hover_text(&a.name));
            });
        });
        ui.add(egui::Label::new(RichText::new(format!("{}  ·  {}", a.kind.name(), place(a))).weak()).truncate());
        if !a.folder.is_empty() { ui.add(egui::Label::new(RichText::new(format!("{}  {}", icon::FOLDER_SIMPLE, end(&a.folder))).weak()).truncate()).on_hover_text(&a.folder); }
        if let Some(u) = &a.usage {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                if !u.model.is_empty() { ui.label(&u.model).on_hover_text("Model"); }
                if u.context > 0 { ui.label(format!("{} tokens", tokens(u.context))).on_hover_text("How long the conversation is now. Every answer reads all of it again"); }
                if let Some(c) = u.cost.filter(|c| *c > 0.0) { ui.label(format!("${c:.2}")).on_hover_text("What the agent last noted for this session, at the prices of the API. With a subscription you do not pay this"); }
            });
            for l in &u.limits { limit(ui, l) }
        }
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            let (label, help) = way(a);
            let can = a.place == Place::Here || a.open().is_some();
            let b = if a.state == State::Waiting && a.pid.is_some() { theme::primary(label) } else { egui::Button::new(label) };
            if ui.add_enabled(can, b.min_size(vec2(84.0, 28.0))).on_hover_text(help).on_disabled_hover_text(help).clicked() {
                *out = Some(match a.open() { Some(command) => Do::Open { name: a.name.clone(), command }, None => Do::Look });
            }
            if a.started > 0 && a.pid.is_some() { ui.weak(format!("since {}", theme::date(a.started, "%a %H:%M"))); }
        });
    });
    ui.add_space(6.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_numbers_shortly() {
        assert_eq!([tokens(999), tokens(303_417), tokens(1_250_000)], ["999", "303K", "1.2M"]);
        assert_eq!([end("/srv/shop"), end("/home/someone/projects/customers/shop/backend")], ["/srv/shop", "…/shop/backend"]);
        assert_eq!([span(300), span(10_080), span(60), span(45)], ["5 hours", "7 days", "1 hour", "45 minutes"]);
    }
}
