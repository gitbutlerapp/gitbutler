//! The icon a project's own files give it, found as T3 Code finds one: a favicon where web
//! projects keep it, else the one its HTML or root route links to.

use std::io::{Cursor, Read as _};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, LazyLock};

use anyhow::{Context as _, Result, ensure};
use gpui::{RenderImage, SvgRenderer};
use regex::Regex;

/// Where projects keep their icon, the likeliest first.
const CANDIDATES: [&str; 25] = [
    "favicon.svg",
    "favicon.ico",
    "favicon.png",
    "public/favicon.svg",
    "public/favicon.ico",
    "public/favicon.png",
    "web/public/favicon.svg",
    "web/public/favicon.ico",
    "web/public/favicon.png",
    "app/favicon.ico",
    "app/favicon.png",
    "app/icon.svg",
    "app/icon.png",
    "app/icon.ico",
    "src/favicon.ico",
    "src/favicon.svg",
    "src/app/favicon.ico",
    "src/app/icon.svg",
    "src/app/icon.png",
    "assets/icon.svg",
    "assets/icon.png",
    "assets/logo.svg",
    "assets/logo.png",
    ".idea/icon.svg",
    "static/favicon.png",
];

/// What declares an icon with a link: HTML pages, and the root routes of React frameworks.
const SOURCES: [&str; 8] = [
    "index.html",
    "public/index.html",
    "app/routes/__root.tsx",
    "src/routes/__root.tsx",
    "app/root.tsx",
    "src/root.tsx",
    "src/index.html",
    "web/index.html",
];

/// Flutter's default icon, which ranks below one a project declares itself.
const FALLBACK: &str = "web/favicon.png";

/// The most of a source read for its links.
const SOURCE_SCAN_BYTES: u64 = 128 << 10;

/// The largest icon read: an icon is a few kilobytes, an app's a few hundred.
const MAX_ICON_BYTES: u64 = 1 << 20;

/// The pixels an icon keeps across, enough for 16 points at 3x.
const KEPT: u32 = 64;

/// The icon file `root` gives its project, if any.
pub fn find(root: &Path) -> Option<PathBuf> {
    let file = |relative: &Path| {
        let path = root.join(relative);
        path.is_file().then_some(path)
    };
    (CANDIDATES.iter())
        .find_map(|candidate| file(Path::new(candidate)))
        .or_else(|| {
            SOURCES.iter().find_map(|source| {
                let text = read_start(&root.join(source))?;
                let html = source.ends_with(".html");
                let href = match html {
                    true => html_icon_hrefs(&text),
                    false => script_icon_hrefs(&text),
                };
                (href.iter())
                    .find_map(|href| href_candidates(href, source).iter().find_map(|c| file(c)))
            })
        })
        .or_else(|| file(Path::new(FALLBACK)))
}

/// `root`'s icon, drawn [`KEPT`] pixels across, when it has one GitButler can draw.
pub fn load(root: &Path, svg: &SvgRenderer) -> Result<Option<Arc<RenderImage>>> {
    let Some(path) = find(root) else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    std::fs::File::open(&path)?
        .take(MAX_ICON_BYTES + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_ICON_BYTES,
        "{} is too big for an icon",
        path.display()
    );
    let is_svg = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"));
    Ok(Some(match is_svg {
        true => {
            super::diff::drawing_svg(|| svg_icon(&bytes, svg)).context("It can't be drawn")??
        }
        false => raster_icon(&bytes)?,
    }))
}

/// An SVG drawn [`KEPT`] pixels across its longer side, whatever size it says it is.
fn svg_icon(bytes: &[u8], svg: &SvgRenderer) -> Result<Arc<RenderImage>> {
    let natural = svg.render_single_frame(bytes, 1.0)?;
    let size = natural.size(0);
    let longer = size.width.0.max(size.height.0).max(1) as f32;
    Ok(svg.render_single_frame(bytes, KEPT as f32 / longer)?)
}

/// A PNG, ICO or other picture, its largest image shrunk to [`KEPT`] pixels.
fn raster_icon(bytes: &[u8]) -> Result<Arc<RenderImage>> {
    use image::ImageFormat as F;
    let format = image::guess_format(bytes)?;
    ensure!(
        matches!(
            format,
            F::Png | F::Ico | F::Jpeg | F::Gif | F::WebP | F::Bmp
        ),
        "Not an icon GitButler draws"
    );
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 << 20);
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    let mut image = reader.decode()?;
    if image.width() > KEPT || image.height() > KEPT {
        image = image.thumbnail(KEPT, KEPT);
    }
    let mut buffer = image.into_rgba8();
    // gpui draws BGRA.
    for pixel in buffer.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Ok(Arc::new(RenderImage::new([image::Frame::new(buffer)])))
}

