//! Colors, times and wrapping.

use tui_core::width::char_width;
#[cfg(test)]
use tui_core::width::width;

pub const OFF: &str = "\x1b[0m";
pub const BOLD: &str = "\x1b[1m";
pub const DIM: &str = "\x1b[38;5;244m";
pub const RED: u8 = 203;
pub const YEL: u8 = 214;
pub const GRN: u8 = 150;
pub const BLU: u8 = 110;
pub const GRY: u8 = 245;
pub const FAINT: u8 = 240;

pub fn colour(index: u8, text: &str) -> String {
    format!("\x1b[38;5;{index}m{text}{OFF}")
}

/// Seconds since 1970. The screenshots set the clock, so a picture says the
/// same thing every time it is taken.
pub fn now() -> i64 {
    if let Some(at) = std::env::var("SHOTS_NOW").ok().and_then(|s| s.parse().ok()) {
        return at;
    }
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// `45s`, `12m`, `3h`, `2d`: the largest unit alone.
pub fn span(seconds: i64) -> String {
    match seconds.max(0) {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 48 * 3600 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86400),
    }
}

/// 20053 as `20,053`.
pub fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `512 B`, `4.1 kB`, `48 MB`: powers of 1000, which is what the names mean
/// and how `podman` writes them. `systemctl status` writes powers of 1024, so
/// its `46.0M` is `48 MB` here.
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "kB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut unit = 0;
    // 999.5 and up would be written as 1000 of this unit.
    while v >= 999.5 && unit < UNITS.len() - 1 {
        v /= 1000.0;
        unit += 1;
    }
    match (unit, v) {
        (0, _) => format!("{n} B"),
        (_, v) if v < 9.95 => format!("{v:.1} {}", UNITS[unit]),
        (_, v) => format!("{v:.0} {}", UNITS[unit]),
    }
}

fn local(at: i64) -> libc::tm {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // `time_t` is 32 bits on some machines, where 2038 and later cannot be said.
    let at = at as libc::time_t;
    unsafe { libc::localtime_r(&at, &mut tm) };
    tm
}

/// The local day `at` falls on.
pub fn day(at: i64) -> (i32, i32) {
    let tm = local(at);
    (tm.tm_year, tm.tm_yday)
}

/// `12:19:08`, or with `date`, `Dec 15 12:19:08`.
pub fn clock(at: i64, date: bool) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let tm = local(at);
    let time = format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec);
    if date {
        let month = MONTHS[tm.tm_mon.clamp(0, 11) as usize];
        format!("{month} {:02} {time}", tm.tm_mday)
    } else {
        time
    }
}

/// `text` in lines of at most `cells`, broken at spaces where there are any.
/// A color that is on where a line breaks is ended there and taken up again
/// on the next line, so each line can be drawn alone.
pub fn wrapped(text: &str, cells: usize) -> Vec<String> {
    let cells = cells.max(8);
    let mut out = Vec::new();
    for line in text.lines() {
        Wrap::new(cells, &mut out).line(line);
    }
    out
}

/// One line of `wrapped` being cut. Cells are counted as they are added, and
/// never by measuring the line again: a crash report on one line is long.
struct Wrap<'a> {
    cells: usize,
    out: &'a mut Vec<String>,
    now: String,
    used: usize,
    /// `now` has more than spaces in it.
    seen: bool,
    /// The colors in effect, as the escapes that turned them on.
    style: String,
}

impl<'a> Wrap<'a> {
    fn new(cells: usize, out: &'a mut Vec<String>) -> Self {
        Self {
            cells,
            out,
            now: String::new(),
            used: 0,
            seen: false,
            style: String::new(),
        }
    }

    fn line(mut self, line: &str) {
        for word in line.split_inclusive(' ') {
            if self.seen && self.used + visible(word.trim_end()) > self.cells {
                self.cut();
            }
            let mut chars = word.chars();
            while let Some(c) = chars.next() {
                if c == '\x1b' {
                    self.escape(c, &mut chars);
                    continue;
                }
                let w = char_width(c);
                // A word longer than the line, or a wide character that would
                // stick out by one.
                if self.used + w > self.cells && self.used > 0 {
                    self.cut();
                }
                self.now.push(c);
                self.used += w;
                self.seen |= c != ' ';
            }
        }
        self.out.push(self.now);
    }

