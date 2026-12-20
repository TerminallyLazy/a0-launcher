use super::*;

pub(in super::super) fn new_file_menu(s: &State) -> El {
    let enabled = can_act(s);
    let intro = if s.ui.settings.project.token.is_empty() {
        "Choose a file type, then select a project folder. Save the new file when you’re ready."
    } else {
        "New files stay in the editor until you save them. If a file already exists, it will open here."
    };
    col()
        .w_full()
        .gap(12.)
        .child(note(intro))
        .child(
            button(
                "developer-new-compose",
                "compose.yaml",
                Style::Normal,
                enabled,
                |s| create(s, "compose"),
            )
            .w_full(),
        )
        .child(note(
            "Start with your Quick run image, ports, environment variables and mounts.",
        ))
        .child(
            button(
                "developer-new-dockerfile",
                "Dockerfile",
                Style::Normal,
                enabled,
                |s| create(s, "dockerfile"),
            )
            .w_full(),
        )
        .child(note("Extend the latest Agent Zero image."))
        .child(row().w_full().child(spacer()).child(button(
            "developer-cancel",
            "Cancel",
            Style::Quiet,
            true,
            dismiss,
        )))
}

fn project_bar(p: &Project, enabled: bool, width: f32) -> El {
    let opened = !p.token.is_empty();
    let mut bar = row()
        .key("developer-project-tools")
        .w_full()
        .gap(7.)
        .center_y();
    if opened && width > 700. {
        bar = bar
            .child(
                label(&p.name, 17., 620., WHITE)
                    .role("heading")
                    .truncate()
                    .shrink(),
            )
            .child(spacer());
    }
    bar.child(button(
        "developer-open",
        "Open project",
        if opened {
            Style::Normal
        } else {
            Style::Primary
        },
        enabled,
        |s| open(s, "folder", None),
    ))
    .child(button(
        "developer-import",
        "Import file",
        Style::Normal,
        enabled,
        |s| open(s, "file", None),
    ))
    .child(button(
        "developer-new",
        "New file",
        Style::Normal,
        enabled,
        |s| show(s, "settings.new", "New Docker file", 440.),
    ))
}

fn file_bar(p: &Project, file: &File, enabled: bool) -> El {
    let choices = p
        .files
        .iter()
        .map(|f| {
            let title = if f.dirty() {
                format!("{}  •", f.name)
            } else {
                f.name.clone()
            };
            (f.name.clone(), title)
        })
        .collect();
    let mut bar = row()
        .key("developer-file-tools")
        .w_full()
        .gap(6.)
        .center_y()
        .child(
            select(
                "developer-files",
                &file.name,
                choices,
                !p.busy,
                |s, name| {
                    let p = &mut s.ui.settings.project;
                    if let Some(i) = p.files.iter().position(|f| f.name == name) {
                        if p.active != i {
                            p.close_search();
                        }
                        p.active = i;
                    }
                },
            )
            .grow(1.)
            .shrink(),
        )
        .child(button(
            "developer-find",
            "Find",
            Style::Quiet,
            !p.busy,
            |s| {
                let p = &mut s.ui.settings.project;
                if p.finding {
                    p.close_search();
                } else {
                    search::open(p)
                }
            },
        ))
        .child(button(
            "developer-export",
            "Export",
            Style::Normal,
            enabled,
            export,
        ));
    if file.dirty() {
        bar = bar.child(button(
            "developer-save",
            "Save",
            Style::Primary,
            enabled,
            save_active,
        ));
    }
    bar
}

fn code_editor(p: &Project, file: &File, h: f32) -> El {
    let index = p.active;
    let editor = rune::text_input(&file.edit, TextStyle::new(13., 430.).mono().lh(20.))
        .key(format!("developer-code-{index}"))
        .label(file.name.clone())
        .w_full()
        .h(h)
        .padding(10.)
        .radius(8.)
        .color(Color::srgb(0xe1e6ef))
        .fill(Color::srgb(0x101215))
        .border(1., Color::srgb(0x353941))
        .focus_ring(1., 0., Color::srgb(0x5086eb))
        .return_inserts_newline(true)
        .code_line_numbers(true)
        .code_padding(6., 0.)
        .code_spacing(0.)
        .code_line_number_color(Color::srgb(0x8793a7))
        .code_gutter_divider(Color::srgb(LINE))
        .spans_shared(file.spans.clone())
        .on_key_preview(preview)
        .on_edit_opt(move |s: &mut State| {
            let p = &mut s.ui.settings.project;
            if p.busy || p.active != index {
                return None;
            }
            p.files.get_mut(index).map(|f| &mut f.edit)
        })
        .on_input_change(move |s: &mut State, _: &mut Tx| {
            let p = &mut s.ui.settings.project;
            if let Some(file) = p.files.get_mut(index) {
                // Edits in the file or its undo stack invalidate the frozen selection.
                p.search.scope = None;
                file.spans = syntax::decorate(&file.kind, &mut file.edit);
                sync_dirty(s);
            }
        });
    if p.busy { editor.inert() } else { editor }
}

