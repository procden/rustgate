//! Fonts installed on this computer, for terminals. Nothing is read before it is needed.

use std::{collections::HashSet, sync::{Arc, Mutex, OnceLock, mpsc}};

use egui::{Context, FontData, FontDefinitions, FontFamily};
use fontique::{Collection, CollectionOptions, FamilyInfo, FontStyle, SourceCache, SourceCacheOptions};
use skrifa::{FontRef, MetadataProvider as _, instance::{LocationRef, Size}, raw::TableProvider as _};

/// Persian and Arabic letters that are exactly as wide as those of the built-in font, also where they are joined.
const VAZIR: &[u8] = include_bytes!("../res/fonts/Vazir-Code-Hack-WOL.ttf");

/// What the built-in font lacks, such as Hebrew, comes from the first of these.
const RTL: [&str; 4] = ["Tahoma", "Segoe UI", "DejaVu Sans", "FreeMono"];

/// Names of the fonts to choose from.
#[derive(Default)]
pub struct Lists {
    /// All letters are equally wide, as terminals need it.
    pub mono: Vec<String>,
    /// Has all letters of Persian.
    pub rtl: Vec<String>,
}

enum Job { List, Load(String, bool) }

#[derive(Default)]
struct State { base: FontDefinitions, asked: HashSet<FontFamily>, worker: Option<mpsc::Sender<Job>> }

fn state() -> &'static Mutex<State> { static S: OnceLock<Mutex<State>> = OnceLock::new(); S.get_or_init(Mutex::default) }

static LISTS: OnceLock<Lists> = OnceLock::new();

/// Tells which fonts the rest of the application uses. Fonts loaded later are added to them.
pub fn set_base(ctx: &Context, base: FontDefinitions) {
    let mut base = base;
    base.font_data.insert("Vazir Code".into(), Arc::new(FontData::from_static(VAZIR)));
    let mut list = base.families.get(&FontFamily::Monospace).cloned().unwrap_or_default();
    list.insert(0, "Vazir Code".into());
    base.families.insert(key("", true), list);
    state().lock().expect("lock").base = base.clone();
    ctx.set_fonts(base);
}

fn ask(ctx: &Context, s: &mut State, j: Job) {
    let ctx = ctx.clone();
    let worker = s.worker.get_or_insert_with(|| {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new().name("fonts".into()).spawn(move || run(&ctx, &rx)).expect("a thread");
        tx
    });
    let _ = worker.send(j);
}

/// The font for a terminal. While it is being read, and if it does not exist, the built-in one is used.
pub fn family(ctx: &Context, name: &str, rtl: bool) -> FontFamily {
    if name.is_empty() && !rtl { return FontFamily::Monospace }
    let f = key(name, rtl);
    let known = ctx.fonts(|x| x.definitions().families.contains_key(&f));
    // The built-in one is there from the start, and gets another font behind it.
    if known && !(rtl && name.is_empty()) { return f }
    let mut s = state().lock().expect("lock");
    if s.asked.insert(f.clone()) { ask(ctx, &mut s, Job::Load(name.into(), rtl)) }
    if known { f } else if rtl { key("", true) } else { FontFamily::Monospace }
}

fn key(name: &str, rtl: bool) -> FontFamily { FontFamily::Name(format!("{}:{name}", if rtl { "rtl" } else { "text" }).into()) }

/// The fonts to choose from, once they are known.
pub fn lists(ctx: &Context) -> Option<&'static Lists> {
    if LISTS.get().is_none() {
        let mut s = state().lock().expect("lock");
        if s.asked.insert(FontFamily::Name("list".into())) { ask(ctx, &mut s, Job::List) }
    }
    LISTS.get()
}