fn read_start(path: &Path) -> Option<String> {
    let mut bytes = Vec::new();
    let file = std::fs::File::open(path).ok()?;
    file.take(SOURCE_SCAN_BYTES).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Where `href`, linked from `source`, can be in the project. An absolute href is served from
/// `public/` by most tools, and from the HTML's own folder's `public/` when that folder is a
/// Vite root; a relative one sits beside the HTML. A link to another site names no file.
fn href_candidates(href: &str, source: &str) -> Vec<PathBuf> {
    let href = href.trim();
    let scheme = href.split_once(':').is_some_and(|(scheme, _)| {
        !scheme.is_empty()
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
    });
    if scheme || href.starts_with("//") {
        return Vec::new();
    }
    let href = href.split(['?', '#']).next().unwrap_or_default();
    let clean = Path::new(href.trim_start_matches('/'));
    let inside = clean
        .components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
    if clean.as_os_str().is_empty() || !inside {
        return Vec::new();
    }
    let mut candidates = vec![Path::new("public").join(clean), clean.to_owned()];
    let dir = Path::new(source)
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty());
    if let Some(dir) = dir.filter(|_| source.ends_with(".html")) {
        candidates.push(match href.starts_with('/') {
            true => dir.join("public").join(clean),
            false => dir.join(clean),
        });
    }
    candidates
}

/// Builds a pattern written into this file, so it always compiles.
fn pattern(re: &'static str) -> Regex {
    #[expect(clippy::expect_used, reason = "the patterns are fixed and tested")]
    Regex::new(re).expect("a fixed pattern compiles")
}

