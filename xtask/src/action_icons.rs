//! The action list icons: white, one colour, on transparent, as Elgato's plugin guidelines ask.

use std::path::Path;

use anyhow::{Context as _, Result};

pub const ACTION_ICON_DIR: &str = "imgs/actions";

/// The box a drawn icon is designed in, in px at 1x.
const BOX: u32 = 20;
const WHITE: &str = "#ffffff";

enum Art {
    /// Line art in a 20 px box: white strokes on no fill.
    Drawn(&'static str),
}

const INSTRUMENT: &str =
    r#"<circle cx="10" cy="10" r="7.5"/><path d="M2.5 10.5H17.5M6 8H8.5L10 9.5L11.5 8H14"/>"#;
const MODE: &str = r#"<path d="M10 2.5L17 6L10 9.5L3 6Z"/><path d="M3 10L10 13.5L17 10"/><path d="M3 14L10 17.5L17 14"/>"#;
const PIN: &str = r#"<path d="M10 18S4 12.5 4 8a6 6 0 1 1 12 0c0 4.5-6 10-6 10z"/><circle cx="10" cy="8" r="2"/>"#;
const PERSON: &str = r#"<circle cx="10" cy="5.5" r="2.6"/><path d="M4.5 17.5v-2.5a5.5 4.6 0 0 1 11 0v2.5z"/>"#;
const SHIP: &str = r#"<path d="M10 1.5l1.7 5 5.4 3.7v2.9l-5.4-1.6v3.7l1.6 1.7v1.6L10 17.3l-3.3 1.2v-1.6l1.6-1.7v-3.7L2.9 13.1V10.2l5.4-3.7z" fill="white" stroke="none"/>"#;
const FLAG: &str = r#"<path d="M5 18V2.5M5 3.5H15L12.5 7L15 10.5H5"/>"#;
const STAR: &str = r#"<circle cx="10" cy="10" r="8" stroke-dasharray="2 2.2"/><path d="M10 4.5l1.3 4.2 4.2 1.3-4.2 1.3L10 15.5l-1.3-4.2L4.5 10l4.2-1.3z" fill="white" stroke="none"/>"#;

/// Each manifest action's icon: Voidglass original variants, boost = ))) brackets.
const ICONS: [(&str, Art); 22] = [
    ("trigger", Art::Drawn(r#"<rect x="3" y="3" width="14" height="14" rx="3"/><circle cx="10" cy="10" r="3" fill="white" stroke="none"/>"#)),
    ("state-toggle", Art::Drawn(r#"<rect x="2" y="6" width="16" height="8" rx="4"/><circle cx="14" cy="10" r="2.2" fill="white" stroke="none"/>"#)),
    ("gauge", Art::Drawn(r#"<path d="M3 14.5A7 7 0 0 1 17 14.5"/><path d="M10 14.5L13.5 9.5"/><circle cx="10" cy="14.5" r="1.4" fill="white" stroke="none"/>"#)),
    ("boost", Art::Drawn(r#"<path d="M3 4c3 2 3 10 0 12M8 4c3 2 3 10 0 12M13 4c3 2 3 10 0 12"/>"#)),
    ("master-mode", Art::Drawn(MODE)),
    ("operator-mode", Art::Drawn(r#"<path d="M4 8.3l1-3.7 1.2 3.7V16H4z"/><path d="M9 7.1L10 2.5l1 4.6V16.3H9z"/><path d="M13.8 8.3l1-3.7 1.2 3.7V16h-2.2z"/>"#)),
    ("quantum-drive", Art::Drawn(r#"<circle cx="10" cy="10" r="7.5"/><path d="M10 4.4l2.8 5.6L10 15.6 7.2 10z" fill="white" stroke="none"/>"#)),
    ("navigation", Art::Drawn(PIN)),
    ("mission", Art::Drawn(FLAG)),
    ("flight-instrument", Art::Drawn(INSTRUMENT)),
    ("pilot", Art::Drawn(PERSON)),
    ("ship-status", Art::Drawn(SHIP)),
    ("page-nav", Art::Drawn(r#"<path d="M2.5 16.5V5.5H8.5L10 7.5H17.5V16.5Z"/><path d="M7.5 12H12.5M10.5 10L12.5 12L10.5 14"/>"#)),
    ("annunciator", Art::Drawn(r#"<rect x="2.5" y="4.5" width="15" height="11" rx="2"/><path d="M6 8.5H14M6 11.5H11"/>"#)),
    ("status", Art::Drawn(STAR)),
    ("encoder-master-mode", Art::Drawn(concat!(r#"<path d="M10 1.8L15.5 4.5L10 7.2L4.5 4.5Z"/><path d="M4.5 7.8L10 10.5L15.5 7.8"/>"#, r#"<path d="M2.8 14.4a7.4 7.4 0 0 0 14.4 0"/><path d="M10 17.4v-2.1"/><circle cx="10" cy="15.2" r="0.9" fill="white" stroke="none"/>"#))),
    ("encoder-instruments", Art::Drawn(concat!(r#"<circle cx="10" cy="6.8" r="5"/><path d="M5 7.2h3l1-1.2 1 1.2h5"/>"#, r#"<path d="M2.8 14.4a7.4 7.4 0 0 0 14.4 0"/><path d="M10 17.4v-2.1"/><circle cx="10" cy="15.2" r="0.9" fill="white" stroke="none"/>"#))),
    ("encoder-navigation", Art::Drawn(concat!(r#"<path d="M10 12.5S5.8 8.6 5.8 5.4a4.2 4.2 0 1 1 8.4 0c0 3.2-4.2 7.1-4.2 7.1z"/><circle cx="10" cy="5.4" r="1.4"/>"#, r#"<path d="M2.8 14.4a7.4 7.4 0 0 0 14.4 0"/><path d="M10 17.4v-2.1"/><circle cx="10" cy="15.2" r="0.9" fill="white" stroke="none"/>"#))),
    ("encoder-game", Art::Drawn(concat!(r#"<circle cx="10" cy="6.8" r="5.4" stroke-dasharray="1.6 1.8"/><path d="M10 3.2l.9 2.7 2.7.9-2.7.9L10 10.4l-.9-2.7-2.7-.9 2.7-.9z" fill="white" stroke="none"/>"#, r#"<path d="M2.8 14.4a7.4 7.4 0 0 0 14.4 0"/><path d="M10 17.4v-2.1"/><circle cx="10" cy="15.2" r="0.9" fill="white" stroke="none"/>"#))),
    ("encoder-mission", Art::Drawn(concat!(r#"<path d="M6 12.5V1.8M6 2.8h8L12 5.4l2 2.6H6"/>"#, r#"<path d="M2.8 14.4a7.4 7.4 0 0 0 14.4 0"/><path d="M10 17.4v-2.1"/><circle cx="10" cy="15.2" r="0.9" fill="white" stroke="none"/>"#))),
    ("encoder-pilot", Art::Drawn(concat!(r#"<circle cx="10" cy="4" r="2"/><path d="M5.8 12.5v-1.8a4.2 3.5 0 0 1 8.4 0v1.8z"/>"#, r#"<path d="M2.8 14.4a7.4 7.4 0 0 0 14.4 0"/><path d="M10 17.4v-2.1"/><circle cx="10" cy="15.2" r="0.9" fill="white" stroke="none"/>"#))),
    ("encoder-ship", Art::Drawn(concat!(r#"<path d="M10 1l1.3 3.8 4.1 2.8v2.2l-4.1-1.2v2.8l1.2 1.3v1.2L10 13l-2.5.9v-1.2l1.2-1.3V8.6L4.6 9.8V7.6l4.1-2.8z" fill="white" stroke="none"/>"#, r#"<path d="M2.8 14.4a7.4 7.4 0 0 0 14.4 0"/><path d="M10 17.4v-2.1"/><circle cx="10" cy="15.2" r="0.9" fill="white" stroke="none"/>"#))),
];

/// The manifest path of an action's icon, extension-less.
#[must_use]
pub fn icon_path(id: &str) -> String {
    format!("{ACTION_ICON_DIR}/{id}")
}

/// Writes every icon at 1x and 2x, replacing the folder.
pub fn write(root: &Path, bundle: &Path) -> Result<usize> {
    let dir = bundle.join(ACTION_ICON_DIR);
    if dir.is_dir() {
        std::fs::remove_dir_all(&dir).with_context(|| format!("clearing {}", dir.display()))?;
    }
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    for (id, art) in &ICONS {
        let svg = compose(root, art).with_context(|| format!("the {id} action icon"))?;
        for (suffix, size) in [("", BOX), ("@2x", 2 * BOX)] {
            let out = dir.join(format!("{id}{suffix}.png"));
            std::fs::write(&out, render(&svg, size)?)
                .with_context(|| format!("writing {}", out.display()))?;
        }
    }
    Ok(ICONS.len())
}

fn compose(_root: &Path, art: &Art) -> Result<String> {
    let open = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{BOX}" height="{BOX}" viewBox="0 0 {BOX} {BOX}">"#
    );
    let Art::Drawn(shapes) = art;
    let body = format!(
        r#"<g fill="none" stroke="{WHITE}" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">{shapes}</g>"#
    );
    Ok(format!("{open}{body}</svg>"))
}

fn render(svg: &str, size: u32) -> Result<Vec<u8>> {
    let tree = resvg::usvg::Tree::from_str(svg, &resvg::usvg::Options::default())
        .context("an action icon is not valid SVG")?;
    let mut pixmap = tiny_skia::Pixmap::new(size, size).context("allocating a surface")?;
    let scale = size as f32 / BOX as f32;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    pixmap.encode_png().context("encoding an action icon")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_manifest_action_has_an_icon_and_no_icon_is_spare() {
        let ids: Vec<&str> = ICONS.iter().map(|(id, _)| *id).collect();
        let actions = crate::manifest::action_ids();
        assert_eq!(ids.len(), actions.len());
        for id in actions {
            assert!(ids.contains(&id), "{id} has no action icon");
        }
    }

    #[test]
    fn every_icon_is_white_on_transparent_and_draws_something() {
        let root = crate::root();
        for (id, art) in &ICONS {
            let svg = compose(&root, art).expect("composes");
            let png = render(&svg, 2 * BOX).expect("renders");
            let pixmap = tiny_skia::Pixmap::decode_png(&png).expect("a png");
            let mut inked = 0;
            for pixel in pixmap.pixels() {
                let colour = pixel.demultiply();
                if colour.alpha() < 64 {
                    continue;
                }
                inked += 1;
                assert!(
                    colour.red() > 250 && colour.green() > 250 && colour.blue() > 250,
                    "{id} draws a colour that is not white: {colour:?}"
                );
            }
            assert!(inked > 40, "{id} draws almost nothing");
            let corner = pixmap.pixel(0, 0).expect("in bounds");
            assert_eq!(corner.alpha(), 0, "{id} has a background");
        }
    }
}
