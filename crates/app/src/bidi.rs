//! Right-to-left text in a terminal.
//!
//! Servers send letters in the order they are read, and a terminal puts each into the next cell.
//! For Persian, Arabic and Hebrew the cells of a row therefore have to be shown in another order.
//! That order depends on the whole line, also where it was wrapped into several rows.

use std::ops::Range;

use unicode_bidi::{BidiClass, BidiInfo, Level, bidi_class};

/// Where the cells of a row are shown.
pub struct Order {
    /// The cell shown in each column.
    pub cell: Vec<usize>,
    /// The column of each cell.
    pub column: Vec<usize>,
    /// Whether a cell is part of right-to-left text.
    pub rtl: Vec<bool>,
    /// The columns of each piece of text, and whether it runs from right to left as a whole.
    pieces: Vec<(Range<usize>, bool)>,
    /// Nothing else is in the row.
    alone: bool,
}

impl Order {
    /// The cell that somebody means who points at `x`, counted in columns, and whether it is the end of that cell.
    ///
    /// The outer edges of a text are its beginning and its end. So whoever marks all of a line, from
    /// whichever side, gets all of it, although letters in the middle go in both directions.
    pub fn pointed(&self, x: f32) -> (usize, bool) {
        let column = (x.max(0.0) as usize).min(self.cell.len() - 1);
        let right = x - column as f32 >= 0.5;
        for (p, rtl) in &self.pieces {
            let before = column < p.start && self.alone || x < 0.0 && p.start == 0 || column == p.start && !right;
            let behind = column >= p.end && self.alone || column + 1 == p.end && right;
            if before && *rtl || behind && !*rtl && column < p.end { return (p.end - 1, true) }
            if behind && *rtl || before && !*rtl && column >= p.start { return (p.start, false) }
        }
        (self.cell[column], right != self.rtl[self.cell[column]])
    }
}

/// What is written in a cell. Marks have no cell of their own; some of them change the direction.
#[derive(Clone)]
pub struct Cell { pub ch: char, pub marks: Vec<char> }

/// What the next line has to know about the one before.
#[derive(Clone, Copy)]
pub struct Before { indent: usize, end: usize }

/// Letters, digits and signs of scripts that are read from right to left.
pub fn is_rtl(c: char) -> bool { matches!(c as u32, 0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFC | 0x1_0800..=0x1_0FFF | 0x1_E800..=0x1_EFFF) }

/// Marks that only steer the direction, and are never drawn.
pub fn is_control(c: char) -> bool { matches!(c, '\u{61C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}') }

/// Characters that separate columns of a table. What is on either side stays there.
fn is_border(c: char) -> bool { matches!(c, '|' | '\t' | '\u{2500}'..='\u{259F}') }

fn strong(c: char) -> Option<bool> { match bidi_class(c) { BidiClass::L => Some(false), BidiClass::R | BidiClass::AL => Some(true), _ => None } }

