use super::*;
use rune::Icon;

static OPEN: Icon = Icon {
    name: "a0-open-ui",
    view: 24.,
    body: r#"<path d="M5 19 19 5M6 5h13v13" stroke="currentColor" fill="none" stroke-linecap="round" stroke-width="1.9"/>"#,
};
static PLAY: Icon = Icon {
    name: "a0-start-instance",
    view: 24.,
    body: r#"<path d="M6.5 4 19 12 6.5 20z" stroke="currentColor" fill="none" stroke-linejoin="round" stroke-width="1.9"/>"#,
};
static SEARCH: Icon = Icon {
    name: "a0-search-instances",
    view: 24.,
    body: r#"<path d="M17 10a7 7 0 1 0-14 0 7 7 0 1 0 14 0M15 15l6 6" stroke="currentColor" fill="none" stroke-width="2" stroke-linecap="round"/>"#,
};

fn filters(s: &State, w: f32, counts: [usize; 3]) -> El {
    let model = &s.ui.inventory;
    let stacked = w < 450.;
    let mut group = row()
        .role("group")
        .label("Filter Instances")
        .h(36.)
        .padding(3.)
        .gap(2.)
        .radius(7.)
        .fill(Color::srgb(PANEL))
        .border(1., Color::srgb(LINE));
    for ((scope, name), count) in [
        (Scope::All, "All"),
        (Scope::Local, "Local"),
        (Scope::Remote, "Remote"),
    ]
    .into_iter()
    .zip(counts)
    {
        let selected = scope == model.scope;
        let mut chip = row()
            .key(format!("inventory-filter-{name}"))
            .role("button")
            .label(format!("{name} {count}"))
            .checked(selected)
            .h(30.)
            .px(11.)
            .gap(7.)
            .center()
            .radius(4.)
            .focusable(true)
            .focus_ring(2., 1., Color::srgb(BLUE))
            .on_press(move |s: &mut State, _: &mut Tx| s.ui.inventory.scope = scope)
            .child(label(name, 12.5, 530., if selected { WHITE } else { GRAY }).a11y_hidden())
            .child(label(count.to_string(), 12., 500., 0xadb6c8).a11y_hidden());
        if selected {
            chip = chip.fill(Color::srgb(0x383d47));
        }
        group = group.child(chip.hover(Color::srgb(if selected { 0x414755 } else { 0x292d34 })));
    }
    let search_w = if stacked {
        w
    } else {
        (w - 273.).clamp(152., 248.)
    };
    let mut search = row()
        .size(search_w, 36.)
        .child(
            field(
                s,
                "inventory-search",
                &model.query,
                "Search Instances",
                false,
                |s, value| {
                    s.ui.inventory.query = value;
                },
            )
            .pl(34.)
            .pr(if model.query.is_empty() { 10. } else { 32. }),
        )
        .child(
            icon(&SEARCH, 17.)
                .absolute(11., 9.5)
                .color(Color::srgb(GRAY))
                .inert()
                .a11y_hidden(),
        );
    if !model.query.is_empty() {
        search = search.child(
            button("inventory-clear-search", "×", Style::Quiet, true, |s| {
                s.ui.inventory.query.clear();
            })
            .px(0.)
            .size(26., 26.)
            .absolute(search_w - 31., 5.)
            .label("Clear search"),
        );
    }
    if stacked {
        col().w(w).gap(8.).child(group).child(search)
    } else {
        row()
            .w(w)
            .center_y()
            .child(group)
            .child(spacer())
            .child(search)
    }
}

pub(super) fn clear(s: &mut State) {
    let model = &mut s.ui.inventory;
    model.query.clear();
    model.scope = Scope::All;
}

