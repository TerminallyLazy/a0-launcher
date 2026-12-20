//! Literal, per-file searching. A replacement uses Rune's normal edit history
//! and cannot enqueue a save or Docker action.
use super::*;

const SEARCH: &str = "developer-search";
const NOT_FOUND: &str = "No matches in this file.";

pub(super) fn open(p: &mut Project) {
    if let Some(file) = p.current() {
        let selected = file.edit.selected();
        if !selected.is_empty() && !selected.contains(['\n', '\r']) {
            p.query = selected.to_owned();
        }
    }
    p.finding = true;
}

pub(in super::super) fn find(s: &mut State, tx: &mut Tx) -> bool {
    let p = &mut s.ui.settings.project;
    if p.current().is_none() || p.busy {
        return false;
    }
    open(p);
    tx.focus(SEARCH, true);
    true
}

fn next(edit: &TextEdit, needle: &str, previous: bool) -> Option<usize> {
    let (start, end) = edit.range();
    if previous {
        edit.text[..start]
            .rfind(needle)
            .or_else(|| edit.text.rfind(needle))
    } else {
        edit.text[end..]
            .find(needle)
            .map(|i| i + end)
            .or_else(|| edit.text.find(needle))
    }
}

fn select(s: &mut State, previous: bool) {
    let p = &mut s.ui.settings.project;
    if p.busy || p.query.is_empty() {
        return;
    }
    let Some(file) = p.files.get_mut(p.active) else {
        return;
    };
    if let Some(i) = next(&file.edit, &p.query, previous) {
        file.edit.set_selection(i, i + p.query.len());
    } else {
        message(s, NOT_FOUND);
    }
}

// Check the result size before allocating. A single short match can occur
// hundreds of thousands of times in a supported project file.
fn substitute(
    edit: &mut TextEdit,
    needle: &str,
    replacement: &str,
    all: bool,
) -> Result<usize, &'static str> {
    if needle.is_empty() || needle == replacement {
        return Ok(0);
    }
    let (first, count) = if all {
        let mut found = edit.text.match_indices(needle);
        let Some((first, _)) = found.next() else {
            return Err(NOT_FOUND);
        };
        (first, 1 + found.count())
    } else if edit.selected() == needle {
        (edit.range().0, 1)
    } else {
        (next(edit, needle, false).ok_or(NOT_FOUND)?, 1)
    };
    let retained = edit.text.len() - needle.len() * count;
    if retained.saturating_add(replacement.len().saturating_mul(count)) > PROJECT_FILE_LIMIT {
        return Err("Replacement would exceed the 1 MiB project file limit.");
    }
    if all {
        let text = edit.text.replace(needle, replacement);
        edit.set_selection(0, edit.text.len());
        edit.insert(&text);
    } else {
        edit.set_selection(first, first + needle.len());
        edit.insert(replacement);
    }
    edit.set_caret(first + replacement.len());
    Ok(count)
}

fn replace(s: &mut State, all: bool) {
    let p = &mut s.ui.settings.project;
    if p.busy || !p.finding || !p.replacing {
        return;
    }
    let Some(file) = p.files.get_mut(p.active) else {
        return;
    };
    match substitute(&mut file.edit, &p.query, &p.replacement, all) {
        Err(NOT_FOUND) => message(s, NOT_FOUND),
        Err(e) => problem(s, e),
        Ok(0) => {}
        Ok(count) => {
            file.spans = syntax::decorate(&file.kind, &mut file.edit);
            sync_dirty(s);
            if all {
                let noun = if count == 1 { "match" } else { "matches" };
                message(s, format!("Replaced {count} {noun}."));
            }
        }
    }
}

pub(super) fn shortcut(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let p = &mut s.ui.settings.project;
    if p.busy {
        return false;
    }
    match ev.key {
        Key::Escape if p.finding => {
            p.finding = false;
            tx.focus(format!("developer-code-{}", p.active), false);
        }
        Key::Command('g') if p.finding => select(s, ev.mods.shift),
        Key::Command('f') if ev.mods.alt => {
            p.replacing = true;
            return find(s, tx);
        }
        Key::Command('h') if !cfg!(target_os = "macos") => {
            p.replacing = true;
            return find(s, tx);
        }
        Key::Enter if ev.mods.shift && tx.focused() == Some(SEARCH) => select(s, true),
        _ => return false,
    };
    true
}