    /// Up to and including the first letter, which is how tui-core reads one.
    fn escape(&mut self, first: char, chars: &mut std::str::Chars) {
        let mut esc = String::from(first);
        for e in chars.by_ref() {
            esc.push(e);
            if e.is_ascii_alphabetic() {
                break;
            }
        }
        if esc.ends_with('m') {
            match esc.as_str() {
                OFF | "\x1b[m" => self.style.clear(),
                e if e.starts_with("\x1b[0;") => self.style = esc.clone(),
                _ => self.style.push_str(&esc),
            }
        }
        self.now.push_str(&esc);
    }

    fn cut(&mut self) {
        let mut line = std::mem::take(&mut self.now);
        if !self.style.is_empty() {
            line.push_str(OFF);
        }
        self.out.push(line);
        self.now.push_str(&self.style);
        self.used = 0;
        self.seen = false;
    }
}

/// Cells, without the escapes.
fn visible(s: &str) -> usize {
    tui_core::width::unstyled(s).chars().map(char_width).sum()
}

/// Hand `text` to the terminal's clipboard. It works over ssh, because it is
/// the terminal that has the clipboard and not the machine.
pub fn copy(text: &str) {
    use base64::Engine;
    use std::io::Write;
    let coded = base64::engine::general_purpose::STANDARD.encode(text);
    let mut out = std::io::stdout();
    let _ = write!(out, "\x1b]52;c;{coded}\x07");
    let _ = out.flush();
}

#[cfg(test)]
mod tests {
    use super::*;
    use tui_core::width::unstyled;

    #[test]
    fn numbers_read_as_people_write_them() {
        assert_eq!(
            [0, 999, 1000, 20053, 1234567].map(thousands),
            ["0", "999", "1,000", "20,053", "1,234,567"]
        );
        assert_eq!(
            [5, 90, 7200, 47 * 3600, 49 * 3600].map(span),
            ["5s", "1m", "2h", "47h", "2d"]
        );
        assert_eq!(
            [512, 4096, 38_200_000, 212_000_000, 999_600, 1_500_000_000].map(bytes),
            ["512 B", "4.1 kB", "38 MB", "212 MB", "1.0 MB", "1.5 GB"]
        );
    }

    #[test]
    fn wrapping_loses_nothing() {
        let text = "a line with words and averyveryverylongwordthatdoesnotfit in it";
        let lines = wrapped(text, 12);
        assert!(lines.iter().all(|l| width(l.trim_end()) <= 12), "{lines:?}");
        assert_eq!(lines.concat(), text);
        assert_eq!(wrapped("one\n\ntwo", 20), ["one", "", "two"]);
        // Wide characters are two cells, and do not stick out past the edge.
        let wide = wrapped(&"\u{1f600}".repeat(9), 9);
        assert!(wide.iter().all(|l| width(l) <= 9), "{wide:?}");
    }

    #[test]
    fn a_color_carries_on_to_the_next_line() {
        let text = format!("plain {} plain", colour(RED, "red words that wrap"));
        let lines = wrapped(&text, 10);
        let plain: Vec<String> = lines.iter().map(|l| unstyled(l).into_owned()).collect();
        assert_eq!(plain.concat(), unstyled(&text));
        assert_eq!(plain, ["plain red ", "words that", " wrap ", "plain"]);
        let on = "\x1b[38;5;203m";
        assert!(lines[0].ends_with(OFF) && lines[1].starts_with(on) && lines[1].ends_with(OFF));
        assert!(lines[2].starts_with(on) && lines[2].ends_with(&format!("{OFF} ")));
        // Off by the end of the colored words: nothing to take up again.
        assert!(!lines[3].contains(on));
    }
}
