//! A file's type mark and a folder's, as but-ui-react's `FileIcon` and `FolderIcon`: which
//! mark a file gets, by the same map and rule.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use gpui::{App, ImageSource, Img, RenderImage, Rgba, SvgRenderer, img, prelude::*};

use crate::dp;
use crate::theme::Theme;

include!(concat!(env!("OUT_DIR"), "/file_icons.rs"));

/// A folder mark and the stops it's drawn with.
type Folder = (&'static str, Vec<String>);

thread_local! {
    /// Each mark, drawn the first time it's needed. Loaded as an asset instead, a mark new
    /// to the screen stayed blank in a view gpui caches until something else redrew it.
    static DRAWN: RefCell<HashMap<&'static str, Arc<RenderImage>>> = RefCell::default();
    /// The folders, drawn once for each set of stops the accent and appearance give.
    static FOLDERS: RefCell<HashMap<Folder, Arc<RenderImage>>> = RefCell::default();
}

/// The icon names by whole file name, then by extension, from the UI package's map.
static TYPES: LazyLock<[HashMap<&'static str, &'static str>; 2]> = LazyLock::new(|| {
    let source = include_str!("../../../packages/but-ui-react/src/file-icons/typeMap.ts");
    // File names follow extensions, as a test checks.
    let (extensions, names) = source
        .split_once("symbolFileNamesToIcons")
        .unwrap_or((source, ""));
    [entries(names), entries(extensions)]
});

/// The `key: "value",` lines of one of the map's objects.
fn entries(source: &'static str) -> HashMap<&'static str, &'static str> {
    (source.lines())
        .filter_map(|line| {
            let (key, value) = line.trim().strip_suffix(',')?.split_once(": ")?;
            Some((key.trim_matches('"'), value.trim_matches('"')))
        })
        .collect()
}

/// The mark for the file at `path`: by its whole name, else by its longest extension that has
/// one ("d.ts" before "ts"), else a plain document.
pub fn file_icon(path: &str, cx: &App) -> Img {
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    let suffixes = std::iter::once(name.as_str())
        .chain((name.match_indices('.')).filter_map(|(i, _)| name.get(i + 1..)));
    let icon = suffixes
        .flat_map(|suffix| TYPES.iter().filter_map(move |map| map.get(suffix)))
        .find(|icon| icon_svg(icon).is_some())
        .copied()
        .unwrap_or("document");
    let drawn = DRAWN.with_borrow_mut(|drawn| {
        let draw = || draw(&cx.svg_renderer(), icon);
        drawn.entry(icon).or_insert_with(draw).clone()
    });
    img(ImageSource::Render(drawn)).size(dp(14.)).flex_none()
}

/// A folder's mark, in the box a file's mark has, as but-ui-react's `FolderIcon`: closed, or
/// `open` while its contents show. Each gradient stop is the accent taken lighter or darker in
/// OKLCH, keeping its hue, as `FolderIcon.module.css` takes it, so the folder follows the accent
/// setting and the appearance.
pub fn folder_icon(open: bool, cx: &App) -> Img {
    // `(lightness added, chroma scaled)` from `FolderIcon.module.css`, in the SVG's stop order.
    const FRONT: [(f32, f32); 2] = [(0.241, 0.606), (0.127, 1.195)];
    const BACK: [(f32, f32); 2] = [(0.213, 0.755), (-0.102, 0.788)];
    let (icon, shifts) = match open {
        true => ("folder-open", [BACK, FRONT].concat()),
        false => ("folder", FRONT.to_vec()),
    };
    let primary = Rgba::from(Theme::get(cx).primary);
    let stops: Vec<String> = (shifts.iter())
        .map(|&(lighter, chroma)| hex(shifted(primary, lighter, chroma)))
        .collect();
    let drawn = FOLDERS.with_borrow_mut(|drawn| {
        let draw = || draw_folder(&cx.svg_renderer(), icon, &stops);
        drawn
            .entry((icon, stops.clone()))
            .or_insert_with(draw)
            .clone()
    });
    img(ImageSource::Render(drawn)).size(dp(14.)).flex_none()
}

/// `color` in OKLCH with `lighter` added to its lightness and its chroma scaled by `chroma`, as
/// CSS's `oklch(from color calc(l + lighter) calc(c * chroma) h)`, clipped to sRGB.
fn shifted(color: Rgba, lighter: f32, chroma: f32) -> Rgba {
    let linear = |c: f32| match c <= 0.04045 {
        true => c / 12.92,
        false => ((c + 0.055) / 1.055).powf(2.4),
    };
    let (r, g, b) = (linear(color.r), linear(color.g), linear(color.b));
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_99 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    let lightness = 0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s + lighter;
    let a = (1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s) * chroma;
    let b = (0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s) * chroma;
    let l = (lightness + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let m = (lightness - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let s = (lightness - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    let srgb = |c: f32| {
        let c = c.clamp(0., 1.);
        match c <= 0.003_130_8 {
            true => c * 12.92,
            false => 1.055 * c.powf(1. / 2.4) - 0.055,
        }
    };
    Rgba {
        r: srgb(4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s),
        g: srgb(-1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s),
        b: srgb(-0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s),
        a: 1.,
    }
}

/// A colour as the SVG writes it.
pub(crate) fn hex(Rgba { r, g, b, .. }: Rgba) -> String {
    let byte = |channel: f32| (channel.clamp(0., 1.) * 255.).round() as u8;
    format!("#{:02x}{:02x}{:02x}", byte(r), byte(g), byte(b))
}

/// Folder mark `icon` with `stops` in place of its gradients' stops, in the SVG's order.
#[expect(
    clippy::expect_used,
    reason = "the folders are compiled in, and a test draws each"
)]
fn draw_folder(renderer: &SvgRenderer, icon: &str, stops: &[String]) -> Arc<RenderImage> {
    let svg = icon_svg(icon).expect("the folders are compiled in from but-ui-react");
    let svg = String::from_utf8_lossy(svg);
    let mut out = String::with_capacity(svg.len());
    let mut rest = svg.as_ref();
    let mut stops = stops.iter();
    while let Some((before, after)) = rest.split_once("stop-color=\"") {
        let Some((drawn, after)) = after.split_once('"') else {
            break;
        };
        out.push_str(before);
        out.push_str("stop-color=\"");
        out.push_str(stops.next().map_or(drawn, String::as_str));
        out.push('"');
        rest = after;
    }
    out.push_str(rest);
    (renderer.render_single_frame(out.as_bytes(), 1.)).expect("the folders draw, as a test checks")
}

/// Mark `icon` drawn as `img` draws an SVG asset.
#[expect(
    clippy::expect_used,
    reason = "only compiled-in marks are drawn, and a test draws each"
)]
fn draw(renderer: &SvgRenderer, icon: &str) -> Arc<RenderImage> {
    let svg = icon_svg(icon).expect("only compiled-in marks are drawn");
    (renderer.render_single_frame(svg, 1.)).expect("the compiled-in marks draw, as a test checks")
}