/// The order of each row of a line that was wrapped every `cols` cells. Without right-to-left text there is none.
///
/// `before` is what this function returned for the line above. Programs that wrap text themselves send
/// a paragraph as several lines, and one that happens to begin with an English word still belongs to it.
/// `align` puts lines that run from right to left at the right edge.
pub fn line(cells: &[Cell], cols: usize, before: Option<Before>, align: bool) -> (Vec<Order>, Option<Before>) {
    if !cells.iter().any(|c| is_rtl(c.ch)) { return (vec![], None) }
    let rows = cells.len().div_ceil(cols);
    // Lists and tables are aligned with several blanks, so each piece between them is ordered on its own.
    let blank = |i: usize| cells[i].ch == ' ';
    let gap = |i: usize| is_border(cells[i].ch) || blank(i) && (i + 1 == cells.len() || i == 0 || [i - 1, i + 1].iter().any(|n| blank(*n) || is_border(cells[*n].ch)));
    let mut pieces: Vec<Range<usize>> = vec![];
    let mut i = 0;
    while i < cells.len() {
        if gap(i) { i += 1; continue }
        let end = (i..cells.len()).find(|n| gap(*n)).unwrap_or(cells.len());
        pieces.push(i..end);
        i = end;
    }
    // Nothing but one piece of text, as opposed to a table.
    let alone = pieces.len() == 1 && !cells.iter().any(|c| is_border(c.ch));
    let mut out: Vec<Order> = (0..rows).map(|_| Order { cell: (0..cols).collect(), column: (0..cols).collect(), rtl: vec![false; cols], pieces: vec![], alone }).collect();
    let mut next = None;
    for p in pieces {
        let text = &cells[p.clone()];
        if !text.iter().any(|c| is_rtl(c.ch)) { continue }
        let goes_on = alone && before.is_some_and(|b| b.indent == p.start && b.end >= 40);
        let rtl = runs_from_right(text, goes_on);
        if alone && rtl { next = Some(Before { indent: p.start, end: p.end }) }
        // The last row of a wrapped paragraph ends below the beginning of the others.
        let whole = alone && rtl && (align || rows > 1);
        piece(cells, if whole { 0..cells.len() } else { p }, cols, rtl, &mut out);
    }
    for o in &mut out { for (column, cell) in o.cell.iter().enumerate() { o.column[*cell] = column } }
    (out, next)
}

/// A line of text outside of a terminal, in parts to be drawn one after the other from left to right.
///
/// The interface library joins Persian letters, but knows nothing about the order of words. `None` if that is not needed.
pub fn parts(text: &str) -> Option<Vec<String>> {
    if !text.chars().any(is_rtl) { return None }
    let mut cells: Vec<Cell> = vec![];
    for ch in text.chars() {
        match cells.last_mut() {
            // Joiners, vowels and marks belong to the letter before.
            Some(c) if is_control(ch) || matches!(ch, '\u{200B}'..='\u{200D}') || bidi_class(ch) == BidiClass::NSM => c.marks.push(ch),
            _ => cells.push(Cell { ch: if ch.is_control() { ' ' } else { ch }, marks: vec![] }),
        }
    }
    // The ending of a file's name stays at its end.
    let ending = text.rsplit_once('.').is_some_and(|(_, e)| (1..=5).contains(&e.len()) && e.chars().all(|c| c.is_ascii_alphanumeric()));
    let n = cells.len();
    let mut rows = [Order { cell: (0..n).collect(), column: vec![], rtl: vec![false; n], pieces: vec![], alone: true }];
    piece(&cells, 0..n, n, !ending && runs_from_right(&cells, false), &mut rows);
    let [order] = rows;
    let write = |out: &mut String, i: usize| { let c = &cells[i]; out.push(if order.rtl[i] { mirrored(c.ch) } else { c.ch }); out.extend(c.marks.iter().filter(|m| !is_control(**m))) };
    let mut out: Vec<String> = vec![];
    let (mut column, mut plain) = (0, false);
    while column < cells.len() {
        let start = column;
        let word = |i: usize| order.rtl[i] && is_rtl(cells[i].ch);
        while column < cells.len() && word(order.cell[column]) { column += 1 }
        if column > start {
            let mut s = String::new();
            for i in order.cell[column - 1]..=order.cell[start] { write(&mut s, i) }
            out.push(s);
            plain = false;
            continue;
        }
        let i = order.cell[column];
        // Persian digits stand alone, as they would be turned around otherwise.
        let digit = is_rtl(cells[i].ch);
        if !plain || digit { out.push(String::new()) }
        write(out.last_mut()?, i);
        plain = !digit;
        column += 1;
    }
    Some(out)
}

