//! Dockerfiles, Compose, .dockerignore and environment files all use # comments.
use super::*;
use rune::{Chord, ChordKey, ChordMod};

enum Action {
    Comment,
    Delete,
    Duplicate,
    Up,
    Down,
}

fn shortcut(ev: &KeyEvent) -> Option<Action> {
    use ChordKey::{Char, Down, Up};
    use ChordMod::{Alt, Primary, Shift};
    let d = Chord::new(Char('d')).with(Primary);
    [
        (d, Action::Delete),
        (d.with(Shift), Action::Duplicate),
        (Chord::new(Char('/')).with(Primary), Action::Comment),
        (Chord::new(Up).with(Alt), Action::Up),
        (Chord::new(Down).with(Alt), Action::Down),
    ]
    .into_iter()
    .find_map(|(chord, action)| chord.matches(ev).then_some(action))
}

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |i| i + 1)
}

fn after_line(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |i| at + i + 1)
}

// Keep terminators attached to their row, even when swapping with an
// unterminated last line or moving between LF and CRLF rows.
fn body_end(text: &str, after: usize) -> usize {
    let prefix = &text[..after];
    prefix
        .strip_suffix("\r\n")
        .or_else(|| prefix.strip_suffix('\n'))
        .map_or(after, str::len)
}

fn toggle(block: &str, start: usize, selection: &mut [usize; 2]) -> String {
    let blank = block.trim().is_empty();
    let remove = !blank
        && block.lines().all(|line| {
            let line = line.trim_start_matches([' ', '\t']);
            line.trim().is_empty() || line.starts_with('#')
        });
    let mut out = String::with_capacity(block.len());
    for (i, line) in block.split('\n').enumerate() {
        if i != 0 {
            out.push('\n');
        }
        let body = line.trim_start_matches([' ', '\t']);
        if !blank && body.trim().is_empty() {
            out.push_str(line);
            continue;
        }
        out.push_str(&line[..line.len() - body.len()]);
        let mark = start + out.len();
        let cut = if remove {
            if body.starts_with("# ") { 2 } else { 1 }
        } else {
            0
        };
        let prefix = if remove { "" } else { "# " };
        for offset in selection.iter_mut() {
            if *offset >= mark {
                *offset = offset.saturating_sub(cut).max(mark) + prefix.len();
            }
        }
        out.push_str(prefix);
        out.push_str(&body[cut..]);
    }
    out
}

