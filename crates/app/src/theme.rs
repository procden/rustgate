//! Colours, fonts and the small building blocks every screen shares.

use egui::{Align2, Color32, CornerRadius, FontId, Response, RichText, Sense, Stroke, Ui, Visuals, vec2};
use rustgate_core::Protocol;

pub use egui_phosphor::regular as icon;

pub const ACCENT: Color32 = Color32::from_rgb(0xE0, 0x6C, 0x3A);
const ACCENT_FILL: Color32 = Color32::from_rgb(0xB9, 0x4E, 0x20);

/// A status colour readable on the current background.
fn pick(ui: &Ui, dark: u32, light: u32) -> Color32 {
    let c = if ui.visuals().dark_mode { dark } else { light };
    Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}
pub fn ok(ui: &Ui) -> Color32 { pick(ui, 0x4CC27A, 0x1B7A43) }
pub fn warn(ui: &Ui) -> Color32 { pick(ui, 0xE5A93A, 0x8F5A00) }
pub fn danger(ui: &Ui) -> Color32 { pick(ui, 0xF0706B, 0xC0302B) }
pub const DANGER_FILL: Color32 = Color32::from_rgb(0xC0, 0x36, 0x32);

pub fn protocol(ui: &Ui, p: Protocol) -> Color32 {
    match p {
        Protocol::Rdp => pick(ui, 0x6BA4F2, 0x1F5FB8),
        Protocol::Ssh => pick(ui, 0x4CC27A, 0x1B7A43),
        Protocol::Vnc => pick(ui, 0xB893EC, 0x7140B8),
        Protocol::Mikrotik => pick(ui, 0xEC8F45, 0xA84E10),
        Protocol::Sftp => pick(ui, 0x4DC4BE, 0x0F766E),
        Protocol::Ftp => pick(ui, 0xE3C04B, 0x7A6000),
        Protocol::Telnet => pick(ui, 0xA3ADBA, 0x55606E),
        Protocol::Web => pick(ui, 0x63BEEB, 0x0B6A99),
    }
}

/// Colours a connection can be marked with. The first means none.
pub const MARKS: [(&str, u32, u32); 9] = [
    ("None", 0, 0), ("Red", 0xE5605C, 0xC8372F), ("Orange", 0xE8894A, 0xB8560F), ("Yellow", 0xE3C04B, 0x8F7000), ("Green", 0x52BE7C, 0x23824A),
    ("Teal", 0x4DC4BE, 0x0F7F78), ("Blue", 0x6BA4F2, 0x2A68C4), ("Purple", 0xB893EC, 0x7A48C2), ("Pink", 0xEB86B8, 0xB23A78),
];

pub fn mark(ui: &Ui, i: u8) -> Option<Color32> { MARKS.get(usize::from(i)).filter(|_| i > 0).map(|m| pick(ui, m.1, m.2)) }

pub fn protocol_icon(p: Protocol) -> &'static str {
    match p {
        Protocol::Rdp => icon::DESKTOP,
        Protocol::Ssh => icon::TERMINAL_WINDOW,
        Protocol::Vnc => icon::MONITOR_PLAY,
        Protocol::Mikrotik => icon::HARD_DRIVES,
        Protocol::Sftp => icon::FOLDERS,
        Protocol::Ftp => icon::CLOUD_ARROW_UP,
        Protocol::Telnet => icon::TERMINAL,
        Protocol::Web => icon::GLOBE,
    }
}

