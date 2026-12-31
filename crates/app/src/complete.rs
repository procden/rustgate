//! Completes a typed folder with Tab, the way shells do.

use std::path::MAIN_SEPARATOR;

/// How paths are written on one side.
#[derive(Clone, Copy)]
pub struct Style { pub local: bool }

impl Style {
    fn is_end(self, c: char) -> bool { c == '/' || self.local && cfg!(windows) && c == '\\' }
    fn end(self) -> char { if self.local { MAIN_SEPARATOR } else { '/' } }
    /// Windows does not tell apart small and capital letters.
    fn loose(self) -> bool { self.local && cfg!(windows) }

    /// Splits what is typed after the last separator: the folder, and the beginning of a name in it.
    pub fn split(self, typed: &str) -> (&str, &str) { typed.split_at(typed.rfind(|c| self.is_end(c)).map_or(0, |i| i + 1)) }

    fn is_root(self, p: &str) -> bool { p.starts_with('/') || self.loose() && (p.starts_with('\\') || p.as_bytes().get(1) == Some(&b':')) }

    /// The full path of what is typed. `~` is the home folder, and other paths start in the folder on screen.
    pub fn full(self, typed: &str, here: &str, home: &str) -> String {
        let typed = typed.trim_start();
        // An empty path on Windows means all drives.
        if typed.is_empty() && self.loose() { return String::new() }
        let rest = typed.strip_prefix('~').filter(|r| r.is_empty() || r.starts_with(|c| self.is_end(c)));
        let path = if let Some(r) = rest { format!("{home}{r}") } else if self.is_root(typed) { typed.to_owned() } else { format!("{here}{}{typed}", self.end()) };
        // "D:" alone would mean the current folder of that drive.
        let drive = if self.loose() && path.as_bytes().get(1) == Some(&b':') { &path[..2] } else { "" };
        let share = self.loose() && path.starts_with("\\\\");
        let mut parts: Vec<&str> = vec![];
        for p in path[drive.len()..].split(|c| self.is_end(c)) {
            match p { "" | "." => {} ".." => { parts.pop(); } p => parts.push(p) }
        }
        let end = self.end().to_string();
        if share { return format!("\\\\{}", parts.join(&end)) }
        format!("{drive}{end}{}", parts.join(&end))
    }
}

/// The state of one path field.
#[derive(Default)]
pub struct Complete {
    /// Folder that `names` are in.
    dir: Option<String>,
    names: Vec<String>,
    /// Tab was pressed and the answer is on its way.
    waiting: bool,
    /// Several names fit, or none.
    pub choices: Option<Vec<String>>,
    /// The choice that was reached with Tab.
    pub at: Option<usize>,
    /// What stood in the field when the choices came up.
    base: String,
}

impl Complete {
    /// Tab was pressed. Returns the folder to list, if it is not known yet.
    pub fn tab(&mut self, s: Style, typed: &mut String, here: &str, home: &str, back: bool) -> Option<String> {
        if let Some(n) = self.choices.as_ref().map(Vec::len).filter(|n| *n > 0) {
            self.pick(s, typed, match self.at { None if back => n - 1, None => 0, Some(i) => (i + if back { n - 1 } else { 1 }) % n });
            return None;
        }
        if typed.trim() == "~" { typed.push(s.end()) }
        let dir = s.full(s.split(typed).0, here, home);
        self.waiting = true;
        if self.dir.as_ref() == Some(&dir) { self.apply(s, typed); return None }
        Some(dir)
    }

    /// The folders in `dir` are known.
    pub fn listed(&mut self, s: Style, typed: &mut String, here: &str, home: &str, dir: String, names: Vec<String>) {
        // The user may have typed on.
        let wanted = s.full(s.split(typed).0, here, home) == dir;
        (self.dir, self.names) = (Some(dir), names);
        if wanted && self.waiting { self.apply(s, typed) } else { self.waiting = false }
    }

