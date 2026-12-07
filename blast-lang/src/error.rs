//! Compiler errors: what went wrong, where, and how to fix it.

#[derive(Clone, Debug, PartialEq)]
pub struct Error {
    pub line: usize,
    pub col: usize,
    pub len: usize,
    pub message: String,
    pub help: Option<String>,
    /// Which file, when a program has more than one.
    pub file: Option<String>,
}

impl Error {
    pub fn new(line: usize, col: usize, len: usize, message: impl Into<String>) -> Error {
        Error {
            line,
            col,
            len: len.max(1),
            message: message.into(),
            help: None,
            file: None,
        }
    }

    /// Says which file the error is in, unless that is known already.
    pub fn in_file(mut self, file: &str) -> Error {
        if self.file.is_none() {
            self.file = Some(file.to_string());
        }
        self
    }

    /// The same place, with another message.
    pub fn say(mut self, message: impl Into<String>) -> Error {
        self.message = message.into();
        self
    }

    pub fn help(mut self, help: impl Into<String>) -> Error {
        self.help = Some(help.into());
        self
    }

    /// The error as the user sees it, with the line of code and a marker:
    ///
    /// ```text
    /// error: unknown word `foreach`
    ///   --> hello.blast:13:1
    ///    |
    /// 13 | foreach Channel channel in channels
    ///    | ^^^^^^^
    ///    = help: did you mean `for each`?
    /// ```
    pub fn render(&self, file: &str, source: &str) -> String {
        let code = source
            .lines()
            .nth(self.line.saturating_sub(1))
            .unwrap_or("");
        let number = self.line.to_string();
        let pad = " ".repeat(number.len());
        let mut out = format!(
            "error: {}\n{pad}--> {file}:{}:{}\n{pad} |\n{number} | {code}\n{pad} | ",
            self.message, self.line, self.col
        );
        out.push_str(&" ".repeat(self.col.saturating_sub(1)));
        out.push_str(&"^".repeat(self.len));
        out.push('\n');
        if let Some(help) = &self.help {
            out.push_str(&format!("{pad} = help: {help}\n"));
        }
        out
    }
}

/// How many single-letter edits turn `a` into `b`, where swapping two
/// neighbouring letters (`pirnt` / `print`) counts as one edit.
/// Used for "did you mean".
pub fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

/// The closest candidate to `word`, if it is close enough to be a typo.
pub fn closest<'a>(word: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let limit = (word.len() / 3).max(1);
    candidates
        .into_iter()
        .map(|c| {
            (
                distance(&word.to_lowercase(), &c.to_lowercase().replace(' ', "")),
                c,
            )
        })
        .filter(|(d, _)| *d <= limit)
        // The alphabet decides between two that are as close: the same tip every time.
        .min()
        .map(|(_, c)| c)
}