fn file_actions(s: &State, p: &Project, file: &File, enabled: bool, width: f32) -> El {
    let mut actions = col().key("developer-actions").w_full().gap(9.);
    if file.kind == "dockerfile" {
        let tag = field(
            s,
            "developer-tag",
            &p.tag,
            "image-name:latest",
            false,
            |s, v| s.ui.settings.project.tag = v,
        );
        actions = actions.child(
            row()
                .w_full()
                .center_y()
                .gap(12.)
                .key("developer-target-tag")
                .child(caption("Image tag"))
                .child(if p.busy { tag.inert() } else { tag }.grow(1.).shrink()),
        );
    }
    let actionable = p.target(Action::Validate).is_some();
    let compose = p.target(Action::Up);
    if !actionable && compose.is_none() {
        return actions;
    }
    let split = width < 565. && actionable && compose.is_some();
    let mut bar = row().w_full().center_y().gap(7.);
    for action in [
        Action::Validate,
        Action::Build,
        Action::Up,
        Action::Stop,
        Action::Logs,
        Action::Down,
    ] {
        if p.target(action).is_none() {
            continue;
        }
        if action == Action::Up && split {
            actions = actions.child(bar.key("developer-validation-buttons"));
            bar = row().w_full().center_y().gap(7.);
        }
        let style = match action {
            Action::Down => Style::Danger,
            Action::Up => Style::Primary,
            _ => Style::Normal,
        };
        bar = bar.child(
            button(
                format!("developer-{}", action.id()),
                action.label(),
                style,
                enabled,
                move |s| action.start(s),
            )
            .px(11.),
        );
    }
    actions = actions.child(bar.key("developer-command-buttons"));
    if let Some(other) = compose
        && other.name != file.name
    {
        actions = actions.child(
            note(format!(
                "Start, Stop, Logs and Take down use {}.",
                other.name
            ))
            .key("developer-other-file"),
        );
    }
    if p.dirty() {
        actions = actions.child(
            note("Docker actions save all edited files in this project first.")
                .key("developer-save-hint"),
        );
    }
    actions
}

fn output(p: &Project, width: f32) -> El {
    let height = (p.output.lines().count() as f32 * 19. + 24.).clamp(78., 270.);
    let out = label(&p.output, 12., 440., if p.failed { RED } else { 0xc4cddc })
        .font(TextStyle::new(12., 440.).mono().lh(19.))
        .w((width - 24.).max(1.))
        .wrap_anywhere()
        .selectable(true);
    let content = col().w_full().padding(12.).child(out);
    col()
        .w_full()
        .gap(7.)
        .child(
            label(
                if p.failed {
                    "Docker reported a problem"
                } else {
                    "Output"
                },
                13.,
                590.,
                if p.failed { RED } else { WHITE },
            )
            .role("status"),
        )
        .child(
            scroll("developer-output", content, width, height)
                .radius(8.)
                .fill(Color::srgb(0x101215)),
        )
}

pub(in super::super) fn view(s: &State, width: f32, height: f32) -> El {
    let p = &s.ui.settings.project;
    let enabled = can_act(s);
    let mut page = col().w_full().gap(12.);
    if p.token.is_empty() {
        page = page.child(panel().gap(14.)
            .child(label("Docker projects", 18., 650., WHITE).role("heading"))
            .child(note("Edit and build Dockerfiles, or start a Compose project. You can also open .dockerignore and .env.example files."))
            .child(project_bar(p, enabled, width)));
    } else {
        if width <= 700. {
            page = page.child(
                label(&p.name, 17., 620., WHITE)
                    .role("heading")
                    .w_full()
                    .truncate(),
            );
        }
        page = page.child(project_bar(p, enabled, width));
        if let Some(file) = p.current() {
            page = page.child(file_bar(p, file, enabled));
            if p.finding {
                page = page.child(search::bar(s));
            }
            let code_h = (height
                - if file.kind == "dockerfile" {
                    303.
                } else {
                    255.
                })
            .clamp(225., 630.);
            page = page
                .child(code_editor(p, file, code_h))
                .child(file_actions(s, p, file, enabled, width));
        } else {
            page = page.child(note("This folder has no supported files. Choose New file to start a Dockerfile or Compose project."));
        }
    }
    if !p.output.is_empty() {
        page = page.child(output(p, width).key("developer-log"));
    }
    let page = page.child(quick::view(s, width, enabled).key("developer-quick"));
    if s.applying_update || s.splash.update["state"] == "installing" {
        page.inert()
    } else {
        page
    }
}

