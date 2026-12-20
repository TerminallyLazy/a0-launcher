use super::*;

#[derive(Default)]
pub(super) struct Appearance {
    color: String,
    // None selects the uploaded image. The empty preset selects the favicon.
    preset: Option<String>,
    upload: String,
    choosing: bool,
}

impl Appearance {
    fn icon(&self) -> &str {
        self.preset.as_deref().unwrap_or(&self.upload)
    }
}

pub(super) fn open(s: &mut State, target: Target) {
    let Some(item) = target.resolve(&s.ui.data) else {
        return unavailable(s);
    };
    let mut draft = Appearance {
        color: item.color.to_owned(),
        ..Appearance::default()
    };
    if item.icon.starts_with("data:image/") {
        draft.upload = item.icon.to_owned();
    } else {
        draft.preset = Some(item.icon.to_owned());
    }
    begin(
        s,
        "inventory.appearance",
        "Instance colour and icon",
        508.,
        target,
    );
    s.ui.inventory.form.appearance = draft;
}

fn choose(s: &mut State) {
    let model = &mut s.ui.inventory;
    if model.form.appearance.choosing || model.form.saving {
        return;
    }
    model.form.appearance.choosing = true;
    let epoch = model.epoch;
    call(s, "chooseInstanceIcon", json!({}), move |s, result| {
        if epoch != s.ui.inventory.epoch {
            return;
        }
        let draft = &mut s.ui.inventory.form.appearance;
        draft.choosing = false;
        match result {
            Ok(reply) if reply.is_null() => {}
            Ok(reply) => match art::thumbnail(txt(&reply["dataUrl"])) {
                Some(icon) => {
                    draft.upload = icon;
                    draft.preset = None;
                }
                None => problem(
                    s,
                    "Could not read this image. Choose a smaller PNG, JPEG, GIF, WebP, ICO or SVG file.",
                ),
            },
            Err(error) => problem(s, error),
        }
    })
}

fn tile(
    id: &str,
    title: &str,
    active: bool,
    side: f32,
    choose: impl Fn(&mut State) + 'static,
) -> El {
    row()
        .key(id.to_owned())
        .role("button")
        .label(title.to_owned())
        .checked(active)
        .size(side, side)
        .focusable(true)
        .focus_ring(2., 1., Color::srgb(BLUE))
        .center()
        .radius(9.)
        .fill(Color::srgb(if active { 0x2f3c51 } else { 0x22252b }))
        .border(1., Color::srgb(if active { BLUE } else { 0x343740 }))
        .hover(Color::srgb(0x3b414a))
        .on_press(move |s: &mut State, _: &mut Tx| choose(s))
}

fn palette(color: &str, w: f32) -> El {
    let side = ((w - 7. * 6.) / 8.).min(45.);
    let gap = (w - 8. * side) / 7.;
    let mut grid = row().w(w).center_y().gap(gap);
    for (id, title, rgb) in art::COLORS {
        let swatch = if id.is_empty() {
            label("A", 14., 650., WHITE).a11y_hidden()
        } else {
            el().size(side * 0.62, side * 0.62)
                .radius(side / 2.)
                .fill(Color::srgb(rgb))
        };
        grid = grid.child(
            tile(
                &format!("inventory-color-{id}"),
                title,
                color == id,
                side,
                move |s| {
                    s.ui.inventory.form.appearance.color = id.into();
                },
            )
            .child(swatch),
        );
    }
    grid
}

fn icon_grid(draft: &Appearance, favicon: &str, accent: u32, w: f32) -> El {
    let mut grid = col().w(w).gap(7.);
    let columns = if w < 375. { 6 } else { 8 };
    let side = ((w - (columns - 1) as f32 * 7.) / columns as f32).min(47.);
    let gap = (w - side * columns as f32) / (columns - 1) as f32;
    let mut line = row().w(w).gap(gap);
    let presets = art::ICONS
        .iter()
        .map(|&(id, title, _)| (Some(id), title, id));
    let upload =
        (!draft.upload.is_empty()).then_some((None, "Uploaded image", draft.upload.as_str()));
    for (index, (preset, title, image)) in presets.chain(upload).enumerate() {
        if index > 0 && index % columns == 0 {
            grid = grid.child(line);
            line = row().w(w).gap(gap);
        }
        let active = draft.preset.as_deref() == preset;
        line = line.child(
            tile(
                &format!("inventory-icon-{}", preset.unwrap_or("uploaded")),
                title,
                active,
                side,
                move |s| {
                    s.ui.inventory.form.appearance.preset = preset.map(str::to_owned);
                },
            )
            .child(emblem(
                image,
                favicon,
                22.,
                if active { accent } else { WHITE },
            )),
        );
    }
    grid.child(line)
}

fn channel(w: f32, title: &str, shift: u32, rgb: u32) -> El {
    let clear = rgb & !(255 << shift);
    let full = clear | (255 << shift);
    let value = (rgb >> shift) & 255;
    let track = w - 56.;
    let offset = (track - 12.) * value as f32 / 255.;
    row()
        .w(w)
        .center_y()
        .gap(6.)
        .child(label(title, 12., 520., GRAY).w(14.))
        .child(
            el().key(format!("inventory-channel-{shift}"))
                .size(track, 20.)
                .child(
                    el().absolute(0., 6.)
                        .size(track, 8.)
                        .radius(4.)
                        .linear_gradient(
                            std::f32::consts::FRAC_PI_2,
                            [(0., Color::srgb(clear)), (1., Color::srgb(full))],
                        ),
                )
                .child(
                    el().absolute(offset, 4.)
                        .size(12., 12.)
                        .radius(6.)
                        .fill(Color::srgb(rgb))
                        .border(2., Color::WHITE),
                )
                .on_drag(move |s: &mut State, drag: &mut rune::Drag, _: &mut Tx| {
                    if drag.cancelled() {
                        return;
                    }
                    let fraction = ((drag.x - 6.) / (drag.w - 12.).max(1.)).clamp(0., 1.);
                    let component = (fraction * 255.).round() as u32;
                    s.ui.inventory.form.appearance.color =
                        format!("#{:06x}", clear | (component << shift));
                }),
        )
        .child(label(value.to_string(), 12., 500., GRAY).w(30.))
}

