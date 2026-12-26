use std::collections::VecDeque;

use crate::auth::Auth;

/// The most of one line, and of all, in bytes: what is read here goes to a model.
const LINE: usize = 2_000;
const ALL: usize = 60_000;

/// Which lines of a log are wanted.
#[derive(Debug, Clone)]
pub enum Part {
    End,
    /// Those with this text in them, in any case, each with its number. The last ones, if there
    /// are too many
    With(String),
    /// From this one on, counted from 1
    From(usize),
}

/// Some lines of a log, however long it is: only they are kept while it comes in.
#[derive(Debug)]
pub struct Tail {
    part: Part,
    want: usize,
    number: usize,
    full: bool,
    lines: VecDeque<String>,
    size: usize,
    left_out: usize,
    line: Vec<u8>,
    /// Whether more came of this line than `line` has
    cut: bool,
    /// Whose login is taken out of each line, before anything is looked for in it
    auth: Option<Auth>,
    text: String,
}

impl Tail {
    pub fn new(part: Part, want: usize) -> Self {
        let part = match part {
            Part::With(text) => Part::With(text.to_lowercase()),
            other => other,
        };
        Self {
            part,
            number: 0,
            full: false,
            want: want.max(1),
            lines: VecDeque::new(),
            size: 0,
            left_out: 0,
            line: Vec::new(),
            cut: false,
            auth: None,
            text: String::new(),
        }
    }

    pub(crate) fn hide(&mut self, auth: &Auth) {
        self.auth = Some(auth.clone());
    }

    pub fn push(&mut self, chunk: &[u8]) {
        for part in chunk.split_inclusive(|b| *b == b'\n') {
            // Some over, for the time and the colours that go.
            let room = (2 * LINE).saturating_sub(self.line.len());
            let end = part.last() == Some(&b'\n');
            let text = &part[..part.len() - usize::from(end)];
            self.line.extend(&text[..text.len().min(room)]);
            self.cut |= text.len() > room;
            if end {
                self.end_line();
            }
        }
    }

    fn end_line(&mut self) {
        let mut line = plain(&String::from_utf8_lossy(&std::mem::take(&mut self.line)));
        // A line that was cut says so, also to what takes the login out of it.
        if std::mem::take(&mut self.cut) {
            line.push('…');
        }
        if let Some(auth) = &self.auth {
            line = auth.redact(&line);
        }
        let line = short(line);
        self.number += 1;
        let line = match &self.part {
            Part::End => line,
            Part::With(text) if line.to_lowercase().contains(text) => {
                format!("{}: {line}", self.number)
            }
            Part::With(_) => return,
            Part::From(first) if self.number < *first => return,
            Part::From(_) => {
                self.full |= self.lines.len() == self.want || self.size + line.len() >= ALL;
                if self.full {
                    return;
                }
                line
            }
        };
        self.size += line.len() + 1;
        self.lines.push_back(line);
        while self.lines.len() > self.want || self.size > ALL {
            let gone = self.lines.pop_front().unwrap_or_default();
            self.size -= gone.len() + 1;
            self.left_out += 1;
        }
    }

    pub(crate) fn finish(mut self) -> Self {
        if !self.line.is_empty() {
            self.end_line();
        }
        self.text = self.lines.make_contiguous().join("\n");
        self
    }

    /// Whether nothing that is still to come can be wanted.
    pub(crate) fn full(&self) -> bool {
        self.full
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// How many lines came before, of those with the text if one is searched for.
    pub fn left_out(&self) -> usize {
        self.left_out
    }
}

/// A line without the time that GitHub puts before it, and without colours.
fn plain(line: &str) -> String {
    let line = line.trim_start_matches('\u{feff}').trim_end_matches('\r');
    let line = match line.split_once(' ') {
        Some((time, rest)) if is_time(time) => rest,
        None if is_time(line) => "",
        _ => line,
    };
    let mut out = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            // Up to the letter that ends it.
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// The line, or as much of it as a line may have.
fn short(mut line: String) -> String {
    if line.trim_end_matches('…').len() > LINE {
        line.truncate(line.floor_char_boundary(LINE));
        line.push('…');
    }
    line
}

/// `2026-12-24T15:00:01.1234567Z`
fn is_time(word: &str) -> bool {
    let b = word.as_bytes();
    b.len() >= 20 && b[4] == b'-' && b[10] == b'T' && b[13] == b':' && b.ends_with(b"Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tail(want: usize, chunks: &[&[u8]]) -> Tail {
        part(Part::End, want, chunks)
    }

    fn part(part: Part, want: usize, chunks: &[&[u8]]) -> Tail {
        let mut tail = Tail::new(part, want);
        chunks.iter().for_each(|c| tail.push(c));
        tail.finish()
    }

    #[test]
    fn keeps_the_end_across_chunks() {
        let tail = tail(2, &[b"one\ntw", b"o\n\nthr", b"ee"]);
        assert_eq!((tail.text(), tail.left_out()), ("\nthree", 2));
    }

    #[test]
    fn finds_lines_and_gives_a_range() {
        let log: &[&[u8]] = &[b"one\nan ERR", b"OR\nthree\nerror 4\nfive\n"];
        let found = |want| part(Part::With("Error".into()), want, log);
        assert_eq!(found(9).text(), "2: an ERROR\n4: error 4");
        assert_eq!((found(1).text(), found(1).left_out()), ("4: error 4", 1));
        let range = |from, want| part(Part::From(from), want, log);
        assert_eq!(
            (range(2, 2).text(), range(2, 2).full()),
            ("an ERROR\nthree", true)
        );
        assert_eq!(
            (range(4, 9).text(), range(4, 9).full()),
            ("error 4\nfive", false)
        );
        assert_eq!(range(9, 9).text(), "");

        let long = [b"x".repeat(1_000), b"\n".to_vec()].concat();
        let some = part(Part::From(11), 500, &vec![&long[..]; 100]);
        assert!(some.full() && some.text().len() <= ALL && some.text().lines().count() > 50);
    }

    #[test]
    fn a_line_loses_its_time_and_colours() {
        let log = "\u{feff}2026-12-24T15:00:01.1234567Z \u{1b}[31;1mred\u{1b}[0m plain\r\n2026-12-24T15:00:01.1234567Z\nit is so\n";
        assert_eq!(tail(9, &[log.as_bytes()]).text(), "red plain\n\nit is so");
    }

    #[test]
    fn a_cut_line_says_so() {
        let colours = [b"\x1b[0m".repeat(1_000), b"ab\nc\n".to_vec()].concat();
        assert_eq!(tail(9, &[&colours]).text(), "…\nc");
        let whole = [b"x".repeat(LINE), b"\n".to_vec()].concat();
        assert!(!tail(9, &[&whole]).text().contains('…'));
    }

    #[test]
    fn stays_small() {
        let long = [b"x".repeat(1_000_000), b"\n".to_vec()].concat();
        let tail = tail(500, &vec![&long[..]; 100]);
        assert!(tail.text().len() <= ALL, "{}", tail.text().len());
        assert_eq!(tail.text().lines().count() + tail.left_out(), 100);
        assert!(tail.text().ends_with('…'));
    }
}
