//! Syntax decorations only. Docker remains the authority on validation.
use super::*;
use rune::{Block, Span};
use std::rc::Rc;

pub(super) type Highlight = Rc<[Span]>;

fn key_end(kind: &str, line: &str) -> Option<usize> {
    match kind {
        "dockerfile" => {
            let word = line.split_whitespace().next()?;
            matches!(
                word.to_ascii_uppercase().as_str(),
                "FROM"
                    | "RUN"
                    | "CMD"
                    | "LABEL"
                    | "MAINTAINER"
                    | "EXPOSE"
                    | "ENV"
                    | "ADD"
                    | "COPY"
                    | "ENTRYPOINT"
                    | "VOLUME"
                    | "USER"
                    | "WORKDIR"
                    | "ARG"
                    | "ONBUILD"
                    | "STOPSIGNAL"
                    | "HEALTHCHECK"
                    | "SHELL"
            )
            .then_some(word.len())
        }
        "compose" => {
            let (key, rest) = line.split_once(':')?;
            if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
                return None;
            }
            Some(key.trim_end().len())
        }
        "env_example" => line.find('='),
        _ => None,
    }
}

pub(super) fn decorate(kind: &str, edit: &mut TextEdit) -> Highlight {
    // Keep large files editable without allocating a decoration for every line.
    let source = &edit.text;
    let mut highlights = Vec::new();
    let mut offset = 0;
    let mut lines = 1;
    for chunk in source.split_inclusive('\n') {
        if chunk.ends_with('\n') {
            lines += 1;
        }
        let raw = chunk.trim_end();
        let mut body = raw.trim_start();
        if kind == "compose"
            && let Some(item) = body.strip_prefix("- ")
        {
            body = item.trim_start();
        }
        let end = offset + raw.len();
        offset += chunk.len();
        if body.is_empty() || highlights.len() >= 4096 {
            continue;
        }
        let mut start = end - body.len();
        if body.starts_with('#') {
            highlights.push(Span::new(start, end).color(Color::srgb(0x8f9caa)));
            continue;
        }
        if let Some(n) = key_end(kind, body).filter(|n| *n > 0) {
            let color = if kind == "dockerfile" { 0xd9afff } else { BLUE };
            highlights.push(Span::new(start, start + n).color(Color::srgb(color)));
            start += n;
        }
        let mut quote = None;
        let mut escaped = false;
        for (i, ch) in source[start..end].char_indices() {
            let at = start + i;
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if let Some((open, begin)) = quote {
                if ch == open {
                    highlights.push(Span::new(begin, at + 1).color(Color::srgb(0x9ed8b5)));
                    quote = None;
                }
            } else if ch == '"' || ch == '\'' {
                quote = Some((ch, at));
            } else if ch == '#' && at > 0 && source.as_bytes()[at - 1].is_ascii_whitespace() {
                highlights.push(Span::new(at, end).color(Color::srgb(0x8f9caa)));
                break;
            }
            if highlights.len() >= 4096 {
                break;
            }
        }
    }
    // Plain input avoids rich clipboard formatting. Code blocks supply the
    // line-number gutter, tracking newlines through inserts and undo.
    if lines <= 8192 {
        edit.set_blocks(vec![Block::Code; lines]);
    } else if !edit.blocks().is_empty() && edit.blocks()[0] == Block::Code {
        edit.set_blocks(Vec::new());
    }
    highlights.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decorations_preserve_code_with_unicode_and_windows_line_endings() {
        let source = "# Compose\r\nservices:\r\n  café:\r\n    image: \"a0:dev\" # 世界\r\n";
        let mut input = TextEdit::new(source);
        let spans = decorate("compose", &mut input);
        assert_eq!(spans.len(), 6);
        assert_eq!(input.text, source);
        assert!(!input.is_rich());
    }
}