/// The hrefs of `html`'s icon links, in order, skipping those commented out.
fn html_icon_hrefs(html: &str) -> Vec<String> {
    static COMMENT: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?s)<!--.*?(?:-->|\z)"));
    static LINK: LazyLock<Regex> =
        LazyLock::new(|| pattern(r#"(?i)<link\b((?:"[^"]*"|'[^']*'|[^'">])*)>"#));
    static ATTRIBUTE: LazyLock<Regex> = LazyLock::new(|| {
        pattern(r#"([^\s"'<>/=]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+)))?"#)
    });
    let html = COMMENT.replace_all(html, " ");
    (LINK.captures_iter(&html))
        .filter_map(|link| {
            let attrs = link.get(1)?.as_str();
            let value = |name: &str| {
                (ATTRIBUTE.captures_iter(attrs))
                    .find(|attr| {
                        attr.get(1)
                            .is_some_and(|n| n.as_str().eq_ignore_ascii_case(name))
                    })
                    .map(|attr| {
                        let value = attr.get(2).or(attr.get(3)).or(attr.get(4));
                        value.map_or("", |v| v.as_str()).to_owned()
                    })
            };
            value("rel")
                .is_some_and(|rel| has_icon_token(&rel))
                .then(|| value("href"))
                .flatten()
                .map(|href| decode_entities(&href))
        })
        .collect()
}

/// Whether a `rel` names an icon, as `icon` and `shortcut icon` do and `apple-touch-icon`
/// doesn't.
fn has_icon_token(rel: &str) -> bool {
    rel.split_ascii_whitespace()
        .any(|token| token.eq_ignore_ascii_case("icon"))
}

/// The few entities an href is likely to hold.
fn decode_entities(text: &str) -> String {
    text.replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// The hrefs of icon links a route declares as objects, as TanStack Start's and Remix's
/// `links` do: `{ rel: "icon", href: "/favicon.ico" }`, skipping those commented out.
fn script_icon_hrefs(source: &str) -> Vec<String> {
    static COMMENT: LazyLock<Regex> =
        LazyLock::new(|| pattern(r"(?s:/\*.*?(?:\*/|\z))|(?m:^\s*//[^\n]*)"));
    static OBJECT: LazyLock<Regex> = LazyLock::new(|| pattern(r"\{([^{}]*)\}"));
    static REL: LazyLock<Regex> = LazyLock::new(|| {
        pattern(r#"(?:^|[\s,])["']?rel["']?\s*:\s*(?:"([^"]*)"|'([^']*)'|`([^`]*)`)"#)
    });
    static HREF: LazyLock<Regex> = LazyLock::new(|| {
        pattern(r#"(?:^|[\s,])["']?href["']?\s*:\s*(?:"([^"]*)"|'([^']*)'|`([^`$]*)`)"#)
    });
    let quoted = |re: &Regex, body: &str| {
        let found = re.captures(body)?;
        let value = found.get(1).or(found.get(2)).or(found.get(3))?;
        Some(value.as_str().to_owned())
    };
    let code = COMMENT.replace_all(source, " ");
    (OBJECT.captures_iter(&code))
        .filter_map(|object| {
            let body = object.get(1)?.as_str();
            let rel = quoted(&REL, body)?;
            has_icon_token(&rel).then(|| quoted(&HREF, body)).flatten()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        dir
    }

    fn found(dir: &tempfile::TempDir) -> Option<String> {
        let path = find(dir.path())?;
        Some(
            // With `/` on every platform, as the expected paths are written.
            path.strip_prefix(dir.path())
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/"),
        )
    }

    #[test]
    fn a_well_known_place_comes_first() {
        let dir = project(&[
            ("public/favicon.svg", "<svg/>"),
            ("assets/logo.png", ""),
            ("index.html", r#"<link rel="icon" href="/other.png">"#),
            ("other.png", ""),
        ]);
        assert_eq!(found(&dir).as_deref(), Some("public/favicon.svg"));
    }

    #[test]
    fn html_links_are_read_past_comments() {
        let dir = project(&[
            (
                "index.html",
                r#"<!-- <link rel="icon" href="/old.png"> -->
                <link rel="apple-touch-icon" href="/touch.png">
                <LINK REL='shortcut icon' type="image/png" href='/brand/mark.png?v=2'>"#,
            ),
            ("old.png", ""),
            ("touch.png", ""),
            ("public/brand/mark.png", ""),
        ]);
        assert_eq!(found(&dir).as_deref(), Some("public/brand/mark.png"));
    }

    #[test]
    fn an_html_in_a_subfolder_resolves_against_it() {
        let dir = project(&[
            ("web/index.html", r#"<link rel=icon href="mark.svg">"#),
            ("web/mark.svg", "<svg/>"),
        ]);
        assert_eq!(found(&dir).as_deref(), Some("web/mark.svg"));
    }

    #[test]
    fn a_root_route_declares_one() {
        let dir = project(&[
            (
                "src/routes/__root.tsx",
                r#"links: [
                  // { rel: "icon", href: "/old.svg" },
                  { rel: 'stylesheet', href: appCss },
                  { rel: "icon", type: "image/svg+xml", href: "/mark.svg" },
                ]"#,
            ),
            ("old.svg", ""),
            ("public/mark.svg", ""),
        ]);
        assert_eq!(found(&dir).as_deref(), Some("public/mark.svg"));
    }

    #[test]
    fn links_elsewhere_and_outside_name_no_file() {
        let dir = project(&[(
            "index.html",
            r#"<link rel="icon" href="https://cdn.example.com/a.png">
            <link rel="icon" href="//cdn.example.com/a.png">
            <link rel="icon" href="data:image/png;base64,AAAA">
            <link rel="icon" href="../../etc/a.png">"#,
        )]);
        assert_eq!(found(&dir), None);
        assert!(href_candidates("/../a.png", "index.html").is_empty());
    }

    #[test]
    fn flutters_default_ranks_last() {
        let dir = project(&[("web/favicon.png", "")]);
        assert_eq!(found(&dir).as_deref(), Some("web/favicon.png"));
        let dir = project(&[
            ("web/favicon.png", ""),
            ("web/index.html", r#"<link rel="icon" href="mine.png">"#),
            ("web/mine.png", ""),
        ]);
        assert_eq!(found(&dir).as_deref(), Some("web/mine.png"));
    }

    #[test]
    fn a_big_png_is_shrunk() {
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(512, 256, image::Rgba([255, 0, 0, 255]))
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let icon = raster_icon(&png).unwrap();
        let size = icon.size(0);
        assert_eq!((size.width.0, size.height.0), (64, 32));
        assert_eq!(
            &icon.as_bytes(0).unwrap()[..4],
            &[0, 0, 255, 255],
            "drawn as BGRA"
        );
    }
}
