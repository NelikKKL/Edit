//! Find / replace logic: the options of VS Code's find widget (match case,
//! whole word, regular expression) applied to a text buffer.

use regex::{Captures, Regex, RegexBuilder};

#[derive(Default)]
pub struct SearchState {
    pub open: bool,
    pub query: String,
    pub replacement: String,
    pub match_case: bool,
    pub whole_word: bool,
    pub use_regex: bool,
    /// Whether the second (replace) row of the widget is expanded.
    pub show_replace: bool,
    pub current_match: usize,
    pub focus_requested: bool,
}

impl SearchState {
    pub fn open(&mut self) {
        self.open = true;
        self.focus_requested = true;
    }

    /// The query is kept, so reopening continues the last search.
    pub fn close(&mut self) {
        self.open = false;
        self.focus_requested = false;
    }

    fn build_regex(&self) -> Result<Regex, regex::Error> {
        let pattern = if self.use_regex {
            self.query.clone()
        } else {
            regex::escape(&self.query)
        };
        RegexBuilder::new(&pattern)
            .case_insensitive(!self.match_case)
            .multi_line(true)
            .crlf(true)
            .build()
    }

    /// True while the user's regular expression doesn't compile.
    pub fn is_invalid(&self) -> bool {
        self.use_regex && self.build_regex().is_err()
    }

    /// Byte-offset ranges of every non-empty, non-overlapping match.
    pub fn find_all(&self, text: &str) -> Vec<(usize, usize)> {
        if self.query.is_empty() {
            return Vec::new();
        }
        let Ok(re) = self.build_regex() else {
            return Vec::new();
        };

        let mut out = Vec::new();
        let mut at = 0;
        while at <= text.len() {
            let Some(m) = re.find_at(text, at) else { break };
            let (s, e) = (m.start(), m.end());
            if e > s && (!self.whole_word || is_whole_word(text, s, e)) {
                out.push((s, e));
                at = e;
            } else {
                // Step over one char; a valid match may overlap the rejected one.
                at = s + text[s..].chars().next().map_or(1, char::len_utf8);
            }
        }
        out
    }

    /// The text that should replace the match starting at byte `start`.
    pub fn replacement_at(&self, text: &str, start: usize) -> Option<String> {
        let re = self.build_regex().ok()?;
        self.expand_at(&re, text, start)
    }

    fn expand_at(&self, re: &Regex, text: &str, start: usize) -> Option<String> {
        if !self.use_regex {
            return Some(self.replacement.clone());
        }
        let caps = re.captures_at(text, start)?;
        Some(expand(&self.replacement, &caps))
    }

    /// Replaces every match. Returns the new text, the byte offset of the
    /// first match and the number replaced; `None` when nothing matches.
    pub fn replace_all(&self, text: &str) -> Option<(String, usize, usize)> {
        let ranges = self.find_all(text);
        let first = ranges.first()?.0;
        let re = self.build_regex().ok()?;

        let mut out = String::with_capacity(text.len());
        let mut last = 0;
        for &(s, e) in &ranges {
            out.push_str(&text[last..s]);
            match self.expand_at(&re, text, s) {
                Some(new) => out.push_str(&new),
                None => out.push_str(&text[s..e]),
            }
            last = e;
        }
        out.push_str(&text[last..]);
        Some((out, first, ranges.len()))
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// A side of the match is a word boundary unless both the match's edge char
/// and its neighbour belong to a word.
fn is_whole_word(text: &str, s: usize, e: usize) -> bool {
    let found = &text[s..e];
    let left = text[..s].chars().next_back().is_some_and(is_word_char)
        && found.chars().next().is_some_and(is_word_char);
    let right = text[e..].chars().next().is_some_and(is_word_char)
        && found.chars().next_back().is_some_and(is_word_char);
    !left && !right
}

/// VS Code's replace syntax in regex mode: `$1`..`$99`, `$0` / `$&` for the
/// whole match, `$$`, and `\n`, `\t`, `\\`.
fn expand(template: &str, caps: &Captures) -> String {
    let mut out = String::new();
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, chars.peek().copied()) {
            ('\\', Some('n')) => {
                out.push('\n');
                chars.next();
            }
            ('\\', Some('t')) => {
                out.push('\t');
                chars.next();
            }
            ('\\', Some('\\')) => {
                out.push('\\');
                chars.next();
            }
            ('$', Some('$')) => {
                out.push('$');
                chars.next();
            }
            ('$', Some('&')) => {
                out.push_str(&caps[0]);
                chars.next();
            }
            ('$', Some(d)) if d.is_ascii_digit() => {
                chars.next();
                let mut n = d.to_digit(10).unwrap_or(0) as usize;
                if let Some(second) = chars.peek().and_then(|c| c.to_digit(10)) {
                    let two = n * 10 + second as usize;
                    if two < caps.len() {
                        n = two;
                        chars.next();
                    }
                }
                if n < caps.len() {
                    out.push_str(caps.get(n).map_or("", |m| m.as_str()));
                } else {
                    out.push('$');
                    out.push_str(&n.to_string());
                }
            }
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn search(query: &str) -> SearchState {
        SearchState {
            query: query.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn ignores_case_by_default() {
        assert_eq!(search("ab").find_all("AB ab"), vec![(0, 2), (3, 5)]);
    }

    #[test]
    fn plain_query_is_not_a_regex() {
        assert_eq!(search("a.c").find_all("abc a.c"), vec![(4, 7)]);
    }

    #[test]
    fn whole_word_skips_parts_of_words() {
        let mut s = search("ab");
        s.whole_word = true;
        assert_eq!(s.find_all("xab ab abx"), vec![(4, 6)]);
    }

    #[test]
    fn regex_replace_uses_groups() {
        let mut s = search(r"(\w+)=(\w+)");
        s.use_regex = true;
        s.replacement = "$2=$1".to_string();
        assert_eq!(s.replace_all("a=b"), Some(("b=a".to_string(), 0, 1)));
    }
}
