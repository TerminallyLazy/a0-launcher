//! Find and replace in the active project file. The matcher returns one
//! bounded edit so Replace all is a single undoable operation.
use super::*;
use std::ops::Range;
mod matcher;

const SEARCH: &str = "developer-search";
const LINE: &str = "developer-line";
const NOT_FOUND: &str = "No matches found.";

#[derive(Default)]
pub(super) struct Config {
    flags: matcher::Options,
    pub(super) scope: Option<Range<usize>>,
    line: Option<String>,
}

impl Config {
    fn range(&self, edit: &TextEdit) -> Range<usize> {
        self.scope.clone().unwrap_or(0..edit.text.len())
    }
    fn substitute(
        &mut self,
        edit: &mut TextEdit,
        query: &str,
        value: &str,
        all: bool,
    ) -> Result<usize, &'static str> {
        let change = matcher::replace(
            &edit.text,
            query,
            value,
            self.flags,
            self.range(edit),
            selection(edit),
            all,
        )?;
        if edit.text[change.range.clone()] == change.text {
            // A case-insensitive replacement can be a no-op at the current
            // match. Allow the next press to move on to the following match.
            if !all {
                edit.set_caret(change.caret);
            }
            return Ok(0);
        }
        if let Some(scope) = &mut self.scope {
            scope.end = scope.end - change.range.len() + change.text.len();
        }
        edit.undo_group(|edit| {
            edit.set_selection(change.range.start, change.range.end);
            edit.insert(&change.text);
            edit.set_caret(change.caret);
        });
        Ok(change.count)
    }
}

fn selection(edit: &TextEdit) -> Range<usize> {
    let (a, b) = edit.range();
    a..b
}

impl Project {
    pub(in crate::native::settings) fn close_search(&mut self) {
        self.finding = false;
        self.search.scope = None;
        self.search.line = None;
    }
}

pub(super) fn open(p: &mut Project) {
    if p.search.scope.is_none()
        && let Some(file) = p.current()
    {
        let selected = file.edit.selected();
        if !selected.is_empty() && !selected.contains(['\n', '\r']) {
            p.query = selected.to_owned();
        }
    }
    p.search.line = None;
    p.finding = true;
}

pub(in super::super) fn find(s: &mut State, tx: &mut Tx, replace: bool) -> bool {
    let p = &mut s.ui.settings.project;
    if p.current().is_none() || p.busy {
        return false;
    }
    p.replacing |= replace;
    open(p);
    tx.focus(SEARCH, true);
    true
}

fn select(s: &mut State, previous: bool) {
    let p = &mut s.ui.settings.project;
    if p.busy || p.query.is_empty() {
        return;
    }
    let Some(file) = p.files.get_mut(p.active) else {
        return;
    };
    let edit = &mut file.edit;
    match matcher::locate(
        &edit.text,
        &p.query,
        p.search.flags,
        p.search.range(edit),
        selection(edit),
        previous,
    ) {
        Ok(found) => edit.set_selection(found.start, found.end),
        Err(NOT_FOUND) => message(s, NOT_FOUND),
        Err(e) => problem(s, e),
    }
}

fn toggle_scope(s: &mut State) {
    let p = &mut s.ui.settings.project;
    if p.search.scope.take().is_none() {
        p.search.scope = p
            .current()
            .map(|f| selection(&f.edit))
            .filter(|range| !range.is_empty());
    }
}

fn line_number(s: &mut State) {
    let p = &mut s.ui.settings.project;
    if p.busy || p.current().is_none() {
        return;
    }
    p.finding = true;
    p.search.line = Some(String::new());
}

