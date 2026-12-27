use serde::{Deserialize, Serialize};

/// One thing a linter found.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Finding {
    /// None for one that names no file.
    pub file: Option<String>,
    pub line: Option<u32>,
    pub linter: String,
    pub rule: Option<String>,
    pub message: String,
}

/// What a linter should have looked at and didn't.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct NotLooked {
    pub linter: String,
    /// Empty for a tool that the server hasn't got.
    pub files: Vec<String>,
    pub why: String,
}

/// What a linter did look at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Looked {
    pub linter: String,
    pub version: String,
    /// How many.
    pub files: usize,
    /// How many of them were clean before, with all that the answer goes by, and weren't looked at
    /// again.
    pub known: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub findings: Vec<Finding>,
    pub not_looked_at: Vec<NotLooked>,
    pub looked: Vec<Looked>,
}

/// So many findings are said, and how many more there are.
const MOST: usize = 200;

impl Answer {
    pub fn verdict(&self) -> &'static str {
        match (self.not_looked_at.is_empty(), self.findings.is_empty()) {
            (false, _) => "INCOMPLETE",
            (true, false) => "FAILED",
            (true, true) => "PASSED",
        }
    }

    /// A line for each finding, then for what wasn't looked at, then for what was, and by what.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for f in self.findings.iter().take(MOST) {
            let place = match (&f.file, f.line) {
                (Some(file), Some(line)) => format!("{file}:{line}: "),
                (Some(file), None) => format!("{file}: "),
                (None, _) => String::new(),
            };
            let rule = f.rule.as_ref().map(|r| format!(" {r}")).unwrap_or_default();
            out += &format!("{place}{} [{}{rule}]\n", f.message, f.linter);
        }
        if self.findings.len() > MOST {
            out += &format!("and {} findings more\n", self.findings.len() - MOST);
        }
        for n in &self.not_looked_at {
            let files = match &n.files[..] {
                [] => String::new(),
                [one] => format!(" at {one}"),
                [one, rest @ ..] => format!(" at {one} and {} more", rest.len()),
            };
            out += &format!("NOT LOOKED{files} [{}]: {}\n", n.linter, n.why);
        }
        for l in &self.looked {
            let files = if l.files == 1 { "look" } else { "looks" };
            let known = match l.known {
                0 => String::new(),
                n => format!(", {n} of them known from before"),
            };
            out += &format!(
                "looked: {} {}, {} {files}{known}\n",
                l.linter, l.version, l.files
            );
        }
        out
    }
}