fn empty(s: &State, w: f32, h: f32, filtered: bool) -> El {
    let mut block = col().size(w, h.max(180.)).center().gap(14.);
    if filtered {
        block = block.child(heading("No matching Instances")).child(button(
            "inventory-reset",
            "Clear filters",
            Style::Normal,
            true,
            clear,
        ));
    } else if s.ui.data["onboarding"].is_null()
        && s.ui.data["containers"].is_null()
        && s.ui.data["remoteInstances"].is_null()
    {
        block = block.child(label("Checking Instances…", 14., 500., GRAY));
    } else {
        let create = versions::can_create(s);
        block = block
            .child(emblem("", "", 60., BLUE))
            .child(heading("No Instances yet"))
            .child(
                label(
                    "Create a local or remote Agent Zero Instance.",
                    14.,
                    420.,
                    GRAY,
                )
                .w(w.min(318.))
                .wrap(),
            )
            .child(
                row()
                    .gap(10.)
                    .child(button(
                        "inventory-first-local",
                        if create {
                            "Create local Instance"
                        } else {
                            "Browse Versions"
                        },
                        Style::Primary,
                        !s.ui.busy,
                        move |s| {
                            if create {
                                navigate(s, "versions.create", Value::Null)
                            } else {
                                go(s, "versions")
                            }
                        },
                    ))
                    .child(button(
                        "inventory-first-remote",
                        "Add remote",
                        Style::Normal,
                        true,
                        |s| remote::open(s, None, false),
                    )),
            );
    }
    block
}

fn meta(value: &str, w: f32) -> El {
    label(value, 13., 430., 0xaeb5c2)
        .w(w)
        .max_lines(2)
        .selectable(true)
}

fn hero(s: &State, item: &Instance<'_>, w: f32, title_h: f32) -> El {
    let color = tone(item.seed(), item.color);
    let ink = art::ink(color);
    let fg = Color::srgb(ink);
    let name_size = if item.name.chars().count() > 14 {
        17.5
    } else {
        20.5
    };
    let inner = w - 36.;
    let badge_w = (item.badge.chars().count() as f32 * 7.4 + 18.).min(inner);
    let stack = !item.badge.is_empty()
        && (badge_w + 20. + item.name.chars().count() as f32 * name_size * 0.57 > inner);
    let name_w = if stack || item.badge.is_empty() {
        inner
    } else {
        inner - badge_w - 12.
    };
    let mut title = if stack {
        col().gap(6.)
    } else {
        row().center_y().gap(12.)
    };
    title = title.w(inner).child(
        label(item.name, name_size, 590., WHITE)
            .w(name_w)
            .max_lines(2),
    );
    if !item.badge.is_empty() {
        title = title.child(
            row()
                .w(badge_w)
                .h(22.)
                .px(6.)
                .center()
                .radius(4.)
                .border(1., Color::srgb(0x34383f))
                .child(label(&item.badge, 11.7, 450., 0xbfc5cf).truncate()),
        );
    }

    let mut top = el()
        .w(w)
        .h(title_h)
        .child(artwork(item.seed(), color, w, 142.).absolute(0., 0.))
        .child(
            row()
                .absolute(18., 18.)
                .center_y()
                .gap(10.)
                .child(
                    row()
                        .size(42., 42.)
                        .center()
                        .radius(10.)
                        .fill(Color::srgb(art::blend(0x13151a, color, 12)))
                        .border(1., fg.alpha(0.25))
                        .child(emblem(item.icon, item.target.favicon(&s.ui.tabs), 24., ink)),
                )
                .child(label(item.target.kind(), 12.5, 540., ink)),
        )
        .child(title.absolute(18., 118.));
    if item.can_open() {
        let target = item.target.clone();
        top = top
            .key(format!("open-hero-{}", item.target.id))
            .role("button")
            .label(format!("Open {}", item.name))
            .focusable(true)
            .radius(10.)
            .focus_ring(2., 0., Color::srgb(BLUE))
            .on_press(move |s: &mut State, _: &mut Tx| actions::open(s, &target, false));
    }
    top
}