fn jump(s: &mut State, tx: &mut Tx) {
    let p = &mut s.ui.settings.project;
    let Some(number) = p
        .search
        .line
        .as_deref()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|n| *n > 0)
    else {
        return problem(s, "Enter a line number starting at 1.");
    };
    let Some(file) = p.files.get_mut(p.active).filter(|_| !p.busy) else {
        return;
    };
    let mut starts = std::iter::once(0).chain(
        file.edit
            .text
            .match_indices('\n')
            .map(|(offset, _)| offset + 1),
    );
    let Some(offset) = starts.nth(number - 1) else {
        return problem(s, "That line is beyond the end of the file.");
    };
    file.edit.set_caret(offset);
    p.close_search();
    tx.focus(format!("developer-code-{}", p.active), false);
}

fn line_bar(s: &State, value: &str) -> El {
    let submit = row()
        .key("developer-line-go")
        .h(34.)
        .px(14.)
        .center()
        .radius(7.)
        .role("button")
        .label("Go to line")
        .focusable(true)
        .focus_ring(2., 0., Color::srgb(BLUE))
        .fill(Color::srgb(0x315fc7))
        .child(label("Go", 13., 560., WHITE).a11y_hidden())
        .on_press(jump);
    row()
        .key("developer-goto-bar")
        .w_full()
        .gap(6.)
        .center_y()
        .child(
            field(s, LINE, value, "Line number", false, |s, v| {
                s.ui.settings.project.search.line = Some(v)
            })
            .autofocus()
            .on_key_preview(shortcut)
            .on_submit(jump)
            .grow(1.)
            .shrink(),
        )
        .child(submit)
        .child(button(
            "developer-line-done",
            "Cancel",
            Style::Quiet,
            true,
            |s| s.ui.settings.project.close_search(),
        ))
}

fn options(s: &State) -> El {
    let p = &s.ui.settings.project;
    let flags = p.search.flags;
    let scoped = p.search.scope.is_some();
    let available = scoped || p.current().is_some_and(|f| !f.edit.selected().is_empty());
    let choice = |key: &str, title: &str, selected: bool, enabled: bool, apply: fn(&mut State)| {
        button(
            key,
            title,
            if selected {
                Style::Selected
            } else {
                Style::Normal
            },
            enabled,
            apply,
        )
        .checked(selected)
        .px(9.)
        .h(29.)
    };
    row()
        .w_full()
        .gap(6.)
        .center_y()
        .child(choice(
            "developer-match-case",
            "Match case",
            flags.case_sensitive,
            true,
            |s| {
                let f = &mut s.ui.settings.project.search.flags;
                f.case_sensitive = !f.case_sensitive;
            },
        ))
        .child(choice(
            "developer-words",
            "Whole word",
            flags.whole_word,
            true,
            |s| {
                let f = &mut s.ui.settings.project.search.flags;
                f.whole_word = !f.whole_word;
            },
        ))
        .child(
            choice("developer-regex", "Regex", flags.regex, true, |s| {
                let f = &mut s.ui.settings.project.search.flags;
                f.regex = !f.regex;
            })
            .label("Regular expression"),
        )
        .child(choice(
            "developer-in-selection",
            "In selection",
            scoped,
            available,
            toggle_scope,
        ))
        .child(spacer())
        .child(
            button(
                "developer-go-line",
                "Go to line…",
                Style::Quiet,
                true,
                line_number,
            )
            .px(8.)
            .h(29.),
        )
}

fn replace(s: &mut State, all: bool) {
    let p = &mut s.ui.settings.project;
    if p.busy || !p.finding || !p.replacing {
        return;
    }
    let Some(file) = p.files.get_mut(p.active) else {
        return;
    };
    match p
        .search
        .substitute(&mut file.edit, &p.query, &p.replacement, all)
    {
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
            p.close_search();
            tx.focus(format!("developer-code-{}", p.active), false);
        }
        Key::Command('l') => {
            line_number(s);
            tx.focus(LINE, true);
        }
        Key::Command('g' | 'k')
            if !p.query.is_empty()
                && p.search.line.is_none()
                && (ev.key != Key::Command('k') || !cfg!(target_os = "macos")) =>
        {
            select(s, ev.mods.shift)
        }
        Key::Command('f') if ev.mods.alt => {
            return find(s, tx, true);
        }
        Key::Command('h') if !cfg!(target_os = "macos") => {
            return find(s, tx, true);
        }
        Key::Enter if ev.mods.shift && tx.focused() == Some(SEARCH) => select(s, true),
        _ => return false,
    };
    true
}