fn run(ctx: &Context, rx: &mpsc::Receiver<Job>) {
    let mut fonts = Collection::new(CollectionOptions { shared: false, system_fonts: true });
    let mut cache = SourceCache::new(SourceCacheOptions::default());
    while let Ok(j) = rx.recv() {
        match j {
            Job::List => { let _ = LISTS.set(list(&mut fonts, &mut cache)); }
            Job::Load(name, rtl) => {
                let found = if name.is_empty() { RTL.iter().find_map(|n| load(&mut fonts, &mut cache, n).filter(persian)) } else { load(&mut fonts, &mut cache, &name) };
                let mut s = state().lock().expect("lock");
                let mut list = s.base.families.get(&if rtl { key("", true) } else { FontFamily::Monospace }).cloned().unwrap_or_default();
                // Without the font the family is still made, so that nobody waits for it forever.
                if let Some(d) = found {
                    let id = format!("chosen:{rtl}:{name}");
                    s.base.font_data.insert(id.clone(), Arc::new(d));
                    list.insert(usize::from(name.is_empty()), id);
                }
                s.base.families.insert(key(&name, rtl), list);
                ctx.set_fonts(s.base.clone());
            }
        }
        ctx.request_repaint();
    }
}

fn load(fonts: &mut Collection, cache: &mut SourceCache, name: &str) -> Option<FontData> {
    let family = fonts.family_by_name(name)?;
    let font = regular(&family)?;
    let (blob, _) = font.load(Some(cache))?.into_raw_parts();
    Some(FontData::from_blob(blob, font.index()))
}

/// The upright font of normal weight, or what comes closest.
fn regular(f: &FamilyInfo) -> Option<&fontique::FontInfo> {
    f.fonts().iter().min_by_key(|f| (f.style() != FontStyle::Normal, (f.weight().value() - 400.0).abs() as u32))
}

fn list(fonts: &mut Collection, cache: &mut SourceCache) -> Lists {
    let names: Vec<String> = fonts.family_names().filter(|n| !n.starts_with(['@', '.'])).map(Into::into).collect();
    let mut l = Lists::default();
    for n in names {
        let Some(d) = load(fonts, cache, &n) else { continue };
        if mono(&d) { l.mono.push(n.clone()) }
        if persian(&d) { l.rtl.push(n) }
        // The files are not needed again.
        cache.prune(0, false);
    }
    for l in [&mut l.mono, &mut l.rtl] { l.sort_by_key(|n| n.to_lowercase()); l.dedup() }
    l
}

fn mono(d: &FontData) -> bool {
    let Ok(f) = FontRef::from_index((*d.font).as_ref(), d.index) else { return false };
    let (map, m) = (f.charmap(), f.glyph_metrics(Size::unscaled(), LocationRef::default()));
    let width = |c| map.map(c).and_then(|g| m.advance_width(g));
    // Symbol fonts say that they are monospaced as well, but have no letters.
    let Some(w) = width('M') else { return false };
    w > 0.0 && ['i', 'W', '.', '0', 'g'].iter().all(|c| width(*c) == Some(w)) && f.post().is_ok()
}

fn persian(d: &FontData) -> bool {
    FontRef::from_index((*d.font).as_ref(), d.index).is_ok_and(|f| { let map = f.charmap(); ['پ', 'چ', 'ژ', 'گ', 'ک', 'ی', 'س'].iter().all(|c| map.map(*c).is_some()) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_persian_letters_fill_their_cells() {
        let ctx = Context::default();
        set_base(&ctx, FontDefinitions::default());
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let font = |f| egui::FontId::new(14.0, f);
            ui.ctx().fonts_mut(|f| {
                let cell = f.glyph_width(&font(FontFamily::Monospace), 'M');
                let mut cells = |s: &str, family| f.layout_no_wrap(s.into(), font(family), egui::Color32::RED).size().x / cell;
                assert!((cells(&"M".repeat(200), FontFamily::Monospace) - 200.0).abs() < 0.1);
                // Joined letters, the pair of lam and alef, a joiner, and marks.
                for (s, n) in [("سلام", 4.0), ("لا", 2.0), ("می\u{200c}شود", 5.0), ("مُحَمَّد", 4.0), ("پچژگ۱۲۳؟،", 9.0)] { assert!((cells(s, key("", true)) - n).abs() < 0.05, "{s}") }
            });
        });
        out.textures_delta.clear();
    }
}