pub(super) fn bar(s: &State) -> El {
    let p = &s.ui.settings.project;
    let enabled = !p.query.is_empty();
    let mut content = col().key("developer-find-bar").w_full().gap(6.).child(
        row()
            .w_full()
            .center_y()
            .gap(6.)
            .child(
                field(s, SEARCH, &p.query, "Find in file", false, |s, v| {
                    s.ui.settings.project.query = v
                })
                .on_key_preview(shortcut)
                .on_submit(|s: &mut State, _: &mut Tx| select(s, false))
                .autofocus()
                .grow(1.)
                .shrink(),
            )
            .child(button(
                "developer-prev",
                "Previous",
                Style::Normal,
                enabled,
                |s| select(s, true),
            ))
            .child(button(
                "developer-next",
                "Next",
                Style::Normal,
                enabled,
                |s| select(s, false),
            ))
            .child(button(
                "developer-replacing",
                "Replace",
                if p.replacing {
                    Style::Selected
                } else {
                    Style::Normal
                },
                true,
                |s| {
                    let p = &mut s.ui.settings.project;
                    p.replacing = !p.replacing;
                },
            ))
            .child(button("developer-done", "Done", Style::Quiet, true, |s| {
                s.ui.settings.project.finding = false
            })),
    );
    if p.replacing {
        let enabled = enabled && p.query != p.replacement;
        content = content.child(
            row()
                .w_full()
                .center_y()
                .gap(6.)
                .key("developer-replace-row")
                .child(
                    field(
                        s,
                        "developer-replacement",
                        &p.replacement,
                        "Replace with",
                        false,
                        |s, v| s.ui.settings.project.replacement = v,
                    )
                    .on_key_preview(shortcut)
                    .on_submit(|s: &mut State, _: &mut Tx| replace(s, false))
                    .grow(1.)
                    .shrink(),
                )
                .child(button(
                    "developer-replace",
                    "Replace next",
                    Style::Normal,
                    enabled,
                    |s| replace(s, false),
                ))
                .child(button(
                    "developer-replace-all",
                    "Replace all",
                    Style::Normal,
                    enabled,
                    |s| replace(s, true),
                )),
        );
    }
    if p.busy { content.inert() } else { content }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replace_uses_active_selection_and_preserves_other_lines_and_undo() {
        let mut f = File::new(
            "compose.yml",
            "compose",
            "café: old\r\n  image: old\r\n",
            true,
        );
        let end = f.edit.text.rfind("old").unwrap();
        f.edit.set_selection(end + 3, end);
        assert_eq!(substitute(&mut f.edit, "old", "新", false), Ok(1));
        assert_eq!(f.edit.text, "café: old\r\n  image: 新\r\n");
        assert_eq!(next(&f.edit, "old", false), Some("café: ".len()));
        f.edit.undo();
        assert!(!f.dirty());
        assert_eq!(substitute(&mut f.edit, "old", "新", true), Ok(2));
        f.spans = syntax::decorate(&f.kind, &mut f.edit);
        assert_eq!(f.edit.text, "café: 新\r\n  image: 新\r\n");
        f.edit.undo();
        assert!(!f.dirty());
    }

    #[test]
    fn editor_buttons_edit_only_the_active_file_and_keep_undo() {
        use rune::{Env, KeyEvent, Runtime};
        let mut s = State::default();
        let project = &mut s.ui.settings.project;
        project.token = "synthetic".into();
        project.name = "Demo".into();
        project
            .files
            .push(File::new("compose.yml", "compose", "image: old\n", true));
        project
            .files
            .push(File::new("Dockerfile", "dockerfile", "FROM old\n", false));
        // A second dirty file keeps the dirty-state latch set without a worker.
        project.reported_dirty = true;
        let mut rt = Runtime::new(
            s,
            |s, _| super::super::view(s, 584., 482.),
            (584., 482.),
            Env::new(true, 1.),
        );
        rt.frame(0.);
        rt.click("developer-find");
        rt.click(SEARCH);
        rt.key(KeyEvent::from(Key::Text("old".into())));
        rt.click("developer-replacing");
        rt.click("developer-replacement");
        rt.key(KeyEvent::from(Key::Text("new".into())));
        rt.click("developer-replace-all");
        let project = &mut rt.state.ui.settings.project;
        assert_eq!(project.files[0].edit.text, "image: new\n");
        assert_eq!(project.files[1].edit.text, "FROM old\n");
        project.files[0].edit.undo();
        assert!(!project.files[0].dirty());
    }

    #[test]
    fn replace_rejects_excessive_growth_without_touching_the_file() {
        let mut edit = TextEdit::new("x".repeat(1025));
        let before = edit.text.clone();
        assert!(substitute(&mut edit, "x", &"y".repeat(1024), true).is_err());
        assert_eq!(edit.text, before);
    }
}