pub(super) fn dialog(s: &State, w: f32) -> El {
    let form = &s.ui.inventory.form;
    let draft = &form.appearance;
    let Some(item) = form.target.resolve(&s.ui.data) else {
        return col()
            .gap(16.)
            .child(note("This Instance is no longer available."))
            .child(cancel(s));
    };
    let color = tone(item.seed(), &draft.color);
    let accent = art::ink(color);
    let favicon = form.target.favicon(&s.ui.tabs);
    let icon_name = art::ICONS
        .iter()
        .find(|t| t.0 == draft.icon())
        .map_or("Custom image", |t| t.1);
    let preset = art::COLORS.iter().find(|t| t.0 == draft.color);
    let valid = preset.is_some() || art::custom(&draft.color).is_some();
    let enabled = !form.saving && !draft.choosing;
    let mut page = col()
        .w(w)
        .gap(12.)
        .child(
            row()
                .w(w)
                .center_y()
                .gap(14.)
                .radius(10.)
                .padding(13.)
                .fill(Color::srgb(art::blend(PANEL, color, 12)))
                .child(
                    row()
                        .size(46., 46.)
                        .center()
                        .radius(10.)
                        .fill(Color::srgb(BG))
                        .child(emblem(draft.icon(), favicon, 26., accent)),
                )
                .child(
                    col()
                        .gap(3.)
                        .grow(1.)
                        .shrink()
                        .child(label(item.name, 16., 590., WHITE).truncate())
                        .child(label(
                            format!(
                                "{} · {}",
                                preset.map_or("Custom colour", |p| p.1),
                                icon_name
                            ),
                            13.,
                            490.,
                            accent,
                        )),
                ),
        )
        .child(subheading("Colour"))
        .child(palette(&draft.color, w))
        .child(
            row()
                .w(w)
                .center_y()
                .gap(14.)
                .child(
                    col()
                        .w(w - 130.)
                        .gap(3.)
                        .child(channel(w - 130., "R", 16, color))
                        .child(channel(w - 130., "G", 8, color))
                        .child(channel(w - 130., "B", 0, color)),
                )
                .child(
                    col()
                        .gap(5.)
                        .w(116.)
                        .child(label("Custom hex", 12., 500., GRAY))
                        .child(
                            field(
                                s,
                                "inventory-hex",
                                if preset.is_some() { "" } else { &draft.color },
                                &format!("#{color:06x}"),
                                false,
                                |s, value| {
                                    s.ui.inventory.form.appearance.color = value.trim().to_owned();
                                },
                            )
                            .label("Custom colour in hex"),
                        ),
                ),
        );
    if !valid {
        page = page.child(label(
            "Enter a colour in the form #RRGGBB.",
            12.5,
            480.,
            RED,
        ));
    }
    page.child(
        row()
            .w(w)
            .center_y()
            .child(subheading("Icon"))
            .child(spacer())
            .child(button(
                "inventory-upload",
                if draft.upload.is_empty() {
                    "Choose image…"
                } else {
                    "Replace image…"
                },
                Style::Normal,
                enabled,
                choose,
            )),
    )
    .child(icon_grid(draft, favicon, accent, w))
    .child(
        row()
            .w(w)
            .gap(8.)
            .child(spacer())
            .child(cancel(s))
            .child(button(
                "inventory-save",
                "Save",
                Style::Primary,
                enabled && valid && !item.deleting,
                |s| {
                    let form = &s.ui.inventory.form;
                    let mut body = form.target.body();
                    body["color"] = form.appearance.color.clone().into();
                    body["icon"] = form.appearance.icon().into();
                    let action = if form.target.remote {
                        "setRemoteInstanceAppearance"
                    } else {
                        "setLocalInstanceAppearance"
                    };
                    save(s, action, body);
                },
            )),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previewing_a_preset_does_not_discard_the_uploaded_icon() {
        let mut s = State::default();
        let png = rune::image::encode_png_rgba8(1, 1, &[50, 100, 150, 255]).unwrap();
        use base64::{Engine, engine::general_purpose::STANDARD};
        let data = format!("data:image/png;base64,{}", STANDARD.encode(png));
        let row = json!({"containerId":"src","instanceIcon":data});
        s.ui.data = json!({"containers":[row]});
        open(&mut s, Target::from_body(&row).unwrap());
        let mut ui = rune::Runtime::new(
            s,
            |s, _| icon_grid(&s.ui.inventory.form.appearance, "", WHITE, 470.),
            (470., 200.),
            rune::Env::new(true, 1.),
        );
        ui.frame(0.);
        ui.click("inventory-icon-language");
        assert_eq!(ui.state.ui.inventory.form.appearance.icon(), "language");
        ui.click("inventory-icon-uploaded");
        assert_eq!(ui.state.ui.inventory.form.appearance.icon(), data);
        ui.click("inventory-icon-");
        assert_eq!(ui.state.ui.inventory.form.appearance.icon(), "");
    }
}
