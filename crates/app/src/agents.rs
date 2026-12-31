//! The panel with the AI agents of a server.

use egui::{Color32, RichText, Ui, vec2};
use rustgate_core::model::AgentSettings;
use rustgate_proto::{agents::{Agent, Agents, Kind, Place, Stage, State}, meter::{Account, Limit, Told}, work::{self, Keep}};

use crate::{reach::{Guests, Launch}, theme::{self, icon}};

pub enum Do {
    /// It runs in the terminal beside this panel.
    Look,
    /// In a new tab.
    Open { name: String, command: String },
    /// Starts or goes on with a session so that it can use this computer, and takes that away.
    Admit(Launch),
    Dismiss(Agent),
    /// In a window of the remote desktop.
    There { program: &'static str, folder: String },
    /// Starts to look for agents on a remote desktop.
    Begin,
    /// Asks whether Claude Code may tell its limits.
    Ask,
    /// Asks what to start.
    Start,
    /// Shows what was changed in a folder.
    Changes { name: String, folder: String },
    /// What to tell the user about from now on.
    Tell(AgentSettings),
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
        Place::Here => "This tab".into(),
        Place::Tmux { session, .. } => format!("tmux {session}"),
        Place::Screen { session, .. } => format!("screen {}", session.split_once('.').map_or(session.as_str(), |s| s.1)),
        Place::Background => "Background".into(),
        Place::Elsewhere => "Another terminal".into(),
        Place::Nowhere | Place::Desktop => String::new(),
    }
}

/// The end of a long path, which tells more than its beginning.
fn end(folder: &str) -> String {
    if folder.chars().count() <= 36 { return folder.into() }
    let mut parts: Vec<_> = folder.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).take(2).collect();
    parts.reverse();
    let mark = if folder.contains('\\') { "\\" } else { "/" };
    format!("…{mark}{}", parts.join(mark))
}

/// 303417 as "303K".
fn tokens(n: u64) -> String { match n { 0..1_000 => n.to_string(), 1_000..1_000_000 => format!("{}K", n / 1_000), _ => format!("{:.1}M", n as f64 / 1e6) } }

fn window(l: &Limit) -> String {
    match l.minutes { 0 => "Spending".into(), 10_080 => "Week".into(), m if m % 1440 == 0 => theme::count(m as usize / 1440, "day", "days"), m if m % 60 == 0 => theme::count(m as usize / 60, "hour", "hours"), m => theme::count(m as usize, "minute", "minutes") }
}

/// A length of time in its largest unit.
fn about(seconds: i64) -> String {
    match seconds.max(0) { s @ 0..60 => format!("{s} s"), s @ 60..3600 => format!("{} min", s / 60), s @ 3600..86_400 => format!("{} h", s / 3600), s => theme::count(s as usize / 86_400, "day", "days") }
}

/// When a window starts again: the time today, and the day as well later on.
fn again(t: i64, now: i64) -> String {
    match t - now { left if left <= 0 => "started again".into(), left if left < 3600 => format!("resets in {}", about(left.max(60))), left => format!("resets {}", theme::date(t, if left < 20 * 3600 { "%H:%M" } else { "%a %H:%M" })) }
}

fn limit(ui: &mut Ui, l: &Limit, now: i64) {
    // What was used in a window that is over says nothing about the new one.
    let over = l.resets.is_some_and(|t| t <= now);
    let part = if over { 0.0 } else { (l.percent / 100.0).clamp(0.0, 1.0) as f32 };
    let color = if part >= 0.9 { theme::danger(ui) } else if part >= 0.7 { theme::warn(ui) } else { theme::ok(ui) };
    let r = ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        ui.horizontal(|ui| {
            ui.label(window(l));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let used = if over { "new".into() } else { l.money.map_or_else(|| format!("{:.0}%", l.percent), |(used, of)| format!("${used:.0} of ${of:.0}")) };
                ui.label(RichText::new(used).color(if part >= 0.7 { color } else { ui.visuals().strong_text_color() }));
                if let Some(t) = l.resets { ui.add(egui::Label::new(RichText::new(again(t, now)).weak()).truncate()); }
            });
        });
        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 6.0), egui::Sense::hover());
        let v = ui.visuals();
        ui.painter().rect_filled(bar, 3.0, v.weak_text_color().gamma_multiply(0.25));
        if part > 0.0 { ui.painter().rect_filled(egui::Rect::from_min_size(bar.min, vec2((bar.width() * part).max(6.0), 6.0)), 3.0, color); }
    }).response;
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ProgressIndicator, true, format!("{}: {:.0}% used", window(l), part * 100.0)));
    r.on_hover_text(match l.resets { Some(t) => format!("Used of what the plan allows. Starts again {}", theme::date(t, "%A %d %B, %H:%M")), None => "Used of what the plan allows".into() });
}

