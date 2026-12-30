//! Right-to-left text in a terminal.
//!
//! Servers send letters in the order they are read, and a terminal puts each into the next cell.
//! For Persian, Arabic and Hebrew the cells of a row therefore have to be shown in another order.

use unicode_bidi::{BidiInfo, Level};

/// Where the cells of a row are shown.
pub struct Order {
    /// The cell shown in each column.
    pub cell: Vec<usize>,
    /// The column of each cell.
    pub column: Vec<usize>,
    /// Whether a cell is part of right-to-left text.
    pub rtl: Vec<bool>,
}

/// Letters that are read from right to left.
pub fn is_rtl(c: char) -> bool { matches!(c as u32, 0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFC | 0x1_0800..=0x1_0FFF | 0x1_E800..=0x1_EFFF) }

/// Characters that separate columns of a table. What is on either side stays there.
fn is_border(c: char) -> bool { matches!(c, '|' | '\t' | '\u{2500}'..='\u{259F}') }

/// `None` if the row can be shown as it is.
pub fn order(row: &[char]) -> Option<Order> {
    if !row.iter().any(|c| is_rtl(*c)) { return None }
    let mut o = Order { cell: (0..row.len()).collect(), column: (0..row.len()).collect(), rtl: vec![false; row.len()] };
    // Lists and tables are aligned with several blanks, so each piece between them is ordered on its own.
    let gap = |i: usize| is_border(row[i]) || row[i] == ' ' && (i + 1 == row.len() || row[i + 1] == ' ' || is_border(row[i + 1]) || i == 0 || row[i - 1] == ' ' || is_border(row[i - 1]));
    let mut i = 0;
    while i < row.len() {
        if gap(i) { i += 1; continue }
        let end = (i..row.len()).find(|n| gap(*n)).unwrap_or(row.len());
        if row[i..end].iter().any(|c| is_rtl(*c)) { piece(row, i, end, &mut o) }
        i = end;
    }
    for (column, cell) in o.cell.iter().enumerate() { o.column[*cell] = column }
    Some(o)
}

fn piece(row: &[char], start: usize, end: usize, o: &mut Order) {
    let text: String = row[start..end].iter().collect();
    // A sentence runs in the direction of its first word. Names of files and the like keep their ending on the right.
    let level = if row[start..end].contains(&' ') { None } else { Some(Level::ltr()) };
    let info = BidiInfo::new(&text, level);
    let cells: Vec<usize> = text.char_indices().map(|c| c.0).collect();
    let cell = |byte: usize| start + cells.partition_point(|b| *b < byte);
    let mut column = start;
    for p in &info.paragraphs {
        let (levels, runs) = info.visual_runs(p, p.range.clone());
        for r in runs {
            let (rtl, from, to) = (levels[r.start].is_rtl(), cell(r.start), cell(r.end));
            for n in 0..to - from {
                let c = if rtl { to - 1 - n } else { from + n };
                (o.cell[column], o.rtl[c]) = (c, rtl);
                column += 1;
            }
        }
    }
}

/// The mirrored form of brackets, for places where they are drawn alone.
pub fn mirrored(c: char) -> char {
    match c { '(' => ')', ')' => '(', '[' => ']', ']' => '[', '{' => '}', '}' => '{', '<' => '>', '>' => '<', '«' => '»', '»' => '«', c => c }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(s: &str) -> String {
        let row: Vec<char> = s.chars().collect();
        let Some(o) = order(&row) else { return s.into() };
        assert!((0..row.len()).all(|i| o.cell[o.column[i]] == i));
        o.cell.iter().map(|i| row[*i]).collect()
    }

    #[test]
    fn rows_are_put_in_reading_order() {
        assert_eq!(shown("plain (text)"), "plain (text)");
        // Letters of a word go right to left, the prompt before them stays.
        assert_eq!(shown("$ echo سلام"), "$ echo مالس");
        assert_eq!(shown("a سلام دنیا b"), "a ایند مالس b");
        // Numbers keep their order.
        assert_eq!(shown("سال 1404 بود"), "دوب 1404 لاس");
        // A sentence that begins with Persian runs from right to left as a whole.
        assert_eq!(shown("سلام world"), "world مالس");
        // Columns stay where they are, also those of a table.
        assert_eq!(shown("یک   دو  x"), "کی   ود  x");
        assert_eq!(shown("| یک | دو |"), "| کی | ود |");
        assert_eq!(shown("گزارش.txt"), "شرازگ.txt");
    }
}