fn main_button(
    target: Target,
    name: &str,
    title: &'static str,
    symbol: &'static Icon,
    enabled: bool,
) -> El {
    let mut main = row()
        .key(format!("inventory-{title}-{}", target.id))
        .role("button")
        .label(format!("{title} for {name}"))
        .h(32.)
        .px(10.)
        .center()
        .gap(6.)
        .radius(6.)
        .fill(Color::srgb(0x2b2e35))
        .border(1., Color::srgb(0x3a3e46))
        .focus_ring(2., 1., Color::srgb(BLUE))
        .child(icon(symbol, 16.).color(Color::srgb(WHITE)).a11y_hidden())
        .child(label(title, 12.8, 500., WHITE).a11y_hidden());
    if enabled {
        main = main
            .focusable(true)
            .hover(Color::srgb(0x3b414b))
            .press(Color::srgb(0x24262c))
            .on_press(move |s: &mut State, _: &mut Tx| {
                if title == "Start" {
                    actions::power(s, &target, "startLocalInstance");
                } else {
                    actions::open(s, &target, false);
                }
            });
    } else {
        main = main.disabled(true).opacity(0.55);
    }
    main
}

fn footer(item: &Instance<'_>, w: f32, latest: Option<[u32; 3]>) -> El {
    let mut status = row()
        .center_y()
        .gap(7.)
        .grow(1.)
        .shrink()
        .child(
            el().size(7., 7.)
                .radius(4.)
                .fill(Color::srgb(item.status_color)),
        )
        .child(label(item.status, 12.5, 510., item.status_color).truncate());
    let error = txt(&item.row["health"]["error"]);
    if !error.is_empty() {
        status = status.label(format!("{}. {error}", item.status));
    }
    let menu_target = item.target.clone();
    let update = item.has_update(latest);
    let stacked = update && item.running && w < 296.;
    let mut panel = if stacked {
        col().w(w).py(12.).gap(9.)
    } else {
        row().w(w).h(62.).center_y().gap(6.)
    };
    panel = panel.child(status);
    let mut buttons = row().center_y().gap(6.);
    if stacked {
        buttons = buttons.w(w).child(spacer());
    }
    if update {
        let target = item.target.clone();
        buttons = buttons.child(
            button(
                format!("update-instance-{}", target.id),
                "Update",
                Style::Normal,
                !item.pending,
                move |s| actions::open(s, &target, true),
            )
            .h(32.)
            .px(10.)
            .label(format!("Update {}", item.name)),
        );
    }
    if item.stopping_allowed {
        let target = item.target.clone();
        buttons = buttons.child(
            button(
                format!("stop-instance-{}", target.id),
                "Stop",
                Style::Danger,
                true,
                move |s| actions::power(s, &target, "stopLocalInstance"),
            )
            .h(32.)
            .label(format!("Stop starting {}", item.name)),
        );
    } else if item.running || item.target.remote {
        buttons = buttons.child(main_button(
            item.target.clone(),
            item.name,
            "Open UI",
            &OPEN,
            item.can_open(),
        ));
    } else if !update {
        buttons = buttons.child(main_button(
            item.target.clone(),
            item.name,
            "Start",
            &PLAY,
            !item.pending,
        ));
    }
    let mut dots = row()
        .key(format!("inventory-actions-{}", item.target.id))
        .size(32., 32.)
        .role("button")
        .label(format!("Actions for {}", item.name))
        .radius(6.)
        .center()
        .gap(2.5)
        .focusable(true)
        .focus_ring(2., 1., Color::srgb(BLUE))
        .hover(Color::srgb(0x323740))
        .on_press(move |s: &mut State, _: &mut Tx| actions::menu(s, menu_target.clone()));
    for _ in 0..3 {
        dots = dots.child(el().size(3., 3.).radius(1.5).fill(Color::srgb(GRAY)));
    }
    panel.child(buttons.child(dots))
}

fn title_height(item: &Instance<'_>, w: f32) -> f32 {
    let length = item.name.chars().count() as f32;
    let size = if length > 14. { 17.5 } else { 20.5 };
    let stacked = !item.badge.is_empty()
        && length * size * 0.57 + item.badge.chars().count() as f32 * 7.4 + 38. > w - 36.;
    146. + if length * size * 0.57 > w - 36. {
        25.
    } else {
        0.
    } + if stacked { 28. } else { 0. }
}

