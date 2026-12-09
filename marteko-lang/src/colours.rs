//! The colours of an example on a page: which word is what. It only looks at the words, so an
//! example does not have to be finished to look right.

/// More than one word, at the start of a line. Longer ones come first.
const PHRASES: &[&str] = &[
    "at the same time", "before every action", "after every action", "one for everyone", "one per request",
    "new every time", "if it fails", "if it works", "if nothing", "for each", "log in", "log out", "can fail",
    "acts as", "sort by", "group by", "match if found", "line chart", "bar chart", "listen to", "when announced", "disabled when", "at most", "wait at most", "memory at most",
];

/// How to sort, at the end of a line.
const ORDERS: &[&str] = &["a to z", "z to a", "newest first", "oldest first", "highest first", "lowest first"];

/// These mean something at the start of a line. In the middle, they can be a name.
const FIRST: &[&str] = &[
    "type", "choice", "class", "contract", "api", "database", "settings", "secrets", "environments", "page",
    "part", "server", "event", "action", "function", "answer", "every", "test", "arrange", "act", "assert", "fake",
    "show", "use", "code", "openui", "about", "print", "log", "set", "add", "remove", "update", "return", "stop", "fail",
    "try", "post", "put", "patch", "delete", "reload", "announce", "send", "run", "repeat", "check", "if", "else",
    "when", "match", "take", "skip", "select", "distinct", "input", "keep", "returns", "sends", "uses", "needs", "address",
    "header", "backup", "across", "line", "bar",
];

/// These mean the same everywhere.
const ANYWHERE: &[&str] = &[
    "is", "and", "or", "not", "of", "to", "from", "where", "with", "contains", "in", "new", "list", "find", "load",
    "true", "false", "nothing", "optional", "readonly", "otherwise", "as",
];

/// After `is`, and after another one of these: `is at least`.
const AFTER_IS: &[&str] = &["not", "empty", "more", "less", "than", "at", "least", "most", "a", "an"];

/// Only right before `of`: `count of notes`.
const BEFORE_OF: &[&str] = &["count", "first", "last", "any", "all", "round", "down", "up", "highest", "lowest", "average", "sum"];