/// What each agent's account has used of its plan.
fn accounts(ui: &mut Ui, all: &[Account], changing: bool, refused: Option<&str>, now: i64, agents: &Agents, out: &mut Option<Do>) {
    if all.is_empty() { return }
    theme::card(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 6.0;
        for (i, a) in all.iter().enumerate() {
            if i > 0 { ui.add_space(4.0); ui.separator(); ui.add_space(2.0) }
            ui.horizontal(|ui| {
                ui.set_min_height(26.0);
                ui.label(RichText::new(a.kind.name()).color(ui.visuals().strong_text_color()));
                if let Some(p) = &a.plan { ui.weak(plan(p)); }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if a.meter {
                        ui.menu_button(icon::DOTS_THREE, |ui| if ui.add_enabled(!changing, egui::Button::new("Stop showing the usage")).on_hover_text("Takes RustGate's script out of the settings of Claude Code on this server").clicked() { agents.meter(false); ui.close() }).response.on_hover_text("More");
                    }
                    if a.told == Told::Off {
                        if changing { ui.spinner(); } else if ui.button("Show usage").clicked() { *out = Some(Do::Ask) }
                    }
                    if let Some(t) = a.at { ui.weak(if now - t < 90 { "now".into() } else { format!("{} ago", about(now - t)) }).on_hover_text(format!("As the agent last heard it, {}. It hears it with every answer", theme::date(t, "%A %H:%M"))); }
                });
            });
            for l in &a.limits { limit(ui, l, now) }
            let help = match a.told {
                Told::Known | Told::Off => "",
                Told::Soon if a.kind == Kind::Codex => "Appears after its next answer, if you signed in with a ChatGPT plan",
                Told::Soon => "Appears after its next answer, if you signed in with a Claude plan",
                Told::Never => "Does not tell other programs how much of the plan is used",
            };
            if !help.is_empty() { ui.add(egui::Label::new(RichText::new(help).weak()).wrap()); }
            if a.kind == Kind::Claude && let Some(e) = refused { theme::notice(ui, theme::danger(ui), icon::WARNING_CIRCLE, &format!("Nothing was changed: {e}")) }
        }
    });
}

/// `free_workspace` as "Free workspace".
fn plan(p: &str) -> String { sentence(&p.replace('_', " ")) }

/// Asks before anything is changed on the server.
pub fn ask(ctx: &egui::Context, server: &str) -> Option<bool> {
    let mut out = None;
    let modal = theme::modal(ctx, "claude usage").show(ctx, |ui| {
        ui.set_max_width(440.0);
        ui.label(RichText::new("Show how much of your Claude plan is used?").size(18.0).strong());
        ui.add_space(8.0);
        ui.label(format!("Claude Code tells this only to its own status line. RustGate can add a small script there, in the settings of Claude Code on {server}."));
        ui.add_space(8.0);
        for t in ["Your own status line stays as it is, if you have one", "Your sign-in is never read, and nothing is sent to anyone else", "You can take it out again here at any time"] {
            ui.horizontal_top(|ui| { ui.label(RichText::new(icon::CHECK).color(theme::ok(ui))); ui.add(egui::Label::new(t).wrap()); });
        }
        ui.add_space(14.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add(theme::primary("Add it")).clicked() { out = Some(true) }
            if ui.button("Cancel").clicked() { out = Some(false) }
        });
    });
    if modal.should_close() { out = Some(false) }
    out
}

/// What to start, and where.
pub struct Start { kind: Option<Kind>, folder: String, keep: bool, /** It may use this computer. */ reach: bool }

impl Start {
    pub fn new(folder: Option<String>) -> Self { Self { kind: None, folder: folder.unwrap_or_else(|| "~".into()), keep: true, reach: false } }

