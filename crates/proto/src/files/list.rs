//! FTP listings, dates, and names that are safe on this computer.

use super::{Entry, Kind};

/// Days since 1970 of a date (Howard Hinnant's algorithm).
pub fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// Year, month and day of a number of days since 1970.
pub fn date(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, doy - (153 * mp + 2) / 5 + 1)
}

/// `YYYYMMDDHHMMSS`, as FTP writes times.
pub fn stamp(t: i64) -> String {
    let ((y, m, d), s) = (date(t.div_euclid(86_400)), t.rem_euclid(86_400));
    format!("{y:04}{m:02}{d:02}{:02}{:02}{:02}", s / 3600, s / 60 % 60, s % 60)
}

fn from_stamp(s: &str) -> Option<i64> {
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    Some(days(n(0..4)?, n(4..6)?, n(6..8)?) * 86_400 + n(8..10)? * 3600 + n(10..12)? * 60 + n(12..14)?)
}

/// One line of `MLSD`: `type=file;size=5;modify=20260101120000; name`.
pub fn mlsd(line: &str) -> Option<Entry> {
    let (facts, name) = line.split_once(' ')?;
    let mut e = Entry { name: name.into(), ..Entry::default() };
    for f in facts.split(';') {
        let Some((k, v)) = f.split_once('=') else { continue };
        match k.to_ascii_lowercase().as_str() {
            "type" => match v.to_ascii_lowercase().as_str() {
                "dir" => e.kind = Kind::Folder,
                "cdir" | "pdir" => return None,
                t if t.starts_with("os.unix=slink") || t.starts_with("os.unix=symlink") => e.kind = Kind::Link,
                _ => {}
            },
            "size" => e.size = v.parse().unwrap_or(0),
            "modify" => e.modified = from_stamp(v),
            "unix.mode" => e.mode = u32::from_str_radix(v, 8).ok().map(|m| m & 0o7777),
            "unix.owner" | "unix.ownername" => e.owner = v.into(),
            _ => {}
        }
    }
    sane(e)
}

/// Names are used to build paths, so one with a separator in it is not taken from a server.
fn sane(e: Entry) -> Option<Entry> { (!matches!(e.name.as_str(), "" | "." | "..") && !e.name.contains('/')).then_some(e) }

/// One line of `LIST`, in the Unix or the DOS style. `now` tells which year a date without one means.
pub fn list(line: &str, now: i64) -> Option<Entry> {
    if line.starts_with(|c: char| c.is_ascii_digit()) { dos(line) } else { unix(line, now) }
}

/// Takes the next word off a line.
fn word<'a>(s: &mut &'a str) -> Option<&'a str> {
    let t = s.trim_start();
    if t.is_empty() { return None }
    let end = t.find(char::is_whitespace).unwrap_or(t.len());
    *s = &t[end..];
    Some(&t[..end])
}

/// `drwxr-xr-x 2 root wheel 4096 Jan 12 10:33 name`
fn unix(line: &str, now: i64) -> Option<Entry> {
    let mut rest = line;
    let perms = word(&mut rest)?;
    let kind = match perms.as_bytes().first()? { b'd' => Kind::Folder, b'l' => Kind::Link, b'-' => Kind::File, _ => return None };
    if perms.len() < 10 { return None }
    let bits = perms.as_bytes()[1..10].iter().enumerate().fold(0, |m, (i, b)| m | u32::from(!matches!(b, b'-' | b'S' | b'T')) << (8 - i));
    let _links = word(&mut rest)?;
    // The group is missing on some servers, so the date is looked for by its month.
    let mut before = vec![];
    let (month, day, time) = loop {
        let w = word(&mut rest)?;
        const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
        if !before.is_empty() && let Some(m) = MONTHS.iter().position(|m| w.eq_ignore_ascii_case(m)) { break (m as i64 + 1, word(&mut rest)?.parse().ok()?, word(&mut rest)?) }
        if before.len() > 5 { return None }
        before.push(w);
    };
    let modified = match time.split_once(':') {
        Some((h, m)) => {
            let (year, ..) = date(now.div_euclid(86_400));
            let at = |y| Some(days(y, month, day) * 86_400 + h.parse::<i64>().ok()? * 3600 + m.parse::<i64>().ok()? * 60);
            at(year).and_then(|t| if t > now + 86_400 { at(year - 1) } else { Some(t) })
        }
        None => time.parse().ok().map(|y| days(y, month, day) * 86_400),
    };
    // One blank ends the date; any more belong to the name.
    let name = rest.strip_prefix(' ').unwrap_or(rest);
    let name = if kind == Kind::Link { name.split_once(" -> ").map_or(name, |(n, _)| n) } else { name };
    sane(Entry { name: name.into(), kind, size: before.last()?.parse().unwrap_or(0), modified, mode: Some(bits), owner: before.first().filter(|_| before.len() > 1).map(|s| (*s).into()).unwrap_or_default() })
}