/// Whether a line of text runs from right to left as a whole.
pub fn is_from_right(line: &str) -> bool {
    let cells: Vec<Cell> = line.trim_start().chars().map(|ch| Cell { ch, marks: vec![] }).collect();
    cells.iter().any(|c| is_rtl(c.ch)) && runs_from_right(&cells, false)
}

/// The pieces of a row in a text field from left to right: which letters of the row they are, and whether they run from right to left.
///
/// The direction depends on the whole line. Letters that are joined stay together, all others stand alone or follow each other.
pub fn visual(line: &str, row: &str) -> Vec<(Range<usize>, bool)> {
    let cells = |s: &str| {
        let (mut cells, mut at): (Vec<Cell>, Vec<usize>) = (vec![], vec![]);
        for (i, ch) in s.chars().enumerate() {
            match cells.last_mut() {
                Some(c) if is_control(ch) || matches!(ch, '\u{200B}'..='\u{200D}') || bidi_class(ch) == BidiClass::NSM => c.marks.push(ch),
                _ => { at.push(i); cells.push(Cell { ch: if ch.is_control() { ' ' } else { ch }, marks: vec![] }) }
            }
        }
        at.push(s.chars().count());
        (cells, at)
    };
    let (text, at) = cells(row);
    let n = text.len();
    if n == 0 { return vec![] }
    let mut rows = [Order { cell: (0..n).collect(), column: vec![], rtl: vec![false; n], pieces: vec![], alone: true }];
    piece(&text, 0..n, n, is_from_right(line), &mut rows);
    let [order] = rows;
    // The last cell of the piece before, and whether more can join it.
    let mut out: Vec<(Range<usize>, bool)> = vec![];
    let mut open: Option<(usize, bool)> = None;
    for i in order.cell {
        let (rtl, letter) = (order.rtl[i], is_rtl(text[i].ch));
        let joins = rtl == letter;
        match (open, out.last_mut()) {
            (Some((last, true)), Some(p)) if joins && rtl && i + 1 == last => p.0.start = at[i],
            (Some((last, false)), Some(p)) if joins && !rtl && i == last + 1 => p.0.end = at[i + 1],
            _ => out.push((at[i]..at[i + 1], rtl)),
        }
        open = joins.then_some((i, rtl));
    }
    out
}

/// Whether a piece of text runs from right to left as a whole.
fn runs_from_right(text: &[Cell], goes_on: bool) -> bool {
    let first = text[0].ch;
    // Behind the sign of a prompt the typed text begins.
    if text.len() > 1 && text[1].ch == ' ' && matches!(first, '$' | '#' | '%' | '>' | '❯' | '›' | '➜' | '»') { return false }
    // `ls` puts names with blanks in quotes.
    if first == '\'' && text[text.len() - 1].ch == '\'' && text.len() > 1 { return false }
    // Steered by the text itself.
    match text[0].marks.iter().find(|m| is_control(**m)) { Some('\u{200E}' | '\u{202A}' | '\u{202D}' | '\u{2066}') => return false, Some('\u{200F}' | '\u{61C}' | '\u{202B}' | '\u{202E}' | '\u{2067}') => return true, _ => {} }
    let count = |rtl| text.iter().filter(|c| strong(c.ch) == Some(rtl)).count();
    let (right, left) = (count(true), count(false));
    // Names of files and the like keep their ending on the right.
    if !text.iter().any(|c| c.ch == ' ') { return left == 0 && !matches!(first, '/' | '~' | '.' | '-') }
    if text.iter().find_map(|c| strong(c.ch)) != Some(false) { return true }
    // A sentence may begin with a foreign word. Commands, code and prompts have signs that sentences do not have.
    let sentence = !text.iter().any(|c| matches!(c.ch, '"' | '\'' | '`' | '=' | '$' | '{' | '}' | ';' | '&' | '<' | '>' | '\\' | '@' | '~'));
    let word = text.iter().take_while(|c| c.ch != ' ').all(|c| c.ch.is_alphanumeric() || matches!(c.ch, '.' | ',' | '-' | '(' | ')' | '+'));
    let ends = text.iter().rev().find(|c| c.ch != ' ').is_some_and(|c| matches!(c.ch, '.' | '،' | '؛' | '؟' | '!' | ':'));
    sentence && word && right > left && (goes_on || ends)
}

