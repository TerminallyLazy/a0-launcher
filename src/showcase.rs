//! The updateable part of Launcher is a fixed set of illustrated walkthrough
//! slides. Neither URLs nor scripts from the bundle enter the UI.
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::{collections::HashSet, fs, io::Read, path::Path};

pub(crate) const FILES: [&str; 6] = [
    "everything-is-ui.png",
    "plugin-hub-view.png",
    "dox.png",
    "a0-create-plugin-skill.png",
    "timetravel.png",
    "computer-use-poster.png",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Slide {
    id: String,
    pub title: String,
    pub description: String,
    pub media_label: String,
    pub media: String,
    #[serde(skip)]
    pub bytes: Vec<u8>,
}

fn read(path: &Path, max: u64) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    fs::File::open(path)?.take(max + 1).read_to_end(&mut data)?;
    ensure!(
        !data.is_empty() && data.len() <= max as usize,
        "Invalid guide file size"
    );
    Ok(data)
}

// Updated assets are decoded before a candidate replaces the previous bundle.
// For the live view, Rune's image cache handles decode off the UI thread.
pub(crate) fn load(root: &Path) -> Result<Vec<Slide>> {
    let slides = read_slides(root)?;
    for slide in &slides {
        rune::image::png_rgba8(&slide.bytes)
            .ok()
            .context("Invalid walkthrough image")?;
    }
    Ok(slides)
}

pub(crate) fn read_slides(root: &Path) -> Result<Vec<Slide>> {
    let dir = root.join("assets/setup-showcase");
    let mut slides: Vec<Slide> =
        serde_json::from_slice(&read(&dir.join("slides.json"), 16 * 1024)?)?;
    ensure!(slides.len() == FILES.len());
    let (mut ids, mut files) = (HashSet::new(), HashSet::new());
    for slide in &mut slides {
        ensure!(!slide.id.is_empty() && slide.id.len() <= 48 && ids.insert(slide.id.clone()));
        ensure!(
            slide
                .id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        );
        for (line, max) in [
            (&slide.title, 82),
            (&slide.description, 380),
            (&slide.media_label, 220),
        ] {
            ensure!(
                !line.trim().is_empty()
                    && line.chars().count() <= max
                    && !line.chars().any(char::is_control)
            );
        }
        ensure!(FILES.contains(&slide.media.as_str()) && files.insert(slide.media.clone()));
        slide.bytes = read(&dir.join(&slide.media), 4 * 1024 * 1024)?;
        let (info, format) =
            rune::probe_raster_with_format(&slide.bytes, rune::ImageLimits::default())
                .ok()
                .context("Invalid guide artwork")?;
        let [w, h] = info.encoded_size;
        ensure!(
            format == rune::RasterFormat::Png && w <= 3840 && h <= 2160 && w >= 240 && h >= 120
        );
    }
    Ok(slides)
}