pub(super) fn bar(s: &State) -> El {
    let p = &s.ui.settings.project;
    if let Some(line) = &p.search.line {
        let bar = line_bar(s, line);
        return if p.busy { bar.inert() } else { bar };
    }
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
                s.ui.settings.project.close_search()
            })),
    );
    content = content.child(options(s));
    if p.replacing {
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
        assert_eq!(
            Config::default().substitute(&mut f.edit, "old", "新", false),
            Ok(1)
        );
        assert_eq!(f.edit.text, "café: old\r\n  image: 新\r\n");
        let hit = matcher::locate(
            &f.edit.text,
            "old",
            matcher::Options::default(),
            0..f.edit.text.len(),
            selection(&f.edit),
            false,
        )
        .unwrap();
        assert_eq!(hit.start, "café: ".len());
        f.edit.undo();
        assert_eq!((f.edit.anchor, f.edit.focus), (end + 3, end));
        assert!(!f.dirty());
        assert_eq!(
            Config::default().substitute(&mut f.edit, "old", "新", true),
            Ok(2)
        );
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
    fn selection_search_survives_replacement_and_line_jump_releases_it() {
        use rune::{Env, Runtime};
        let mut s = State::default();
        let p = &mut s.ui.settings.project;
        let prefix = "FROM base\r\n";
        let target = "RUN echo Café café Cafés\r\n";
        let source = format!("{prefix}{target}RUN echo Café\r\n");
        let mut file = File::new("Dockerfile", "dockerfile", &source, true);
        file.edit
            .set_selection(prefix.len() + target.len(), prefix.len());
        p.files.push(file);
        p.files.push(File::new("compose.yml", "compose", "", false));
        p.reported_dirty = true;
        p.finding = true;
        p.replacing = true;
        p.query = "(Caf)é".into();
        p.replacement = String::from("$1eteria");
        let mut rt = Runtime::new(s, |s, _| bar(s), (530., 130.), Env::new(true, 1.));
        rt.frame(0.);
        for key in [
            "developer-in-selection",
            "developer-regex",
            "developer-match-case",
            "developer-words",
        ] {
            let [x, _, w, _] = rt
                .elements()
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap()
                .rect;
            assert!(x >= 0. && x + w <= 530.);
            rt.click(key);
        }
        rt.click("developer-next");
        assert_eq!(
            rt.state.ui.settings.project.files[0].edit.selected(),
            "Café"
        );
        rt.click("developer-replace-all");
        let changed = "RUN echo Cafeteria café Cafés\r\n";
        let p = &rt.state.ui.settings.project;
        assert_eq!(
            p.files[0].edit.text,
            format!("{prefix}{changed}RUN echo Café\r\n")
        );
        assert_eq!(
            p.search.scope,
            Some(prefix.len()..prefix.len() + changed.len())
        );
        rt.click("developer-go-line");
        rt.frame(0.2);
        rt.click(LINE);
        rt.key(KeyEvent::from(Key::Text("3".into())));
        rt.click("developer-line-go");
        let p = &mut rt.state.ui.settings.project;
        assert!(!p.finding && p.search.scope.is_none());
        assert_eq!(p.files[0].edit.focus, prefix.len() + changed.len());
        p.files[0].edit.undo();
        assert_eq!(p.files[0].edit.text, source);
    }

    #[test]
    fn replace_rejects_excessive_growth_without_touching_the_file() {
        let mut edit = TextEdit::new("x".repeat(1025));
        let before = edit.text.clone();
        assert!(
            Config::default()
                .substitute(&mut edit, "x", &"y".repeat(1024), true)
                .is_err()
        );
        assert_eq!(edit.text, before);
    }
}