/// Paths and addresses with letters of both directions, and in sentences also the names of files.
fn names(text: &[Cell], sentence: bool) -> Vec<Range<usize>> {
    let mut out = vec![];
    let mut start = 0;
    for word in text.split(|c| c.ch == ' ') {
        let after = start + word.len() + 1;
        // Brackets and quotes around it, and the end of a sentence, are not part of it.
        let around = |c: char| matches!(c, '(' | ')' | '[' | ']' | '"' | '\'' | '`' | '«' | '»' | '<' | '>' | ',' | ';' | ':' | '!' | '?' | '،' | '؛' | '؟');
        let head = word.iter().take_while(|c| around(c.ch)).count();
        let tail = word.iter().rev().take_while(|c| around(c.ch) || c.ch == '.').count();
        if head + tail < word.len() {
            let name = &word[head..word.len() - tail];
            let has = |f: &dyn Fn(char) -> bool| name.iter().any(|c| f(c.ch));
            let path = matches!(name[0].ch, '/' | '~' | '.') && has(&|c| c == '/');
            if has(&is_rtl) && (path || has(&|c| strong(c) == Some(false)) && has(&|c| matches!(c, '/' | '\\') || sentence && matches!(c, '.' | '@' | '_'))) { out.push(start + head..start + word.len() - tail) }
        }
        start = after;
    }
    out
}

fn piece(cells: &[Cell], p: Range<usize>, cols: usize, rtl: bool, out: &mut [Order]) {
    let mut text = String::new();
    // Where the letter of each cell is in the text.
    let mut at = Vec::with_capacity(p.len());
    let names = names(&cells[p.clone()], rtl);
    for (i, c) in cells[p.clone()].iter().enumerate() {
        let name = names.iter().find(|n| n.contains(&i));
        // A name is kept apart from the sentence around it, and its parts follow each other from left to right.
        if name.is_some_and(|n| n.start == i) { text.push('\u{2066}') }
        let part = name.is_some() && matches!(c.ch, '/' | '\\' | '.' | ':' | '@');
        if part { text.push('\u{200E}') }
        at.push(text.len());
        // Nothing here may end the paragraph.
        text.push(if bidi_class(c.ch) == BidiClass::B || c.ch.is_control() { ' ' } else { c.ch });
        text.extend(c.marks.iter().filter(|m| bidi_class(**m) != BidiClass::B));
        if part { text.push('\u{200E}') }
        if name.is_some_and(|n| n.end == i + 1) { text.push('\u{2069}') }
    }
    let info = BidiInfo::new(&text, Some(if rtl { Level::rtl() } else { Level::ltr() }));
    let Some(para) = info.paragraphs.first() else { return };
    let mut start = p.start;
    while start < p.end {
        let row = start / cols;
        let end = p.end.min((row + 1) * cols);
        let bytes = at[start - p.start]..at.get(end - p.start).copied().unwrap_or(text.len());
        let levels = info.reordered_levels(para, bytes);
        let levels: Vec<Level> = (start..end).map(|i| levels[at[i - p.start]]).collect();
        for (n, i) in BidiInfo::reorder_visual(&levels).into_iter().enumerate() {
            let (column, cell) = (start - row * cols + n, start - row * cols + i);
            out[row].cell[column] = cell;
            out[row].rtl[cell] = levels[i].is_rtl();
        }
        out[row].pieces.push((start - row * cols..end - row * cols, rtl));
        start = end;
    }
}