fn card(
    s: &State,
    item: &Instance<'_>,
    w: f32,
    latest: Option<[u32; 3]>,
    title_h: f32,
    meta_h: f32,
) -> El {
    let inner = w - 38.;
    let mut details = col().w(inner).min_h(meta_h).gap(3.).py(7.);
    if !item.summary.is_empty() {
        details = details.child(meta(&item.summary, inner));
    }
    if !item.url.is_empty() {
        details = details.child(meta(item.url, inner));
    }
    col()
        .key(format!(
            "inventory-{}-{}",
            item.target.kind(),
            item.target.id
        ))
        .w(w)
        .role("group")
        .label(item.name.to_owned())
        .fill(Color::srgb(PANEL))
        .border(1., Color::srgb(0x343841))
        .radius(12.)
        .hover_border(Color::srgb(0x535969))
        .child(hero(s, item, w - 2., title_h))
        .child(
            col()
                .w(w - 2.)
                .px(18.)
                .child(details)
                .child(spacer())
                .child(el().size(inner, 1.).fill(Color::srgb(0x333741)))
                .child(footer(item, inner, latest)),
        )
}

pub(super) fn visible(s: &State) -> ([usize; 3], Vec<Instance<'_>>) {
    let data = &s.ui.data;
    let model = &s.ui.inventory;
    let query = model.query.to_lowercase();
    let words = query.split_whitespace().collect::<Vec<_>>();
    let mut counts = [0usize; 3];
    let mut shown = Vec::new();
    for (remote, key) in [(false, "containers"), (true, "remoteInstances")] {
        for row in list(&data[key]) {
            if let Some(instance) = Instance::new(data, row, remote)
                && instance.matches(&words)
            {
                counts[0] += 1;
                counts[if remote { 2 } else { 1 }] += 1;
                if model.scope.includes(remote) {
                    shown.push(instance);
                }
            }
        }
    }
    (counts, shown)
}

pub(crate) fn page(s: &State, w: f32, h: f32) -> El {
    let pad = if w < 762. { 16. } else { 24. };
    let inner = (w - pad * 2.).max(1.);
    let gap = if w < 762. { 14. } else { 17. };
    let columns = (((inner + gap) / (268. + gap)).floor() as usize).clamp(1, 6);
    let card_w = (inner - gap * (columns - 1) as f32) / columns as f32;
    let data = &s.ui.data;
    let latest = data::latest(data);
    let (counts, shown) = visible(s);
    let has_items =
        !list(&data["containers"]).is_empty() || !list(&data["remoteInstances"]).is_empty();
    if !has_items {
        return empty(s, inner, h, false).w(w);
    }
    let filters_h = if inner < 450. { 100. } else { 56. };
    let available = (h - filters_h).max(1.);
    let mut grid = col().w(w).px(pad).gap(gap);
    if shown.is_empty() {
        grid = grid.child(empty(s, inner, available, true));
    }
    for (index, chunk) in shown.chunks(columns).enumerate() {
        let title_h = chunk
            .iter()
            .map(|item| title_height(item, card_w - 2.))
            .fold(146f32, f32::max);
        let meta_h = chunk
            .iter()
            .map(|item| {
                let lines = [item.url, &item.summary]
                    .iter()
                    .filter(|v| !v.is_empty())
                    .map(|value| {
                        if value.chars().count() as f32 * 7. > card_w - 38. {
                            2.
                        } else {
                            1.
                        }
                    })
                    .sum::<f32>();
                24. + lines * 18.
            })
            .fold(42f32, f32::max);
        let mut line = row()
            .key(format!("inventory-row-{index}"))
            .w(inner)
            .gap(gap);
        for item in chunk {
            line = line.child(card(s, item, card_w, latest, title_h, meta_h));
        }
        grid = grid.child(line);
    }
    grid = grid.child(el().h(12.));
    col()
        .size(w, h)
        .child(
            row()
                .size(w, filters_h)
                .px(pad)
                .child(filters(s, inner, counts)),
        )
        .child(scroll("inventory-scroll", grid, w, available))
}