    /// Returns whether it stays open, and what to do.
    pub fn ui(&mut self, ctx: &egui::Context, agents: &Agents) -> (bool, Option<Do>) {
        let (mut open, mut out) = (true, None);
        let v = agents.view().clone();
        if self.kind.is_none() { self.kind = v.installed.first().copied() }
        let modal = theme::modal(ctx, "start agent").show(ctx, |ui| {
            ui.set_width(440.0);
            ui.label(RichText::new("Start an agent").size(18.0).strong());
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| for k in &v.installed { if ui.add(egui::Button::selectable(self.kind == Some(*k), k.name())).clicked() { self.kind = Some(*k) } });
            ui.add_space(8.0);
            let l = ui.label("Folder it works in");
            let field = ui.add(egui::TextEdit::singleline(&mut self.folder).desired_width(f32::INFINITY).margin(egui::Margin::symmetric(8, 6))).labelled_by(l.id);
            // Where others work is where the next one is likely to be wanted.
            let mut known: Vec<&str> = v.agents.iter().map(|a| a.folder.as_str()).filter(|f| !f.is_empty() && *f != self.folder).collect();
            known.sort_unstable();
            known.dedup();
            let mut chosen = None;
            if !known.is_empty() { ui.horizontal_wrapped(|ui| for f in known.iter().take(6) { if ui.small_button(format!("{}  {}", icon::FOLDER_SIMPLE, end(f))).on_hover_text(*f).clicked() { chosen = Some((*f).to_owned()) } }); }
            if let Some(f) = chosen { self.folder = f }
            ui.add_space(8.0);
            if v.stage.is_none() {
            let with = match v.keep { Some(Keep::Tmux) => "tmux", Some(Keep::Screen) => "screen", None => "" };
            ui.add_enabled(v.keep.is_some(), egui::Checkbox::new(&mut self.keep, "Keep it running when the connection ends"));
            ui.add(egui::Label::new(RichText::new(match v.keep {
                Some(_) if self.keep => format!("It runs in {with}. Close the tab or RustGate at any time, and open the agent again from the list."),
                Some(_) => "It ends together with this connection.".into(),
                None => "This needs tmux or screen, and neither is on this server. The agent ends together with this connection.".into(),
            }).weak()).wrap());
            if self.kind.is_some_and(Kind::takes) { ui.add_space(4.0); ui.checkbox(&mut self.reach, "It may use this computer").on_hover_text("Only this session. How far it may go is what you choose for this server"); }
            } else { ui.add(egui::Label::new(RichText::new("It opens in a window of its own on that desktop.").weak()).wrap()); }
            ui.add_space(14.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (ui.add_enabled(self.kind.is_some(), theme::primary("Start")).clicked() || enter) && let Some(k) = self.kind {
                    let folder = self.folder.trim();
                    let name = Some(last(folder)).filter(|n| !matches!(*n, "" | "~" | "/")).unwrap_or_else(|| k.program());
                    open = false;
                    if v.stage.is_some() { out = Some(Do::There { program: k.program(), folder: folder.to_owned() }); return }
                    // The time keeps two of them in one folder apart.
                    let session = format!("{name}-{}", theme::date(jiff::Timestamp::now().as_second(), "%H%M%S"));
                    let (title, keep) = (format!("{} · {name}", k.name()), v.keep.filter(|_| self.keep));
                    out = Some(if self.reach && k.takes() { Do::Admit(Launch::New { kind: k, folder: folder.into(), keep, session, name: title }) } else { Do::Open { name: title, command: work::start(k, folder, keep, &session, None) } });
                }
                if ui.button("Cancel").clicked() { open = false }
            });
        });
        if modal.should_close() { open = false }
        (open, out)
    }
}

fn last(folder: &str) -> &str { folder.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or("") }

/// The parts of the list, in the order in which they matter.
const GROUPS: [(State, &str); 4] = [(State::Waiting, "Needs you"), (State::Working, "Working"), (State::Running, "Running"), (State::Idle, "Ready")];

pub fn waiting(agents: &Agents) -> usize { agents.view().agents.iter().filter(|a| waits(a)).count() }

/// Why a tab stands out.
#[derive(Clone, PartialEq)]
pub struct Mark { /** Otherwise something has finished. */ pub waits: bool, /** The user has not been to the tab since. */ pub fresh: bool, pub text: String }

/// What the user has seen of the agents in a tab.
#[derive(Default)]
pub struct Seen { waits: Vec<String>, done: Vec<(Option<u32>, String)> }