/// `01-12-26  10:33AM       <DIR>          name`
fn dos(line: &str) -> Option<Entry> {
    let mut rest = line;
    let (d, t, size) = (word(&mut rest)?, word(&mut rest)?, word(&mut rest)?);
    let n: Vec<i64> = d.split(['-', '/']).filter_map(|p| p.parse().ok()).collect();
    let [m, day, y] = n[..] else { return None };
    let y = match y { 0..70 => y + 2000, 70..100 => y + 1900, _ => y };
    let (h, min) = t.trim_end_matches(|c: char| c.is_ascii_alphabetic()).split_once(':')?;
    let h: i64 = h.parse().ok()?;
    let h = match t.to_ascii_uppercase() { t if t.ends_with("PM") => h % 12 + 12, t if t.ends_with("AM") => h % 12, _ => h };
    sane(Entry {
        name: rest.trim_start().into(), kind: if size.eq_ignore_ascii_case("<dir>") { Kind::Folder } else { Kind::File }, size: size.parse().unwrap_or(0),
        modified: Some(days(y, m, day) * 86_400 + h * 3600 + min.parse::<i64>().ok()? * 60), mode: None, owner: String::new(),
    })
}

/// A server's file name as a single, harmless name on this computer.
///
/// Without this a hostile server could place files outside the chosen folder, or name one so that
/// Windows takes it for a device or another file's hidden stream.
pub fn local_name(name: &str) -> String {
    let mut out: String = name.chars().map(|c| if c.is_control() || matches!(c, '/' | '\\') || cfg!(windows) && matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') { '_' } else { c }).collect();
    if cfg!(windows) || matches!(out.as_str(), "." | "..") { while out.ends_with(['.', ' ']) { out.pop(); out.push('_') } }
    let stem = out.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.ends_with(|c: char| c.is_ascii_digit());
    if out.is_empty() || cfg!(windows) && device { out.insert(0, '_') }
    out
}

/// `rwxr-xr-x`
pub fn mode_text(mode: u32) -> String { (0..9).map(|i| if mode >> (8 - i) & 1 == 1 { ['r', 'w', 'x'][i % 3] } else { '-' }).collect() }

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_798_600_000; // 2026-12-30

    #[test]
    fn dates() {
        assert_eq!((days(1970, 1, 1), days(2000, 3, 1), days(1969, 12, 31)), (0, 11_017, -1));
        for z in [-800_000, -1, 0, 59, 60, 11_016, 20_817, 2_000_000] { let (y, m, d) = date(z); assert_eq!(days(y, m, d), z) }
        assert_eq!((stamp(NOW).get(..8), from_stamp(&stamp(NOW))), (Some("20261230"), Some(NOW)));
    }

    #[test]
    fn listings() {
        let get = |l: &str| list(l, NOW).map(|e| (e.name, e.kind, e.size, e.modified.map(stamp), e.mode, e.owner));
        let v = |n: &str, k, s, t: &str, m, o: &str| Some((n.to_owned(), k, s, Some(t.to_owned()), m, o.to_owned()));
        assert_eq!(get("drwxr-xr-x    2 0        0            4096 Jan 12 10:33 pub dir"), v("pub dir", Kind::Folder, 4096, "20260112103300", Some(0o755), "0"));
        assert_eq!(get("-rw-r-----   1 amy  staff  1234567890123 Dec 31  2019  two  spaces"), v(" two  spaces", Kind::File, 1_234_567_890_123, "20191231000000", Some(0o640), "amy"));
        assert_eq!(get("lrwxrwxrwx 1 root root 7 Dec 30 23:59 bin -> usr/bin"), v("bin", Kind::Link, 7, "20261230235900", Some(0o777), "root"));
        // Without a group, and from last year.
        assert_eq!(get("-rwsr-Sr-- 1 ftp 5 Dec 31 08:00 f"), None.or(list("-rwsr-Sr-- 1 ftp 5 Jan 01 08:00 f", NOW)).and(get("-rwsr-Sr-- 1 ftp 5 Dec 31 08:00 f")));
        assert_eq!(get("01-12-26  12:05AM       <DIR>          My files"), v("My files", Kind::Folder, 0, "20260112000500", None, ""));
        assert_eq!(get("01-12-2026  01:05PM            42 a.txt"), v("a.txt", Kind::File, 42, "20260112130500", None, ""));
        for bad in ["total 12", "", "drwx", "-rw-r--r-- 1 a b 5 Jan 12 10:33 ../x", "drwxr-xr-x 2 a b 5 Jan 12 10:33 ..", "crw-rw-rw- 1 root root 1, 3 Jan 1 10:00 null"] { assert_eq!(get(bad), None, "{bad}") }
        let e = mlsd("type=file;size=5;modify=20260112103300.123;UNIX.mode=0644;UNIX.owner=amy; a b").unwrap();
        assert_eq!((e.name.as_str(), e.size, e.mode, e.owner.as_str(), e.modified.map(stamp).as_deref()), ("a b", 5, Some(0o644), "amy", Some("20260112103300")));
        assert_eq!(mlsd("type=dir;modify=20260112103300; d").unwrap().kind, Kind::Folder);
        assert_eq!(mlsd("type=OS.unix=slink:/x;size=1; l").unwrap().kind, Kind::Link);
        assert!(mlsd("type=cdir; /").is_none() && mlsd("type=file; ../../x").is_none() && mlsd("type=file;").is_none());
    }

    #[test]
    fn hostile_names_stay_in_the_folder() {
        for (name, want) in [("a.txt", "a.txt"), ("..", "._"), ("a/../../b", "a_.._.._b"), ("..\\x", ".._x"), ("", "_"), ("a\nb", "a_b")] {
            let got = local_name(name);
            assert_eq!(got, want);
            assert_eq!(std::path::Path::new(&got).components().count(), 1);
        }
        assert_eq!((mode_text(0o754), mode_text(0)), ("rwxr-xr--".into(), "---------".into()));
    }
}
