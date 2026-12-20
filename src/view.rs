use crate::{MAIN, State, TITLE, dashboard, native};
use rune::{Color, Cx, El, Image, ImageCache, Tx, Waker, col, el, row, text};
use serde_json::Value;

#[derive(Default)]
pub struct Splash {
    pub error: Option<String>,
    pub status: String,
    pub update: Value,
    pub(crate) logo: Option<Image>,
    wordmark: Option<Image>,
    pub(crate) images: Option<ImageCache>,
}

pub fn setup(s: &mut State, waker: Waker) {
    let images = s.splash.images.insert(ImageCache::new(waker));
    // Keep the original two-line Launcher wordmark.
    // Cache a high-resolution raster once. Rune uses mips for narrower rails.
    s.splash.wordmark = Some(images.svg(
        &include_bytes!("../app/assets/a0-fullDark.svg")[..],
        236.,
        3.,
    ));
    s.splash.logo = Some(images.load(&include_bytes!("../shell/assets/icon.png")[..]));
}

fn button(label: &str, action: &'static str, primary: bool) -> El {
    let base = if primary { 0xebebeb } else { 0x2c2c2c };
    let hover = if primary { 0xffffff } else { 0x393939 };
    let color = if primary { 0x161616 } else { 0xeeeeee };
    row()
        .key(action)
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .h(36.)
        .px(18.)
        .center()
        .radius(6.)
        .fill(Color::srgb(base))
        .hover(Color::srgb(hover))
        .on_press(move |s: &mut State, tx: &mut Tx| {
            if action == "quit" {
                tx.request_quit();
            } else {
                s.invoke_startup(action);
            }
        })
        .child(
            text(label.to_owned())
                .font(rune::tok::type_::BODY)
                .color(Color::srgb(color))
                .a11y_hidden(),
        )
}

fn splash(s: &Splash) -> El {
    let mut body = col()
        .key("startup")
        .w_full()
        .h_full()
        .center()
        .gap(16.)
        .fill(Color::srgb(0x131313));
    if let Some(logo) = &s.logo {
        body = body.child(el().size(78., 78.).pixels(logo.pixels()));
    }
    body = body.child(
        text(TITLE)
            .font(rune::tok::type_::TITLE)
            .color(Color::WHITE),
    );
    if let Some(message) = &s.error {
        return body
            .child(
                text(message.clone())
                    .font(rune::tok::type_::BODY)
                    .color(Color::srgb(0xffc5bd)),
            )
            .child(button("Close", "quit", true));
    }
    let status = s.update["state"].as_str().unwrap_or("");
    let message = match status {
        "checking" | "up-to-date" | "no-release" | "update-available" | "downloading"
        | "downloaded" | "installing" | "error" => s.update["message"].as_str().unwrap_or_default(),
        _ => &s.status,
    };
    if !message.is_empty() {
        body = body.child(
            text(message.to_owned())
                .font(rune::tok::type_::BODY)
                .color(Color::srgb(0xc8c8c8)),
        );
    }
    if status == "downloading"
        && let Some(value) = s.update["progress"].as_f64()
    {
        body = body.child(
            el().size(260., 4.)
                .radius(2.)
                .fill(Color::srgb(0x363636))
                .child(
                    el().size(260. * value.clamp(0., 1.) as f32, 4.)
                        .radius(2.)
                        .fill(Color::WHITE),
                ),
        );
    }
    if s.update["readyToContinue"] == true && status != "installing" {
        let mut actions = row().gap(10.).center().child(button(
            "Continue",
            "continue-after-launcher-update",
            false,
        ));
        if status == "update-available" {
            actions = actions.child(button("Download", "download-launcher-update", true));
        } else if status == "downloaded" {
            actions = actions.child(button(
                s.update["button"].as_str().unwrap_or("Install"),
                "install-launcher-update",
                true,
            ));
        } else if status == "error" {
            actions = actions.child(button("Try again", "check-launcher-update", true));
        }
        body = body.child(actions);
    }
    body
}

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let key = match cx.window_key() {
        None | Some(MAIN) => MAIN,
        // During reattachment the previous parent can render a final frame.
        // Never move the main document into this retiring secondary window.
        Some(window) => match s.document_key(window) {
            Some(key) => key,
            None => return el(),
        },
    }
    .to_string();
    let (w, h) = cx.window_size();
    if s.root.is_none() || !s.documents.contains_key(&key) {
        return splash(&s.splash);
    }
    if key.starts_with("tag-") {
        return native::tag_view(s, &key, w, h);
    }
    let blocked = native::blocking(s, &key);
    let concealed = blocked || native::dragging(s, &key);
    let window = key.clone();
    let bounds_key = format!("layout-{key}-{concealed}-{}", native::active(s).is_empty());
    let mut root = col()
        .key("shell")
        .size(w, h)
        .fill(Color::srgb(0x131313))
        .child(
            el().absolute(0., 0.)
                .size(w, h)
                .key(bounds_key)
                .on_layout_tx(move |s: &mut State, [_, _, w, h], _: &mut Tx| {
                    native::layout(s, &window, w, h)
                }),
        );
    let strip = native::strip_height(s, &key);
    let mut body = el().key("body").size(w, h);
    if strip > 0. {
        body = body.child(native::strip(s, &key, w, h));
    }
    if key == MAIN && native::active(s).is_empty() {
        let rail = dashboard::width(s, &key, w);
        let mut header = 0.;
        let mut home = el().absolute(0., strip).size(w, h - strip);
        if rail > 0. {
            let snapshot = dashboard::snapshot(s);
            home = home.child(dashboard::rail(
                &snapshot,
                s.splash.wordmark.as_ref(),
                rail,
                h - strip,
                cfg!(target_os = "macos")
                    && !cx.system_reduced_transparency()
                    && !cx.system_increased_contrast(),
            ));
            if let Some((bar, height)) = dashboard::toolbar(&snapshot, rail, (w - rail).max(1.)) {
                home = home.child(bar);
                header = height;
            }
        }
        let (pw, ph) = ((w - rail).max(1.), (h - header - strip).max(1.));
        home = home.child(
            el().absolute(rail, header)
                .size(pw, ph)
                .child(native::page(s, pw, ph)),
        );
        body = body.child(home);
    }
    let updating = s.splash.update["state"] == "installing";
    root = root.child(if blocked || updating {
        body.inert()
    } else {
        body
    });
    for (id, tab) in &s.instances {
        if let Some((x, y)) = s
            .instance_origin(&key, id, tab)
            .filter(|(x, y)| *x < w && *y < h)
        {
            root = root.child(
                tab.surface
                    .element(el().key(id.clone()).absolute(x, y).size(w - x, h - y)),
            );
        } else if key == MAIN
            && (tab.pending.is_some()
                || tab.returning.is_some()
                || (!tab.detached && !concealed && !updating && native::loading_first_page(s, id)))
        {
            // Creating the browser consumes pending before the first document
            // loads. Keep the active slot mounted through that gap so the OS
            // does not suspend a provisional load in a hidden webview.
            root = root.child(
                tab.surface.element(
                    el().key(id.clone())
                        .absolute(0., h - 1.)
                        .size(1., 1.)
                        .inert(),
                ),
            );
        }
    }
    root.child(native::feedback(s, &key, w, h))
        .child(native::overlay(s, &key, w, h))
}