impl Seen {
    pub fn finished(&mut self, a: &Agent) { self.done.retain(|d| d.1 != a.name); self.done.push((a.pid, a.name.clone())) }

    /// The user looks at the tab.
    pub fn looked(&mut self, agents: &[Agent]) { self.done.clear(); self.waits = agents.iter().filter(|a| waits(a)).map(Agent::key).collect() }

    /// Forgets what is answered, so that the next question stands out again.
    pub fn tidy(&mut self, agents: &[Agent]) { self.waits.retain(|k| agents.iter().any(|a| waits(a) && a.key() == *k)) }

    /// `others` run in the terminal of another tab, which is marked for them.
    pub fn mark(&self, agents: &[Agent], others: &[u32]) -> Option<Mark> {
        let mine = |p: Option<u32>| p.is_none_or(|p| !others.contains(&p));
        let mut w: Vec<&Agent> = agents.iter().filter(|a| waits(a) && mine(a.pid)).collect();
        let fresh = |a: &&Agent| !self.waits.contains(&a.key());
        let done: Vec<&str> = self.done.iter().filter(|d| mine(d.0)).map(|d| d.1.as_str()).collect();
        let some = |n: &[&str], one: &str, more: &str| match n { [a] => format!("“{a}” {one}"), _ => format!("{} agents {more}", n.len()) };
        if w.iter().any(fresh) { w.retain(fresh); return Some(Mark { waits: true, fresh: true, text: some(&w.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), "needs you", "need you") }) }
        if !done.is_empty() { return Some(Mark { waits: false, fresh: true, text: some(&done, "has finished", "have finished") }) }
        (!w.is_empty()).then(|| Mark { waits: true, fresh: false, text: some(&w.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), "still waits for you", "still wait for you") })
    }
}

fn waits(a: &Agent) -> bool { a.state == State::Waiting && a.pid.is_some() }

/// Lets the user choose what to be told about.
pub fn tell(ui: &mut Ui, s: &mut AgentSettings) {
    ui.checkbox(&mut s.marks, "Mark the tab when an agent needs me or has finished");
    ui.checkbox(&mut s.waiting, "Tell me when an agent needs an answer");
    ui.checkbox(&mut s.done, "Tell me when an agent has finished");
}

pub fn ui(ui: &mut Ui, agents: &Agents, now_told: AgentSettings, guests: &Guests) -> Option<Do> {
    let mut out = None;
    let v = agents.view().clone();
    let now = jiff::Timestamp::now().as_second();
    // Times on screen go on while nothing else happens.
    ui.ctx().request_repaint_after(std::time::Duration::from_secs(20));
    egui::Frame::new().inner_margin(12).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("AI agents").size(16.0).color(ui.visuals().strong_text_color()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (glyph, name) = if now_told.any() { (icon::BELL_RINGING, "Notifications are on") } else { (icon::BELL_SLASH, "Notifications are off") };
                // On a desktop there is nothing to do with either before the helper runs.
                let ready = v.stage.is_none_or(|s| s == Stage::On);
                if ready && ui.add_enabled(!v.installed.is_empty(), egui::Button::new(format!("{}  New", icon::PLUS))).on_hover_text("Start an agent on this server").on_disabled_hover_text("There is no agent on this server that can be started").clicked() { out = Some(Do::Start) }
                let r = theme::toggle(ui, now_told.any(), glyph, "", name);
                egui::Popup::menu(&r).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
                    ui.label(RichText::new("Notifications").color(ui.visuals().strong_text_color()));
                    let mut s = now_told;
                    tell(ui, &mut s);
                    ui.weak("For the agents on all your servers");
                    if s != now_told { out = Some(Do::Tell(s)) }
                });
                if ready && theme::icon_button(ui, icon::ARROW_CLOCKWISE, "Look again now").clicked() { agents.refresh() }
            });
        });
        ui.add_space(4.0);
        if v.stage == Some(Stage::Off) {
            if let Some(e) = &v.problem { theme::notice(ui, theme::warn(ui), icon::WARNING, &sentence(e)); ui.add_space(10.0) }
            ui.add(egui::Label::new("See which AI agents run on this desktop, such as Claude Code or Codex, what they do, and what they have changed.").wrap());
            ui.add_space(6.0);
            ui.add(egui::Label::new(RichText::new("For this RustGate starts a small program there, through the Run window of Windows. Leave the keyboard and mouse alone for five seconds. The program needs no administrator, and ends with this connection.").weak()).wrap());
            ui.add_space(10.0);
            if ui.add(theme::primary("Look for agents")).clicked() { out = Some(Do::Begin) }
            return;
        }
        if v.stage == Some(Stage::Starting) { ui.horizontal(|ui| { ui.spinner(); ui.add(egui::Label::new(RichText::new("Starting the helper on the desktop…").weak()).wrap()); }); return }
        if let Some(e) = &v.problem { theme::notice(ui, theme::warn(ui), icon::WARNING, &format!("Not up to date: {e}")); ui.add_space(6.0) }
        if !v.known { if v.problem.is_none() { ui.horizontal(|ui| { ui.spinner(); ui.weak("Looking for agents…"); }); } return }
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            accounts(ui, &v.accounts, v.changing, v.refused.as_deref(), now, agents, &mut out);
            if v.agents.is_empty() { theme::empty(ui, icon::ROBOT, "No agents are running", "Claude Code, Codex, Gemini CLI and others appear here as soon as they run in this account."); return }
            let (on, off): (Vec<_>, Vec<_>) = v.agents.iter().partition(|a| a.pid.is_some());
            for (s, title) in GROUPS {
                let mut some = on.iter().filter(|a| a.state == s).peekable();
                if some.peek().is_none() { continue }
                let color = state(ui, s).0;
                ui.add_space(8.0);
                ui.horizontal(|ui| { theme::dot(ui, color); ui.label(RichText::new(title).color(ui.visuals().strong_text_color())); ui.weak(on.iter().filter(|a| a.state == s).count().to_string()); });
                ui.add_space(2.0);
                for a in some { one(ui, a, now, v.keep, guests, &mut out) }
            }
            if !off.is_empty() {
                ui.add_space(8.0);
                egui::CollapsingHeader::new(format!("Not running  {}", off.len())).id_salt("off").show_unindented(ui, |ui| for a in off { one(ui, a, now, v.keep, guests, &mut out) });
            }
        });
    });
    out
}