/// The mirrored form of brackets, for places where they are drawn alone.
pub fn mirrored(c: char) -> char {
    match c { '(' => ')', ')' => '(', '[' => ']', ']' => '[', '{' => '}', '}' => '{', '<' => '>', '>' => '<', '«' => '»', '»' => '«', '‹' => '›', '›' => '‹', '≤' => '≥', '≥' => '≤', c => c }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cells(s: &str) -> Vec<Cell> {
        let mut out: Vec<Cell> = vec![];
        for c in s.chars() { if is_control(c) || c == '\u{200C}' { out.last_mut().unwrap().marks.push(c) } else { out.push(Cell { ch: c, marks: vec![] }) } }
        out
    }

    fn rows(s: &str, cols: usize, before: Option<Before>, align: bool) -> (Vec<String>, Option<Before>) {
        let mut row = cells(s);
        row.resize(row.len().div_ceil(cols) * cols, Cell { ch: ' ', marks: vec![] });
        let (o, next) = line(&row, cols, before, align);
        let out = row.chunks(cols).enumerate().map(|(n, r)| match o.get(n) {
            None => r.iter().map(|c| c.ch).collect(),
            Some(o) => { assert!((0..cols).all(|i| o.cell[o.column[i]] == i)); o.cell.iter().map(|i| r[*i].ch).collect() }
        }).collect();
        (out, next)
    }

    fn shown(s: &str) -> String { rows(s, 60, None, false).0[0].trim_end().into() }

    #[test]
    fn pieces_of_a_text_field() {
        let v = |s: &str| visual(s, s).into_iter().map(|(r, rtl)| (s.chars().skip(r.start).take(r.len()).collect::<String>(), rtl)).collect::<Vec<_>>();
        let p = |s: &str, rtl| (s.to_owned(), rtl);
        assert_eq!(v("echo سلام دنیا ok"), [p("echo ", false), p("دنیا", true), p(" ", true), p("سلام", true), p(" ok", false)]);
        assert_eq!(v("می\u{200c}شود"), [p("می\u{200c}شود", true)]);
        // A Persian sentence begins at the right.
        assert_eq!(v("فایل config را ببین").first(), Some(&p("ببین", true)));
        assert_eq!(v(""), []);
    }

    #[test]
    fn rows_are_put_in_reading_order() {
        assert_eq!(shown("plain (text)"), "plain (text)");
        // Letters of a word go right to left, the prompt before them stays.
        assert_eq!(shown("$ echo سلام"), "$ echo مالس");
        assert_eq!(shown("❯ سلام دنیا"), "❯ ایند مالس");
        assert_eq!(shown("a سلام دنیا b"), "a ایند مالس b");
        // Numbers keep their order.
        assert_eq!(shown("سال 1404 بود"), "دوب 1404 لاس");
        assert_eq!(shown("سال ۱۴۰۴ بود"), "دوب ۱۴۰۴ لاس");
        // A sentence that begins with Persian runs from right to left as a whole.
        assert_eq!(shown("سلام world"), "world مالس");
        assert_eq!(shown("سلام!"), "!مالس");
        assert_eq!(shown("- سلام دنیا."), ".ایند مالس -");
        // Columns stay where they are, also those of a table.
        assert_eq!(shown("یک   دو  x"), "کی   ود  x");
        assert_eq!(shown("| یک | دو |"), "| کی | ود |");
        assert_eq!(shown("گزارش.txt"), "شرازگ.txt");
        assert_eq!(shown("/home/علی/x"), "/home/یلع/x");
        // Parts of a path stay in their order, also within a sentence, and a name keeps its ending.
        assert_eq!(shown("ls /home/علی/گزارش.txt"), "ls /home/یلع/شرازگ.txt");
        assert_eq!(shown("فایل /خانه/علی. است"), "تسا ./هناخ/یلع لیاف");
        // Brackets are turned when they are drawn.
        assert_eq!(shown("سایت (https://a.ir/fa/راه)، خوب"), "بوخ ،)https://a.ir/fa/هار( تیاس");
        assert_eq!(shown("'گزارش مهر.txt'"), "'رهم شرازگ.txt'");
        assert_eq!(shown("فایل گزارش.txt را"), "ار شرازگ.txt لیاف");
        // Joiners take no place, and marks in the text steer it.
        assert_eq!(shown("می\u{200C}شود"), "دوشیم");
        assert_eq!(shown("a\u{200F} سلام b"), "b مالس a");
    }

    #[test]
    fn sentences_may_begin_with_an_english_word() {
        assert_eq!(shown("Docker یک ابزار است."), ".تسا رازبا کی Docker");
        // Commands and code stay as they are.
        assert_eq!(shown("echo سلام دنیا"), "echo ایند مالس");
        assert_eq!(shown("print(\"سلام دنیا.\")"), "print(\"ایند مالس.\")");
        assert_eq!(shown("root@web:~# echo سلام دنیا."), "root@web:~# echo ایند مالس.");
        // The next line of a paragraph follows the one before.
        let (_, before) = rows("این یک پاراگراف بلند است که در چند سطر نوشته شده و", 60, None, false);
        assert!(before.is_some());
        assert_eq!(rows("Linux را هم دارد", 60, before, false).0[0].trim_end(), "دراد مه ار Linux");
        assert_eq!(rows("root@web:~# ls سلام", 60, before, false).0[0].trim_end(), "root@web:~# ls مالس");
    }

    #[test]
    fn names_are_put_in_parts() {
        assert_eq!(parts("Report.txt"), None);
        assert_eq!(parts("Report گزارش نهایی 2026.docx").unwrap(), ["Report 2026 ", "نهایی", " ", "گزارش", ".docx"]);
        assert_eq!(parts("گزارش مهر.txt").unwrap(), ["مهر", " ", "گزارش", ".txt"]);
        assert_eq!(parts("نامه\u{200C}ها (۱۲)").unwrap(), ["(", "۱", "۲", ") ", "نامه\u{200C}ها"]);
    }

    #[test]
    fn the_whole_line_can_be_marked_from_either_side() {
        let row = |s: &str| { let mut c = cells(s); c.resize(20, Cell { ch: ' ', marks: vec![] }); line(&c, 20, None, false).0.remove(0) };
        // Shown as "nginx ابصن", with the beginning on the right.
        let o = row("نصب nginx");
        assert_eq!((o.pointed(0.1), o.pointed(8.9), o.pointed(15.0), o.pointed(-0.5)), ((8, true), (0, false), (0, false), (8, true)));
        // In the middle it is the letter itself. In Persian the first half of a letter is its right one.
        assert_eq!((o.pointed(1.2), o.pointed(1.7), o.pointed(7.8), o.pointed(7.2)), ((5, false), (5, true), (1, false), (1, true)));
        let o = row("ls سلام");
        assert_eq!((o.pointed(0.1), o.pointed(6.9), o.pointed(12.0)), ((0, false), (6, true), (12, false)));
        // Beside a column of a table is not the text in it.
        let o = row("علی   x");
        assert_eq!((o.pointed(0.0), o.pointed(4.2), o.pointed(6.9)), ((2, true), (4, false), (6, true)));
    }

    #[test]
    fn wrapped_lines_are_one_paragraph() {
        // The second row begins in English, and the last one ends at the right.
        assert_eq!(rows("سلام به abc def خوب", 8, None, false).0, [" هب مالس", " abc def", "     بوخ"]);
        // Alone it stays at the left, unless wanted.
        assert_eq!(rows("سلام", 8, None, false).0, ["مالس    "]);
        assert_eq!(rows("سلام", 8, None, true).0, ["    مالس"]);
        assert_eq!(rows("  سلام", 8, None, true).0, ["  مالس  "]);
        assert_eq!(rows("ab سلام", 8, None, true).0, ["ab مالس "]);
    }
}