// Keep the Docker editor's two-space tabs and group indentation as a
// single native undo step. Escape returns keyboard focus to the file picker.
fn indent(edit: &mut TextEdit, outdent: bool) -> bool {
    let (a, b) = edit.range();
    let start = edit.text[..a].rfind('\n').map_or(0, |i| i + 1);
    if a == b && !outdent {
        let column = edit.text[start..a].chars().count();
        edit.insert(if column.is_multiple_of(2) { "  " } else { " " });
        return true;
    }
    let end = if b > a && edit.text[..b].ends_with('\n') {
        b
    } else {
        edit.text[b..].find('\n').map_or(edit.text.len(), |i| b + i)
    };
    let mut replacement = String::new();
    for line in edit.text[start..end].split_inclusive('\n') {
        if outdent {
            replacement.push_str(
                line.strip_prefix("  ")
                    .or_else(|| line.strip_prefix([' ', '\t']))
                    .unwrap_or(line),
            );
        } else {
            replacement.push_str("  ");
            replacement.push_str(line);
        }
    }
    if replacement == edit.text[start..end] {
        return false;
    }
    let removed = (end - start).saturating_sub(replacement.len());
    let backward = edit.anchor > edit.focus;
    edit.set_selection(start, end);
    edit.insert(&replacement);
    if a == b {
        let next = a.saturating_sub(removed).max(start);
        edit.set_selection(next, next);
    } else if backward {
        edit.set_selection(start + replacement.len(), start);
    } else {
        edit.set_selection(start, start + replacement.len());
    }
    true
}

fn preview(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if search::shortcut(s, ev, tx) {
        return true;
    }
    let p = &mut s.ui.settings.project;
    if ev.key == Key::Escape && !p.finding {
        tx.focus("developer-files", true);
        return true;
    }
    if p.busy {
        return false;
    }
    let Some(file) = p.files.get_mut(p.active) else {
        return false;
    };
    if ev.key == Key::Tab && !(ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo) {
        if !indent(&mut file.edit, ev.mods.shift) {
            return true;
        }
    } else {
        match lines::command(&mut file.edit, ev) {
            Ok(false) => return false,
            Err(e) => {
                problem(s, e);
                return true;
            }
            Ok(true) => {}
        }
    }
    p.search.scope = None;
    file.spans = syntax::decorate(&file.kind, &mut file.edit);
    sync_dirty(s);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focused_code_shortcuts_route_to_the_editor_without_changing_other_fields() {
        let mut s = State::default();
        let p = &mut s.ui.settings.project;
        p.token = "test".into();
        p.files.push(File::new(
            "Dockerfile",
            "dockerfile",
            "FROM base\nRUN test",
            false,
        ));
        p.reported_dirty = true;
        let mut window = rune::Runtime::new(
            s,
            |s, _| view(s, 584., 590.),
            (584., 590.),
            rune::Env::new(true, 1.),
        );
        window.frame(0.);
        window.update(|_, tx| tx.focus("developer-code-0", true));
        window.frame(0.1);
        for key in ['/', 'l'] {
            let mut event = KeyEvent::from(Key::Command(key));
            event.mods.cmd = true;
            window.key(event.clone());
            window.frame(0.1);
            window.key_up(event);
        }
        assert_eq!(
            window.state.ui.settings.project.files[0].edit.text,
            "# FROM base\nRUN test"
        );
        assert!(window.find("developer-line").is_some());
        window.key(KeyEvent::from(Key::Text("2".into())));
        window.key(KeyEvent::from(Key::Enter));
        window.frame(0.1);
        assert_eq!(
            window.state.ui.settings.project.files[0].edit.focus,
            "# FROM base\n".len()
        );
        assert!(window.find("developer-line").is_none());
    }

    #[test]
    fn tab_is_soft_and_selected_indentation_preserves_line_endings_and_undo() {
        let mut edit = TextEdit::new("é\r\n  value\r\ntail");
        edit.set_selection(2, 2);
        assert!(indent(&mut edit, false));
        assert!(edit.text.starts_with("é \r\n"));
        edit.undo();
        assert_eq!(edit.text, "é\r\n  value\r\ntail");
        edit.set_selection(0, edit.text.find("tail").unwrap());
        assert!(indent(&mut edit, false));
        assert_eq!(edit.selected(), "  é\r\n    value\r\n");
        assert!(indent(&mut edit, true));
        assert_eq!(edit.text, "é\r\n  value\r\ntail");
    }
}