pub fn apply(ctx: &egui::Context) {
    for (theme, mut v) in [(egui::Theme::Dark, Visuals::dark()), (egui::Theme::Light, Visuals::light())] {
        let rgb = Color32::from_rgb;
        
        let line = if theme == egui::Theme::Dark {
            v.panel_fill = rgb(0x1A, 0x1C, 0x20);
            v.window_fill = rgb(0x22, 0x25, 0x2A);
            v.extreme_bg_color = rgb(0x12, 0x14, 0x17);
            v.faint_bg_color = rgb(0x20, 0x23, 0x28);
            v.weak_text_color = Some(rgb(0x9A, 0xA2, 0xAE));
            v.widgets.noninteractive.fg_stroke.color = rgb(0xD5, 0xD9, 0xE0);
            v.widgets.inactive.fg_stroke.color = rgb(0xDF, 0xE3, 0xE9);
            v.widgets.inactive.weak_bg_fill = rgb(0x2D, 0x31, 0x38);
            v.widgets.inactive.bg_fill = rgb(0x59, 0x60, 0x6C);
            v.widgets.hovered.weak_bg_fill = rgb(0x39, 0x3E, 0x47);
            rgb(0x33, 0x37, 0x3E)
        } else {
            v.panel_fill = rgb(0xF6, 0xF7, 0xF9);
            v.window_fill = Color32::WHITE;
            v.extreme_bg_color = Color32::WHITE;
            v.faint_bg_color = rgb(0xEC, 0xEE, 0xF2);
            v.weak_text_color = Some(rgb(0x5A, 0x63, 0x70));
            v.widgets.noninteractive.fg_stroke.color = rgb(0x26, 0x2B, 0x33);
            v.widgets.inactive.fg_stroke.color = rgb(0x26, 0x2B, 0x33);
            v.widgets.inactive.weak_bg_fill = rgb(0xE2, 0xE5, 0xEA);
            v.widgets.inactive.bg_fill = rgb(0xD0, 0xD5, 0xDC);
            v.widgets.hovered.weak_bg_fill = rgb(0xD4, 0xD9, 0xE0);
            // Text fields need an edge on white.
            v.widgets.inactive.bg_stroke = Stroke::new(1.0, rgb(0x9D, 0xA6, 0xB3));
            rgb(0xD6, 0xDA, 0xE1)
        };
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, line);
        v.window_stroke = Stroke::new(1.0, line);
        v.window_corner_radius = CornerRadius::same(10);
        v.menu_corner_radius = CornerRadius::same(8);
        v.selection.bg_fill = ACCENT.gamma_multiply(0.38);
        v.selection.stroke = Stroke::new(1.0, v.strong_text_color());
        v.hyperlink_color = if v.dark_mode { ACCENT } else { rgb(0xA8, 0x42, 0x14) };
        for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
            w.corner_radius = CornerRadius::same(6);
        }
        ctx.set_visuals_of(theme, v);
    }
    // These keys change the text size of terminals. The size of everything is in the settings.
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = vec2(8.0, 7.0);
        s.spacing.button_padding = vec2(10.0, 5.0);
        s.spacing.interact_size.y = 28.0;
        s.spacing.menu_margin = egui::Margin::same(6);
        s.spacing.window_margin = egui::Margin::same(18);
        s.text_styles.insert(egui::TextStyle::Heading, FontId::proportional(19.0));
        s.text_styles.insert(egui::TextStyle::Body, FontId::proportional(14.0));
        s.text_styles.insert(egui::TextStyle::Button, FontId::proportional(14.0));
        s.text_styles.insert(egui::TextStyle::Small, FontId::proportional(12.0));
    });
}

/// Windows' own interface font comes first there. What is missing in a font comes from others of the system.
pub fn add_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    #[cfg(windows)]
    for file in ["segoeui.ttf", "seguisym.ttf"] {
        let dir = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into())).join("Fonts");
        let Ok(bytes) = std::fs::read(dir.join(file)) else { continue };
        fonts.font_data.insert(file.into(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
        for (family, list) in &mut fonts.families {
            if file == "segoeui.ttf" && *family == egui::FontFamily::Proportional { list.insert(0, file.into()) } else { list.push(file.into()) }
        }
    }
    // Windows has these letters in its own font. Elsewhere it depends on what is installed.
    #[cfg(not(windows))]
    {
        fonts.font_data.insert("Vazirmatn".into(), std::sync::Arc::new(egui::FontData::from_static(include_bytes!("../res/fonts/Vazirmatn-UI-NL-Regular.ttf"))));
        for list in fonts.families.values_mut() { list.push("Vazirmatn".into()) }
    }
    crate::fonts::set_base(ctx, fonts);
}

/// Remembers that keys go to a server now, so that no single letter is taken for a shortcut.
pub fn set_typing(ctx: &egui::Context) {
    let (id, n) = (typing_id(ctx), ctx.cumulative_pass_nr());
    ctx.data_mut(|d| { d.insert_temp(id, n); });
}

fn typing_id(ctx: &egui::Context) -> egui::Id { egui::Id::unique("typing").with(ctx.viewport_id()) }

/// Whether letters typed now belong to a text field or a server.
pub fn is_typing(ctx: &egui::Context) -> bool {
    let (id, n) = (typing_id(ctx), ctx.cumulative_pass_nr());
    ctx.text_edit_focused() || ctx.data(|d| d.get_temp::<u64>(id)).is_some_and(|seen| seen + 1 >= n)
}

/// Whether the session being drawn may take the keyboard without a click. Of several side by side only one may.
pub fn set_front(ctx: &egui::Context, on: bool) {
    let id = egui::Id::unique("front").with(ctx.viewport_id());
    ctx.data_mut(|d| { d.insert_temp(id, on); });
}

pub fn is_front(ctx: &egui::Context) -> bool {
    let id = egui::Id::unique("front").with(ctx.viewport_id());
    ctx.data(|d| d.get_temp(id)).unwrap_or(true)
}