    fn apply(&mut self, s: Style, typed: &mut String) {
        self.waiting = false;
        let (dir, part) = s.split(typed);
        let (dir, part) = (dir.to_owned(), part.to_owned());
        let fits = |loose: bool| -> Vec<String> {
            let same = |a: char, b: char| a == b || loose && a.to_lowercase().eq(b.to_lowercase());
            self.names.iter().filter(|n| (part.starts_with('.') || !n.starts_with('.')) && part.chars().count() <= n.chars().count() && part.chars().zip(n.chars()).all(|(a, b)| same(a, b))).cloned().collect()
        };
        let mut v = fits(s.loose());
        // Helps out if only the case is wrong.
        if v.is_empty() { v = fits(true) }
        v.sort_by_key(|n| n.to_lowercase());
        match &v[..] {
            [] => self.choices = Some(vec![]),
            [one] => *typed = with_end(s, format!("{dir}{one}")),
            [first, rest @ ..] => {
                let n = rest.iter().fold(first.chars().count(), |n, r| first.chars().zip(r.chars()).take(n).take_while(|(a, b)| a == b).count());
                if n >= part.chars().count() { *typed = dir + &first.chars().take(n).collect::<String>() }
                (self.base, self.choices, self.at) = (typed.clone(), Some(v), None);
            }
        }
    }

    /// Fills in one of the choices.
    pub fn pick(&mut self, s: Style, typed: &mut String, i: usize) {
        let Some(name) = self.choices.as_ref().and_then(|c| c.get(i)) else { return };
        *typed = with_end(s, format!("{}{name}", s.split(&self.base).0));
        self.at = Some(i);
    }

    /// Whether the path field waits for an answer.
    pub fn is_waiting(&self) -> bool { self.waiting }

    pub fn close(&mut self) { (self.choices, self.at) = (None, None) }

    /// Forgets the folder too, as it may have changed since.
    pub fn reset(&mut self) { *self = Self::default() }
}

/// Drives already end with a separator.
fn with_end(s: Style, p: String) -> String { if p.ends_with(|c| s.is_end(c)) { p } else { p + &s.end().to_string() } }

#[cfg(test)]
mod tests {
    use super::*;

    const R: Style = Style { local: false };

    #[test]
    fn typed_paths_become_full_ones() {
        let f = |t: &str| R.full(t, "/var/www", "/home/me");
        assert_eq!((f("/etc/"), f("html"), f("../log/"), f("~"), f("~/a//b/./"), f("")), ("/etc".into(), "/var/www/html".into(), "/var/log".into(), "/home/me".into(), "/home/me/a/b".into(), "/var/www".into()));
        assert_eq!((f("/"), f("/../.."), f("~x"), f("a\\b")), ("/".into(), "/".into(), "/var/www/~x".into(), "/var/www/a\\b".into()));
    }

    #[test]
    fn tab_completes_like_a_shell() {
        let names = || ["local", "lib", "log", "Mail", ".hidden", "www"].map(String::from).to_vec();
        let (mut c, mut t) = (Complete::default(), String::from("/var/w"));
        // The folder has to be read first.
        assert_eq!(c.tab(R, &mut t, "/", "/root", false).as_deref(), Some("/var"));
        c.listed(R, &mut t, "/", "/root", "/var".into(), names());
        assert_eq!((t.as_str(), c.choices.is_none()), ("/var/www/", true));
        // Now it is known. Several fit, so the common part is filled in and they are shown.
        t = "/var/lo".into();
        assert_eq!(c.tab(R, &mut t, "/", "/root", false), None);
        assert_eq!((t.as_str(), c.choices.clone().unwrap()), ("/var/lo", vec!["local".into(), "log".into()]));
        c.tab(R, &mut t, "/", "/root", false);
        assert_eq!(t, "/var/local/");
        c.tab(R, &mut t, "/", "/root", false);
        assert_eq!(t, "/var/log/");
        c.tab(R, &mut t, "/", "/root", true);
        assert_eq!(t, "/var/local/");
        c.close();
        // Wrong case, hidden folders, and nothing at all.
        for (typed, want, choices) in [("/var/mai", "/var/Mail/", None), ("/var/.h", "/var/.hidden/", None), ("/var/zz", "/var/zz", Some(0))] {
            t = typed.into();
            c.tab(R, &mut t, "/", "/root", false);
            assert_eq!((t.as_str(), c.choices.as_ref().map(Vec::len)), (want, choices));
            c.close();
        }
        // Without a separator it is about the folder on screen.
        t = "li".into();
        assert_eq!(c.tab(R, &mut t, "/var", "/root", false), None);
        assert_eq!(t, "lib/");
        // An answer that comes too late changes nothing.
        t = "/etc/a".into();
        assert_eq!(c.tab(R, &mut t, "/var", "/root", false).as_deref(), Some("/etc"));
        t = "/usr/a".into();
        c.listed(R, &mut t, "/var", "/root", "/etc".into(), vec!["apt".into()]);
        assert_eq!(t, "/usr/a");
        t = "~".into();
        assert_eq!(c.tab(R, &mut t, "/var", "/root", false).as_deref(), Some("/root"));
        assert_eq!(t, "~/");
    }
}