pub(super) fn command(edit: &mut TextEdit, ev: &KeyEvent) -> Result<bool, &'static str> {
    let Some(action) = shortcut(ev) else {
        return Ok(false);
    };
    if edit.preedit().is_some() {
        return Ok(false);
    }
    if edit.has_extra_carets() {
        return Err("Use a single selection for line commands.");
    }
    let text = &edit.text;
    let (a, b) = edit.range();
    let start = line_start(text, a);
    let through_eol = b > a && text[..b].ends_with('\n');
    let after = if through_eol { b } else { after_line(text, b) };
    let end = if after == start {
        start
    } else {
        body_end(text, after)
    };
    // Rune byte offsets may sit between the two bytes of a CRLF.
    let a = a.min(end);
    let b = if through_eol { b } else { b.min(end) };
    let block = &text[start..end];
    let mut selection = [a, b];
    let (range, replacement) = match action {
        Action::Comment => (start..end, toggle(block, start, &mut selection)),
        Action::Delete => {
            let from = if after == end {
                body_end(text, start)
            } else {
                start
            };
            selection = [from; 2];
            (from..after, String::new())
        }
        Action::Duplicate => {
            let sep = if after > end {
                &text[end..after]
            } else if start > 0 {
                &text[body_end(text, start)..start]
            } else if block.contains("\r\n") {
                "\r\n"
            } else {
                "\n"
            };
            let copy = format!("{sep}{block}");
            selection = [a + copy.len(), b + copy.len()];
            (end..end, copy)
        }
        Action::Up if start > 0 && start < text.len() => {
            let prev_end = body_end(text, start);
            let prev = line_start(text, prev_end);
            let sep = &text[prev_end..start];
            selection = [
                prev + (a - start),
                prev + (b.min(end) - start) + if through_eol { sep.len() } else { 0 },
            ];
            (prev..end, format!("{block}{sep}{}", &text[prev..prev_end]))
        }
        Action::Down if after < text.len() => {
            let next_after = after_line(text, after);
            let next_end = body_end(text, next_after);
            let shift = next_end - end;
            selection = [a + shift, if through_eol { next_after } else { b + shift }];
            (
                start..next_end,
                format!("{}{}{block}", &text[after..next_end], &text[end..after]),
            )
        }
        _ => return Ok(true),
    };
    if text.len() - range.len() + replacement.len() > PROJECT_FILE_LIMIT {
        return Err("This edit would exceed the 1 MiB project file limit.");
    }
    if edit.anchor > edit.focus {
        selection.reverse();
    }
    edit.undo_group(|edit| {
        edit.set_selection(range.start, range.end);
        edit.insert(&replacement);
        edit.set_selection(selection[0], selection[1]);
    });
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key: Key, shift: bool) -> KeyEvent {
        let mut ev = KeyEvent::from(key);
        ev.mods.cmd = matches!(ev.key, Key::Command(_));
        ev.mods.alt = matches!(ev.key, Key::Up | Key::Down);
        ev.mods.shift = shift;
        ev
    }

    #[test]
    fn comment_keeps_indentation_reverse_selection_and_undo() {
        let original = "  名\r\n\r\n\té\r\ntail";
        let mut edit = TextEdit::new(original);
        let last = original.find("tail").unwrap();
        edit.set_selection(last, 0);
        let toggle = key(Key::Command('/'), false);
        assert_eq!(command(&mut edit, &toggle), Ok(true));
        assert_eq!(edit.text, "  # 名\r\n\r\n\t# é\r\ntail");
        assert_eq!((edit.anchor, edit.focus), (last + 4, 0));
        edit.undo();
        assert_eq!(edit.text, original);
        assert_eq!((edit.anchor, edit.focus), (last, 0));
        edit.redo();
        command(&mut edit, &toggle).unwrap();
        assert_eq!(edit.text, original);
        assert_eq!((edit.anchor, edit.focus), (last, 0));
    }

    #[test]
    fn move_preserves_selected_rows_and_unterminated_final_line() {
        let mut edit = TextEdit::new("a\r\nβ\r\n🐳");
        edit.set_selection("a\r\nβ\r\n".len(), 0);
        command(&mut edit, &key(Key::Down, false)).unwrap();
        assert_eq!(edit.text, "🐳\r\na\r\nβ");
        assert_eq!(edit.selected(), "a\r\nβ");
        assert!(edit.anchor > edit.focus);
        command(&mut edit, &key(Key::Up, false)).unwrap();
        assert_eq!(edit.text, "a\r\nβ\r\n🐳");
        assert_eq!(edit.selected(), "a\r\nβ");
        edit.undo();
        assert_eq!(edit.text, "🐳\r\na\r\nβ");
    }

    #[test]
    fn moving_a_caret_inside_crlf_keeps_it_collapsed() {
        let mut edit = TextEdit::new("α\nb\r\nc");
        let at = "α\nb\r".len();
        edit.set_selection(at, at);
        command(&mut edit, &key(Key::Up, false)).unwrap();
        assert_eq!(edit.text, "b\nα\r\nc");
        assert_eq!(edit.range(), (1, 1));
        command(&mut edit, &key(Key::Down, false)).unwrap();
        assert_eq!(edit.text, "α\nb\r\nc");
        assert_eq!(edit.range(), (at - 1, at - 1));
    }

    #[test]
    fn duplicate_and_delete_use_whole_rows_and_preserve_crlf() {
        let mut edit = TextEdit::new("x\r\né");
        let end = edit.text.len();
        edit.set_selection(end, end);
        command(&mut edit, &key(Key::Command('d'), true)).unwrap();
        assert_eq!(edit.text, "x\r\né\r\né");
        assert_eq!(edit.range(), (edit.text.len(), edit.text.len()));
        command(&mut edit, &key(Key::Command('d'), false)).unwrap();
        assert_eq!(edit.text, "x\r\né");
        edit.undo();
        assert_eq!(edit.text, "x\r\né\r\né");
        edit.set_selection(0, end + 2);
        command(&mut edit, &key(Key::Command('d'), false)).unwrap();
        assert_eq!(edit.text, "é");
    }

    #[test]
    fn reject_growth_and_leave_typing_and_navigation_alone() {
        let mut edit = TextEdit::new("x".repeat(PROJECT_FILE_LIMIT));
        edit.set_selection(1, 0);
        for ev in [
            Key::Up.into(),
            key(Key::Down, true),
            Key::Text("d".into()).into(),
            Key::Text("/".into()).into(),
        ] {
            assert_eq!(command(&mut edit, &ev), Ok(false));
        }
        for ev in [key(Key::Command('d'), true), key(Key::Command('/'), false)] {
            assert!(command(&mut edit, &ev).is_err());
        }
        assert_eq!(edit.text.len(), PROJECT_FILE_LIMIT);
        assert_eq!((edit.anchor, edit.focus), (1, 0));
        assert_eq!(edit.history_len(), (0, 0));
    }
}