/// A piece of the text, and what it is: `word`, `type`, `text`, `number`, `note` or nothing.
pub type Part = (&'static str, String);

/// Cuts an example into pieces. `elements` is what can be on the screen, like `heading`.
pub fn colour(example: &str, elements: &dyn Fn(&str) -> bool) -> Vec<Part> {
    let mut out = Vec::new();
    let mut in_show = false;
    for (i, line) in example.lines().enumerate() {
        if i > 0 {
            push(&mut out, "", "\n");
        }
        let start = line.trim_start();
        push(&mut out, "", &line[..line.len() - start.len()]);
        if start.len() == line.len() && !start.is_empty() {
            in_show = start == "show";
        }
        let ends = |rest: &str| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_');
        let phrase = PHRASES.iter().find(|p| start.strip_prefix(**p).is_some_and(ends));
        let start = match phrase {
            Some(p) => {
                push(&mut out, "word", p);
                &start[p.len()..]
            }
            None => start,
        };
        // `sort by price, lowest first`
        let order = ORDERS.iter().find_map(|o| Some((start.strip_suffix(o)?, *o))).filter(|_| phrase == Some(&"sort by"));
        let (start, order) = order.unwrap_or((start, ""));
        words(&mut out, start, phrase.is_none(), &|w| in_show && elements(w));
        push(&mut out, "word", order);
    }
    out
}

fn push(out: &mut Vec<Part>, kind: &'static str, text: &str) {
    match out.last_mut() {
        _ if text.is_empty() => {}
        Some((last, so_far)) if *last == kind => so_far.push_str(text),
        _ => out.push((kind, text.to_string())),
    }
}

fn words(out: &mut Vec<Part>, mut rest: &str, mut first: bool, elements: &dyn Fn(&str) -> bool) {
    // The word before this one, and what it was.
    let mut before = ("", "");
    while let Some(c) = rest.chars().next() {
        let until = |stop: &dyn Fn(char) -> bool| rest.find(stop).unwrap_or(rest.len());
        let (kind, end) = if rest.starts_with("//") {
            ("note", rest.len())
        } else if c == '"' {
            text(out, &mut rest);
            (before, first) = (("", "text"), false);
            continue;
        } else if c.is_ascii_digit() {
            ("number", until(&|c| !c.is_ascii_digit() && c != '.' && c != '_'))
        } else if c.is_alphabetic() || c == '_' {
            let end = until(&|c| !c.is_alphanumeric() && c != '_');
            let word = &rest[..end];
            let next = rest[end..].split_whitespace().next().unwrap_or("");
            let known = ANYWHERE.contains(&word)
                || first && (FIRST.contains(&word) || elements(word))
                || before.1 == "word" && AFTER_IS.contains(&word) && (before.0 == "is" || AFTER_IS.contains(&before.0))
                || next == "of" && BEFORE_OF.contains(&word)
                || word == "when" && before.1 == "text"
                || word == "at" && before.1 == "type"
                || word == "times" && before.1 == "number"
                || matches!((before.0, word), ("answer", "load" | "post" | "listen") | ("starts" | "ends", "with"))
                || next == "with" && matches!(word, "starts" | "ends");
            let kind = match word {
                _ if c.is_uppercase() => "type",
                // `Text title`: here it is a name.
                _ if known && (before.1 != "type" || ANYWHERE.contains(&word) || word == "at") => "word",
                _ => "",
            };
            before = (word, kind);
            first = false;
            push(out, kind, word);
            rest = &rest[end..];
            continue;
        } else {
            ("", c.len_utf8())
        };
        if !c.is_whitespace() {
            (before, first) = (("", kind), false);
        }
        push(out, kind, &rest[..end]);
        rest = &rest[end..];
    }
}

/// A text in quotes, with the values in it.
fn text(out: &mut Vec<Part>, rest: &mut &str) {
    let mut from = 0;
    let mut letters = rest.char_indices().skip(1);
    while let Some((i, c)) = letters.next() {
        match c {
            '\\' => drop(letters.next()),
            '"' => {
                push(out, "text", &rest[from..=i]);
                *rest = &rest[i + 1..];
                return;
            }
            '{' => {
                push(out, "text", &rest[from..i]);
                let end = rest[i..].find('}').map_or(rest.len(), |n| i + n + 1);
                push(out, "", "{");
                words(out, rest[i + 1..end].trim_end_matches('}'), false, &|_| false);
                push(out, "", if rest[..end].ends_with('}') { "}" } else { "" });
                from = end;
                while from < rest.len() && letters.clone().next().is_some_and(|(at, _)| at < end) {
                    letters.next();
                }
            }
            _ => {}
        }
    }
    push(out, "text", &rest[from..]);
    *rest = "";
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every piece that has a colour, like `word:print`.
    fn seen(example: &str) -> Vec<String> {
        let parts = colour(example, &|w| w == "title");
        let whole: String = parts.iter().map(|(_, text)| text.as_str()).collect();
        assert_eq!(whole, example, "nothing gets lost");
        parts.iter().filter(|(kind, _)| !kind.is_empty()).map(|(kind, text)| format!("{kind}:{text}")).collect()
    }

    #[test]
    fn what_every_word_is() {
        assert_eq!(seen("Text title = \"a\" // why"), ["type:Text", "text:\"a\"", "note:// why"]);
        assert_eq!(seen("print \"Hi {name of user}, \\\"{n}\\\"!\""), [
            "word:print", "text:\"Hi ", "word:of", "text:, \\\"", "text:\\\"!\""
        ]);
        assert_eq!(seen("if count of notes is at least 3"), [
            "word:if", "word:count", "word:of", "word:is", "word:at", "word:least", "number:3"
        ]);
        assert_eq!(seen("page Home at \"/\"\n\nshow\n    title \"x\""), [
            "word:page", "type:Home", "word:at", "text:\"/\"", "word:show", "word:title", "text:\"x\""
        ]);
        assert_eq!(seen("    sort by price, lowest first"), ["word:sort by", "word:lowest first"]);
        assert_eq!(seen("for each User user in users"), ["word:for each", "type:User", "word:in"]);
    }

    #[test]
    fn what_is_not_finished() {
        for example in ["print \"Hi", "print \"Hi {na", "print \"\\", "\"{", "é \"é{é}é", "", "\n\n"] {
            colour(example, &|_| false);
        }
        assert_eq!(seen("print \"Hi {na"), ["word:print", "text:\"Hi "]);
    }
}