pub fn dot(ui: &mut Ui, color: Color32) {
    let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
    ui.painter().circle_filled(r.center(), 4.0, color);
}

pub fn primary(text: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text).color(Color32::WHITE)).fill(ACCENT_FILL)
}

pub fn destructive(text: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text).color(Color32::WHITE)).fill(DANGER_FILL)
}

/// A button showing only an icon. `name` is its tooltip and what screen readers say.
pub fn icon_button(ui: &mut Ui, glyph: &str, name: &str) -> Response {
    let r = ui.add(egui::Button::new(RichText::new(glyph).size(17.0)).frame_when_inactive(false).min_size(vec2(30.0, 28.0)));
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    r.on_hover_text(name)
}

/// Like [`icon_button`], and shown as pressed while `on`.
pub fn toggle(ui: &mut Ui, on: bool, glyph: &str, label: &str, help: &str) -> Response {
    let text = if label.is_empty() { RichText::new(glyph).size(17.0) } else { RichText::new(format!("{glyph}  {label}")) };
    let r = ui.add(egui::Button::selectable(on, text).frame_when_inactive(!label.is_empty()).min_size(vec2(30.0, 28.0)));
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, if label.is_empty() { help } else { label }));
    r.on_hover_text(help)
}

/// A number at the corner of something, for what waits there.
pub fn badge(ui: &Ui, at: egui::Rect, n: usize) {
    let c = at.right_top() + vec2(-3.0, 3.0);
    ui.painter().circle_filled(c, 8.0, warn(ui));
    ui.painter().text(c, egui::Align2::CENTER_CENTER, if n > 9 { "9+".into() } else { n.to_string() }, FontId::proportional(10.5), ui.visuals().panel_fill);
}

/// A small tinted label, such as a tag or a state.
pub fn chip(ui: &mut Ui, text: &str, color: Color32) {
    egui::Frame::new().fill(color.gamma_multiply(0.16)).corner_radius(9).inner_margin(egui::Margin::symmetric(8, 2)).show(ui, |ui| ui.add(egui::Label::new(RichText::new(text).size(12.0).color(color)).extend()));
}

/// Says that there is nothing here yet, and what to do about it.
pub fn empty(ui: &mut Ui, glyph: &str, title: &str, help: &str) {
    ui.add_space(28.0);
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(glyph).size(40.0).weak());
        ui.label(RichText::new(title).size(16.0).strong());
        if !help.is_empty() { ui.add(egui::Label::new(RichText::new(help).weak()).wrap()); }
    });
}

/// One of a few choices, shown side by side.
pub fn segmented<T: PartialEq + Copy>(ui: &mut Ui, value: &mut T, items: &[(T, String)]) -> bool {
    let mut changed = false;
    egui::Frame::new().fill(ui.visuals().extreme_bg_color).corner_radius(8).inner_margin(3).stroke(ui.visuals().widgets.noninteractive.bg_stroke).show(ui, |ui| ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        for (v, label) in items {
            if ui.add(egui::Button::selectable(*value == *v, label)).clicked() && *value != *v { (*value, changed) = (*v, true) }
        }
    }));
    changed
}

pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let v = ui.visuals();
    egui::Frame::new().fill(v.window_fill).stroke(v.widgets.noninteractive.bg_stroke).corner_radius(10).inner_margin(16).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui)
    }).inner
}

/// A card with a title and an explanation.
pub fn section<R>(ui: &mut Ui, title: &str, help: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    let r = card(ui, |ui| {
        ui.label(RichText::new(title).size(16.0).color(ui.visuals().strong_text_color()));
        if !help.is_empty() { ui.weak(help); }
        ui.add_space(6.0);
        add(ui)
    });
    ui.add_space(6.0);
    r
}

/// A message with an icon, so that it does not rely on colour alone.
pub fn notice(ui: &mut Ui, color: Color32, glyph: &str, text: &str) {
    ui.horizontal_top(|ui| {
        ui.label(RichText::new(glyph).size(17.0).color(color));
        ui.add(egui::Label::new(RichText::new(text).color(color)).wrap());
    });
}

pub fn modal(ctx: &egui::Context, id: &str) -> egui::Modal {
    egui::Modal::new(egui::Id::unique(id)).frame(egui::Frame::popup(&ctx.global_style()).inner_margin(20).corner_radius(12))
}

/// Smaller lines in lists.
pub static COMPACT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A clickable line as wide as the list.
#[derive(Default)]
pub struct Row<'a> { pub depth: usize, pub icon: &'a str, pub color: Option<Color32>, pub text: &'a str, pub detail: &'a str, pub selected: bool, pub marker: Option<Color32>, pub drop: bool,
    /// Colour of a stripe at the left edge.
    pub stripe: Option<Color32> }

