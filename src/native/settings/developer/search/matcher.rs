//! All coordinates are UTF-8 byte offsets in the original file. Build a
//! complete, bounded change before handing it to the editor as one undo step.
use super::{NOT_FOUND, PROJECT_FILE_LIMIT};
use regex::{Regex, RegexBuilder};
use std::{
    ops::Range,
    sync::LazyLock,
    time::{Duration, Instant},
};

#[derive(Default, Clone, Copy)]
pub(super) struct Options {
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
}

#[derive(Debug)]
pub(super) struct Change {
    pub range: Range<usize>,
    pub text: String,
    pub count: usize,
    pub caret: usize,
}

const TOO_LARGE: &str = "Replacement would exceed the 1 MiB project file limit.";
type Result<T> = std::result::Result<T, &'static str>;

struct Search<'a> {
    text: &'a str,
    re: Regex,
    scope: Range<usize>,
    deadline: Instant,
}

impl<'a> Search<'a> {
    fn new(
        text: &'a str,
        query: &str,
        options: Options,
        scope: Range<usize>,
        selection: &Range<usize>,
    ) -> Result<Self> {
        if text.get(scope.clone()).is_none() || text.get(selection.clone()).is_none() {
            return Err("The selection changed. Select the text again.");
        }
        if query.is_empty() || scope.is_empty() {
            return Err(NOT_FOUND);
        }
        if query.len() > 16 * 1024 {
            return Err("Use a shorter search expression.");
        }
        let mut pattern = if options.regex {
            query.to_owned()
        } else {
            regex::escape(query)
        };
        if options.whole_word {
            pattern = format!(r"\b(?:{pattern})\b");
        }
        let re = RegexBuilder::new(&pattern)
            .case_insensitive(!options.case_sensitive)
            .multi_line(true)
            .crlf(true)
            .size_limit(512 * 1024)
            .build()
            .map_err(|_| "Invalid or overly complex search expression.")?;
        // Even a linear-time search can repeatedly scan the remaining file
        // for a greedy alternative. Bound a sequence of searches on the UI thread.
        Ok(Self {
            text,
            re,
            scope,
            deadline: Instant::now() + Duration::from_millis(500),
        })
    }

    fn at(&self, pos: usize) -> Result<Option<Range<usize>>> {
        if Instant::now() >= self.deadline {
            return Err("Search took too long. Narrow the selection or simplify the expression.");
        }
        // Keep the text preceding the scope visible to word and line anchors.
        let Some(m) = self.re.find_at(self.text, pos) else {
            return Ok(None);
        };
        if m.end() > self.scope.end {
            return Ok(None);
        }
        if m.is_empty() {
            return Err("Use an expression that matches at least one character.");
        }
        Ok(Some(m.range()))
    }

    fn locate(&self, selection: Range<usize>, previous: bool) -> Result<Range<usize>> {
        if !previous {
            let start = selection.end.max(self.scope.start);
            if start < self.scope.end
                && let Some(hit) = self.at(start)?
            {
                return Ok(hit);
            }
            return self.at(self.scope.start)?.ok_or(NOT_FOUND);
        }
        let mut pos = self.scope.start;
        let mut last = None;
        while let Some(hit) = self.at(pos)? {
            if pos <= selection.start && hit.end > selection.start && last.is_some() {
                break;
            }
            pos = hit.end;
            last = Some(hit);
        }
        last.ok_or(NOT_FOUND)
    }
}

pub(super) fn locate(
    text: &str,
    query: &str,
    options: Options,
    scope: Range<usize>,
    selection: Range<usize>,
    previous: bool,
) -> Result<Range<usize>> {
    Search::new(text, query, options, scope, &selection)?.locate(selection, previous)
}

enum Part<'a> {
    Literal(&'a str),
    Group(usize),
}

fn template<'a>(raw: &'a str, re: &Regex, regex: bool) -> Result<Vec<Part<'a>>> {
    if raw.len() > PROJECT_FILE_LIMIT {
        return Err(TOO_LARGE);
    }
    if !regex || !raw.contains(['$', '\\']) {
        return Ok(vec![Part::Literal(raw)]);
    }
    static SPECIAL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\\[\\nt]|\$(?:\$|&|[0-9]+|\{[A-Za-z_0-9]+\})").unwrap());
    let mut parts = Vec::new();
    let mut start = 0;
    for m in SPECIAL.find_iter(raw) {
        if parts.len() >= 4096 {
            return Err("Use fewer replacement expressions.");
        }
        if m.start() > start {
            parts.push(Part::Literal(&raw[start..m.start()]));
        }
        parts.push(match m.as_str() {
            "$$" => Part::Literal("$"),
            "$&" => Part::Group(0),
            r"\\" => Part::Literal("\\"),
            r"\n" => Part::Literal("\n"),
            r"\t" => Part::Literal("  "),
            token => {
                let name = token[1..].trim_matches(['{', '}']);
                let index = name
                    .parse()
                    .ok()
                    .or_else(|| re.capture_names().position(|n| n == Some(name)))
                    .filter(|i| *i < re.captures_len())
                    .ok_or("The replacement refers to a missing capture group.")?;
                Part::Group(index)
            }
        });
        start = m.end();
    }
    parts.push(Part::Literal(&raw[start..]));
    Ok(parts)
}