pub fn sentence(t: &str) -> String { let mut c = t.chars(); c.next().map_or_else(String::new, |f| f.to_uppercase().chain(c).collect()) }

/// One line of small text, whose parts are left out when there is nothing to say.
fn line(ui: &mut Ui, parts: &[String]) -> egui::Response {
    ui.add(egui::Label::new(RichText::new(parts.iter().filter(|p| !p.is_empty()).map(String::as_str).collect::<Vec<_>>().join("  ·  ")).size(12.5).weak()).truncate())
}

fn one(ui: &mut Ui, a: &Agent, now: i64, keep: Option<Keep>, guests: &Guests, out: &mut Option<Do>) {
    let v = ui.visuals();
    let needs = a.state == State::Waiting && a.pid.is_some();
    let edge = if needs { egui::Stroke::new(1.0, theme::warn(ui)) } else { v.widgets.noninteractive.bg_stroke };
    let (label, help) = way(a);
    let can = a.place == Place::Here || a.open().is_some();
    egui::Frame::new().fill(v.window_fill).stroke(edge).corner_radius(8).inner_margin(egui::Margin::symmetric(10, 8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.horizontal(|ui| ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if a.place != Place::Desktop {
            let b = if needs { theme::primary(label) } else { egui::Button::new(label) };
            let r = ui.add_enabled(can, b.min_size(vec2(64.0, 26.0))).on_hover_text(help).on_disabled_hover_text(help);
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, can, format!("{label}: {}", a.name)));
            // One that was let in is let in again when it goes on.
            let again = guests.has(a) && a.pid.is_none();
            if r.clicked() { *out = Some(match a.open() { Some(_) if again => Do::Admit(Launch::Go { agent: Box::new(a.clone()), keep }), Some(command) => Do::Open { name: a.name.clone(), command }, None => Do::Look }) }
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| ui.add(egui::Label::new(theme::name(&a.name, 14.0, Some(ui.visuals().strong_text_color()))).truncate()).on_hover_text(&a.name));
        }));
        let time = match a.since { Some(t) if a.pid.is_some() => format!("for {}", about(now - t)), _ if a.started > 0 && a.pid.is_some() => format!("since {}", theme::date(a.started, if now - a.started < 20 * 3600 { "%H:%M" } else { "%a %H:%M" })), _ => String::new() };
        ui.horizontal(|ui| ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            if a.takes() {
                if guests.has(a) {
                    let r = theme::toggle(ui, true, icon::DESKTOP, "", "It can use your computer");
                    egui::Popup::menu(&r).show(|ui| if ui.button("Take the access away").clicked() { *out = Some(Do::Dismiss(a.clone())) });
                } else {
                    let help = if a.pid.is_some() { "Let this session use your computer. An agent learns of that only when it starts, so this goes on with a copy of the conversation in a new tab" } else { "Go on with this session, and let it use your computer" };
                    if theme::icon_button(ui, icon::DESKTOP, help).clicked() { *out = Some(Do::Admit(Launch::Go { agent: Box::new(a.clone()), keep })) }
                }
            }
            if !a.folder.is_empty() && theme::icon_button(ui, icon::GIT_DIFF, "What has changed in its folder").clicked() { *out = Some(Do::Changes { name: a.name.clone(), folder: a.folder.clone() }) }
            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                line(ui, &[a.kind.name().into(), time, place(a)]);
                if !a.folder.is_empty() { line(ui, &[end(&a.folder)]).on_hover_text(&a.folder); }
            });
        }));
        if let Some(u) = &a.usage {
            let cost = u.cost.filter(|c| *c > 0.0).map(|c| format!("${c:.2}")).unwrap_or_default();
            line(ui, &[u.model.trim_start_matches("claude-").into(), if u.context > 0 { format!("{} tokens", tokens(u.context)) } else { String::new() }, cost])
                .on_hover_text("The model, how long the conversation is now, and what it would have cost at the prices of the API. With a plan you do not pay that");
        }
    });
    ui.add_space(4.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tab_stands_out_until_it_is_seen() {
        let a = |name: &str, pid, state| Agent { kind: Kind::Claude, name: name.into(), folder: String::new(), state, place: Place::Elsewhere, started: 0, since: None, pid: Some(pid), session: Some(name.into()), id: None, usage: None };
        let mut s = Seen::default();
        let mark = |s: &Seen, l: &[Agent], o: &[u32]| s.mark(l, o).map(|m| (m.waits, m.fresh, m.text));
        let one = [a("Shop", 1, State::Waiting), a("Blog", 2, State::Working)];
        assert_eq!(mark(&s, &one, &[]), Some((true, true, "“Shop” needs you".into())));
        // It is in the terminal of another tab.
        assert_eq!(mark(&s, &one, &[1]), None);
        s.looked(&one);
        assert_eq!(mark(&s, &one, &[]), Some((true, false, "“Shop” still waits for you".into())));
        let two = [a("Shop", 1, State::Working), a("Blog", 2, State::Idle)];
        s.tidy(&two);
        s.finished(&two[1]);
        s.finished(&two[1]);
        assert_eq!(mark(&s, &two, &[]), Some((false, true, "“Blog” has finished".into())));
        // Asked once more, it stands out once more, before what has finished.
        assert_eq!(mark(&s, &one, &[]), Some((true, true, "“Shop” needs you".into())));
        s.looked(&two);
        assert_eq!(mark(&s, &two, &[]), None);
    }

    #[test]
    fn says_numbers_shortly() {
        assert_eq!([tokens(999), tokens(303_417), tokens(1_250_000)], ["999", "303K", "1.2M"]);
        assert_eq!([end("/srv/shop"), end("/home/someone/projects/customers/shop/backend")], ["/srv/shop", "…/shop/backend"]);
        assert_eq!((end(r"C:\Users\someone\Documents\projects\shop"), last(r"C:\work\shop\")), (r"…\projects\shop".into(), "shop"));
        let l = |minutes| window(&Limit { minutes, percent: 0.0, resets: None, money: None });
        assert_eq!([l(300), l(10_080), l(1440), l(45), l(0)], ["5 hours", "Week", "1 day", "45 minutes", "Spending"]);
        assert_eq!([about(-5), about(59), about(3599), about(7300), about(200_000)], ["0 s", "59 s", "59 min", "2 h", "2 days"]);
        assert_eq!([again(10, 10), again(10, 5), again(1810, 10)], ["started again", "resets in 1 min", "resets in 30 min"]);
        assert_eq!([plan("plus"), plan("free_workspace"), plan("")], ["Plus", "Free workspace", ""]);
    }
}