impl Row<'_> {
    pub fn show(&self, ui: &mut Ui) -> Response {
        let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), if COMPACT.load(std::sync::atomic::Ordering::Relaxed) { 23.0 } else { 29.0 }), Sense::click_and_drag());
        r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, self.selected, self.text));
        if !ui.is_rect_visible(rect) { return r }
        let v = ui.visuals();
        let p = ui.painter();
        let fill = if self.selected { v.selection.bg_fill } else if r.hovered() || self.drop { v.widgets.hovered.weak_bg_fill } else { Color32::TRANSPARENT };
        p.rect_filled(rect, 6.0, fill);
        if r.has_focus() || self.drop { p.rect_stroke(rect, 6.0, Stroke::new(1.0, ACCENT), egui::StrokeKind::Inside); }
        if let Some(c) = self.stripe { p.rect_filled(egui::Rect::from_min_size(rect.min + vec2(1.0, 5.0), vec2(3.0, rect.height() - 10.0)), 2.0, c); }
        let mut x = rect.left() + 8.0 + self.depth as f32 * 16.0;
        if !self.icon.is_empty() {
            p.text(egui::pos2(x, rect.center().y), Align2::LEFT_CENTER, self.icon, FontId::proportional(16.0), self.color.unwrap_or(v.weak_text_color()));
            x += 23.0;
        }
        let mut right = rect.right() - 8.0;
        if let Some(c) = self.marker { p.circle_filled(egui::pos2(right - 4.0, rect.center().y), 4.0, c); right -= 14.0 }
        let galley = |text: &str, size: f32, color, width: f32| name(text, size, Some(color)).into_galley(ui, Some(egui::TextWrapMode::Truncate), width.max(10.0), FontId::proportional(size));
        let name = galley(self.text, 14.0, v.text_color(), right - x);
        let (nw, nh) = (name.size().x, name.size().y);
        p.galley(egui::pos2(x, rect.center().y - nh / 2.0), name, v.text_color());
        // The detail gives way to the name.
        let room = right - x - nw - 14.0;
        if !self.detail.is_empty() && room > 36.0 {
            let d = galley(self.detail, 12.0, v.weak_text_color(), room);
            p.galley(egui::pos2(right - d.size().x, rect.center().y - d.size().y / 2.0), d, v.weak_text_color());
        }
        r
    }
}

/// A name in the right order, also if it is Persian, Arabic or Hebrew. Without a colour it takes that of its place.
pub fn name(text: &str, size: f32, color: Option<Color32>) -> egui::WidgetText {
    let color = color.unwrap_or(Color32::PLACEHOLDER);
    let Some(parts) = crate::bidi::parts(text) else { return RichText::new(text).size(size).color(color).into() };
    let mut job = egui::text::LayoutJob::default();
    // Each part is shaped on its own.
    for p in parts { job.append(&p, 0.0, egui::TextFormat::simple(FontId::proportional(size), color)) }
    job.into()
}

pub fn count(n: usize, one: &str, many: &str) -> String { format!("{n} {}", if n == 1 { one } else { many }) }

/// A number of bytes with a unit people read.
pub fn bytes(n: u64) -> String {
    let (mut v, mut unit) = (n as f64, 0);
    while v >= 1024.0 && unit < 4 { v /= 1024.0; unit += 1 }
    if unit == 0 { format!("{n} B") } else { format!("{v:.1} {}", ["B", "KiB", "MiB", "GiB", "TiB"][unit]) }
}

/// How long ago something happened.
pub fn since(t: u64) -> String {
    match now().saturating_sub(t) / 60 {
        0 => "just now".into(),
        m @ 1..60 => format!("{m} min ago"),
        m @ 60..1440 => format!("{} h ago", m / 60),
        m @ 1440..2880 => format!("{} day ago", m / 1440),
        m => format!("{} days ago", m / 1440),
    }
}

pub fn now() -> u64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) }

/// A date and time as the clock on the wall shows it.
pub fn date(t: i64, format: &str) -> String {
    jiff::Timestamp::from_second(t).ok().and_then(|t| jiff::fmt::strtime::format(format, &t.to_zoned_datetime(jiff::tz::TimeZone::system())).ok()).unwrap_or_default()
}

pub fn duration(s: u64) -> String {
    match s { 0..60 => format!("{s} s"), 60..3600 => format!("{} min", s / 60), _ => format!("{} h {} min", s / 3600, s / 60 % 60) }
}

/// Keys that end a field or dialog. In the moment a session gets the keyboard, they were meant for what had it before.
pub fn brings_focus(e: &egui::Event) -> bool { matches!(e, egui::Event::Key { key: egui::Key::Enter | egui::Key::Escape | egui::Key::Tab, .. }) }