#[cfg(test)]
mod tests {
    use super::{TYPES, draw, draw_folder, icon_svg, shifted};

    #[test]
    fn the_shared_map_reads_and_names_icons_that_exist() {
        let [names, extensions] = &*TYPES;
        assert_eq!(
            extensions.get("rs"),
            Some(&"rust"),
            "extensions read from the map"
        );
        assert_eq!(
            names.get("yarn.lock"),
            Some(&"yarn"),
            "whole names read from the map"
        );
        assert!(icon_svg("rust").is_some(), "the icons are compiled in");
        assert!(icon_svg("document").is_some(), "the fallback exists");
    }

    #[test]
    fn every_mark_draws() {
        let renderer = gpui::SvgRenderer::new(std::sync::Arc::new(crate::Assets));
        for icon in TYPES
            .iter()
            .flat_map(|map| map.values())
            .filter(|i| icon_svg(i).is_some())
        {
            draw(&renderer, icon);
        }
        for folder in ["folder", "folder-open"] {
            draw_folder(&renderer, folder, &[]);
        }
    }

    #[test]
    fn the_folder_stops_land_on_the_drawing_for_the_light_teal() {
        let teal = gpui::Rgba {
            r: 0.,
            g: 144. / 255.,
            b: 144. / 255.,
            a: 1.,
        };
        let stops = [
            (0.241, 0.606, "#99d5d5"),
            (0.127, 1.195, "#10bbbc"),
            (0.213, 0.755, "#82cfcf"),
            (-0.102, 0.788, "#106e6e"),
        ];
        for (lighter, chroma, drawn) in stops {
            let ours = shifted(teal, lighter, chroma);
            let theirs = gpui::Rgba::try_from(drawn).expect("a hex colour");
            let near = [(ours.r, theirs.r), (ours.g, theirs.g), (ours.b, theirs.b)]
                .iter()
                .all(|(a, b)| (a - b).abs() <= 4. / 255.);
            assert!(
                near,
                "the stop for {drawn} is within 4 of it on each channel: the drawing's hue wanders a degree from the accent's, which the stops keep"
            );
        }
    }
}