pub(super) fn replace(
    text: &str,
    query: &str,
    replacement: &str,
    options: Options,
    scope: Range<usize>,
    selection: Range<usize>,
    all: bool,
) -> Result<Change> {
    let search = Search::new(text, query, options, scope.clone(), &selection)?;
    let range = if all {
        scope
    } else if scope.start <= selection.start
        && selection.end <= scope.end
        && !selection.is_empty()
        && search.at(selection.start)?.as_ref() == Some(&selection)
    {
        selection
    } else {
        search.locate(selection, false)?
    };
    let parts = template(replacement, &search.re, options.regex)?;
    let groups = parts.iter().any(|p| matches!(p, Part::Group(_)));
    let mut locations = search.re.capture_locations();
    let limit = PROJECT_FILE_LIMIT
        .checked_sub(text.len() - range.len())
        .ok_or(TOO_LARGE)?;
    let mut output = String::new();
    let mut count = 0;
    let mut caret = range.start;
    let mut cursor = range.start;
    let mut append = |part: &str| {
        if part.len() > limit - output.len() {
            return Err(TOO_LARGE);
        }
        output.push_str(part);
        Ok(output.len())
    };
    while cursor < range.end
        && let Some(hit) = search.at(cursor)?
    {
        if groups {
            search
                .re
                .captures_read_at(&mut locations, text, hit.start)
                .ok_or(NOT_FOUND)?;
        }
        append(&text[cursor..hit.start])?;
        for part in &parts {
            let value = match part {
                Part::Literal(value) => value,
                Part::Group(i) => locations.get(*i).map_or("", |(a, b)| &text[a..b]),
            };
            let end = append(value)?;
            if count == 0 {
                caret = range.start + end;
            }
        }
        count += 1;
        cursor = hit.end;
        if !all {
            break;
        }
    }
    if count == 0 {
        return Err(NOT_FOUND);
    }
    append(&text[cursor..range.end])?;
    Ok(Change {
        range,
        text: output,
        count,
        caret,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const REGEX: Options = Options {
        regex: true,
        case_sensitive: true,
        whole_word: false,
    };

    #[test]
    fn whole_words_and_bidirectional_wrap_respect_selection_and_utf8() {
        let text = "name Café cafétéria CAFE café café!";
        let first = text.find("Café").unwrap();
        let last = text.rfind("café").unwrap();
        let second = text.find(" café café").unwrap() + 1;
        let a = first..first + "Café".len();
        let b = second..second + "café".len();
        let scope = first..last;
        let whole = Options {
            whole_word: true,
            ..Options::default()
        };
        let find = |selection, previous| {
            locate(text, "café", whole, scope.clone(), selection, previous).unwrap()
        };
        assert_eq!(find(a.clone(), false), b);
        assert_eq!(find(a.clone(), true), b);
        assert_eq!(find(b.clone(), false), a);
        assert_eq!(find(b.clone(), true), a);
        let sensitive = Options {
            case_sensitive: true,
            ..whole
        };
        assert_eq!(locate(text, "café", sensitive, scope, 0..0, false), Ok(b));
    }

    #[test]
    fn scoped_regex_replace_keeps_crlf_and_expands_captures_without_native_mutations() {
        let text = "FROM alpine\r\nFROM rust\r\nFROM ignored\r\n";
        let scope = 0..text.find("FROM ignored").unwrap();
        let change = replace(
            text,
            r"^FROM (?P<image>\w+)$",
            r"$$ $& $1 ${image}",
            REGEX,
            scope.clone(),
            0..0,
            true,
        )
        .unwrap();
        assert_eq!(change.count, 2);
        assert_eq!(change.range, scope);
        assert_eq!(
            change.text,
            "$ FROM alpine alpine alpine\r\n$ FROM rust rust rust\r\n"
        );
        assert_eq!(change.caret, "$ FROM alpine alpine alpine".len());
        let literal = replace(
            text,
            "FROM",
            r"$$ $1\n",
            Options::default(),
            scope,
            13..17,
            false,
        )
        .unwrap();
        assert_eq!(literal.range, 13..17);
        assert_eq!(literal.text, r"$$ $1\n");
    }

    #[test]
    fn invalid_empty_or_excessive_replacements_return_no_partial_edits() {
        let text = "éabc";
        for pattern in ["[", r"^", r"\b"] {
            assert!(locate(text, pattern, REGEX, 0..5, 0..0, false).is_err());
        }
        assert!(replace(text, "abc", "X", REGEX, 1..5, 0..0, true).is_err());
        assert!(replace(text, "abc", "X", REGEX, 0..4, 2..5, false).is_err());
        assert!(replace(text, "abc", "$1", REGEX, 0..5, 2..5, true).is_err());
        let large = "a".repeat(PROJECT_FILE_LIMIT / 2 + 1);
        assert_eq!(
            replace(&large, "(.+)", "$1$1", REGEX, 0..large.len(), 0..0, true).unwrap_err(),
            TOO_LARGE
        );
    }
}
