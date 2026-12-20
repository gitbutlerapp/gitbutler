//! Appearance's colour schemes as cards, each with a tile of each shade it has: its ground,
//! "Aa" in its text colour and five of its terminal colours. Chips and a search pick which.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, Focusable, Hsla, Role, SharedString, Stateful,
    Toggled, Window, div, prelude::*,
};

use super::{Row, SettingsView};
use crate::state::Prefs;
use crate::theme::{CodeSize, ColorScheme, Hue, Shade, Theme, palette_is_dark};
use crate::ui::Text;
use crate::ui::{self, Icon, dp, h_flex, icon_at, muted, tab_stop, v_flex};

/// The colours a tile takes from a scheme.
#[derive(Debug, Clone, Copy)]
pub(super) struct Swatch {
    ground: Hsla,
    text: Hsla,
    /// Red, yellow, green, blue and magenta, its terminal's or GitButler's own.
    ink: [Hsla; 5],
}

impl Swatch {
    fn of(theme: &Theme) -> Self {
        let ansi = |index: u8, hue: Hue| theme.terminal_color(index).unwrap_or(theme.mark(hue));
        Swatch {
            ground: theme.background,
            text: theme.foreground,
            ink: [
                ansi(1, Hue::Danger),
                ansi(3, Hue::Warn),
                ansi(2, Hue::Safe),
                ansi(4, Hue::Blue),
                ansi(5, Hue::Purple),
            ],
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct Variant {
    scheme: ColorScheme,
    swatch: Swatch,
}

/// A scheme as a card shows it: its light and its dark colours, or only one of them.
#[derive(Debug, Clone)]
pub(super) struct Family {
    name: SharedString,
    light: Option<Variant>,
    dark: Option<Variant>,
}

impl Family {
    fn has(&self, scheme: &ColorScheme) -> bool {
        [&self.light, &self.dark]
            .into_iter()
            .flatten()
            .any(|variant| variant.scheme == *scheme)
    }

    fn detail(&self) -> Option<&'static str> {
        match (&self.light, &self.dark) {
            (Some(_), None) => Some("light only"),
            (None, Some(_)) => Some("dark only"),
            _ => None,
        }
    }
}

/// GitButler's and the Ghostty config's schemes, then every Ghostty theme.
pub(super) struct Themes {
    own: [Family; 2],
    named: Vec<Family>,
    /// The text size the Ghostty config gives terminals.
    ghostty_text: Option<f32>,
}

/// Read every theme's colours. It reads hundreds of files, so it runs off the UI thread.
fn load() -> Themes {
    let code = CodeSize::Medium;
    let ghostty = but_tty::Ghostty::load();
    let own = |name: &str, scheme: ColorScheme| {
        let variant = |shade| Variant {
            swatch: Swatch::of(&Theme::new(shade, &scheme, code, &ghostty)),
            scheme: scheme.clone(),
        };
        Family {
            name: name.to_owned().into(),
            light: Some(variant(Shade::Light)),
            dark: Some(variant(Shade::Dark)),
        }
    };
    let own = [
        own("GitButler", ColorScheme::GitButler),
        own("Ghostty", ColorScheme::Ghostty),
    ];
    // By name with "Dark" and "Light" left out, so "Nord" and "Nord Light" are one family.
    let mut groups: BTreeMap<String, Vec<(String, String, bool, Swatch)>> = BTreeMap::new();
    for name in but_tty::Ghostty::themes() {
        let Some(colors) = but_tty::Ghostty::theme(&name) else {
            continue;
        };
        let Some(dark) = palette_is_dark(&colors) else {
            continue;
        };
        let swatch = Swatch::of(&Theme::of_palette(colors, code));
        let family = family_name(&name);
        (groups.entry(family.to_lowercase()).or_default()).push((name, family, dark, swatch));
    }
    let mut named: Vec<Family> = groups
        .into_values()
        .flat_map(|group| {
            // A pair is one light and one dark; past two, only those whose names say their
            // shade pair, as "Gruvbox Material Dark" and "Light" beside plain "Gruvbox Material".
            let (worded, plain): (Vec<_>, Vec<_>) = match group.len() {
                2 => (group, Vec::new()),
                _ => {
                    (group.into_iter()).partition(|(name, family, _, _)| name.len() != family.len())
                }
            };
            let darks = worded.iter().filter(|(_, _, dark, _)| *dark).count();
            let paired = worded.len() == 2 && darks == 1;
            let (group, plain) = match paired {
                true => (worded, plain),
                false => (Vec::new(), worded.into_iter().chain(plain).collect()),
            };
            let variant = |name: &str, swatch| Variant {
                scheme: ColorScheme::Named(name.to_owned()),
                swatch,
            };
            let pair = (!group.is_empty()).then(|| {
                let mut family = Family {
                    name: SharedString::default(),
                    light: None,
                    dark: None,
                };
                for (name, family_name, dark, swatch) in group {
                    family.name = family_name.into();
                    match dark {
                        true => family.dark = Some(variant(&name, swatch)),
                        false => family.light = Some(variant(&name, swatch)),
                    }
                }
                family
            });
            let singles = plain
                .into_iter()
                .map(move |(name, _, dark, swatch)| Family {
                    name: name.clone().into(),
                    light: (!dark).then(|| variant(&name, swatch)),
                    dark: dark.then(|| variant(&name, swatch)),
                });
            pair.into_iter().chain(singles).collect::<Vec<_>>()
        })
        .collect();
    named.sort_by_key(|family| family.name.to_lowercase());
    Themes {
        own,
        named,
        ghostty_text: ghostty.font_size,
    }
}

/// `name` without the words that say its shade, as "Gruvbox Dark Hard" is "Gruvbox Hard".
fn family_name(name: &str) -> String {
    let words: Vec<&str> = (name.split([' ', '-', '_']))
        .filter(|word| !word.is_empty())
        .filter(|word| !word.eq_ignore_ascii_case("dark") && !word.eq_ignore_ascii_case("light"))
        .collect();
    match words.is_empty() {
        true => name.to_owned(),
        false => words.join(" "),
    }
}

/// The families the list starts with after GitButler's, Ghostty's and those in use.
const FEATURED: [&str; 4] = ["Dracula", "Gruvbox", "Nord", "Catppuccin Mocha"];

/// How many cards show before "Show more", and how many more each press shows.
const PAGE: usize = 24;

/// Which cards Colours shows, as its chips.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Filter {
    /// GitButler's, Ghostty's, those in use, those added and a few picks.
    #[default]
    Selected,
    Both,
    Family(&'static str),
}

impl Filter {
    const ALL: [(Filter, &'static str); 5] = [
        (Filter::Selected, "Selected"),
        (Filter::Both, "Light and dark"),
        (Filter::Family("Catppuccin"), "Catppuccin"),
        (Filter::Family("Gruvbox"), "Gruvbox"),
        (Filter::Family("Nord"), "Nord"),
    ];

    fn keeps(self, family: &Family) -> bool {
        match self {
            Filter::Selected => true,
            Filter::Both => family.light.is_some() && family.dark.is_some(),
            Filter::Family(word) => family.name.starts_with(word),
        }
    }
}

/// What Colours shows: its chip, and how many cards before "Show more".
#[derive(Debug, Clone, Copy)]
pub(super) struct ThemeGrid {
    filter: Filter,
    shown: usize,
}

impl Default for ThemeGrid {
    fn default() -> Self {
        ThemeGrid {
            filter: Filter::default(),
            shown: PAGE,
        }
    }
}

impl SettingsView {
    pub(super) fn load_themes(&mut self, cx: &mut Context<Self>) {
        if self.themes.is_some() {
            return;
        }
        self._themes = cx.spawn(async move |this, cx| {
            let Ok(themes) = crate::backend::run(|| Ok(load())).await else {
                return;
            };
            this.update(cx, |this, cx| {
                let count = themes.own.len() + themes.named.len();
                (this.theme_search).update(cx, |search, cx| {
                    search.set_placeholder(format!("Search {count} themes"), cx)
                });
                this.themes = Some(Rc::new(themes));
                cx.notify();
            })
            .ok();
        });
    }

    /// The search changed: show the first cards of what it finds.
    pub(super) fn filter_themes(&mut self, cx: &mut Context<Self>) {
        self.theme_grid.shown = PAGE;
        cx.notify();
    }

    fn set_theme_filter(&mut self, filter: Filter, cx: &mut Context<Self>) {
        self.theme_grid = ThemeGrid {
            filter,
            shown: PAGE,
        };
        cx.notify();
    }

    /// Appearance's Colours: a search that adds to the list, the chips, and the cards.
    pub(super) fn colours_row(&self, window: &Window, cx: &Context<Self>) -> Row {
        let row = Row::new(
            "Colours",
            "The colours the app and its terminals use. The outlined one is showing now.",
            div(),
        )
        .with_keywords("theme colour color scheme ghostty light dark");
        let Some(themes) = self.themes.clone() else {
            return row;
        };
        let theme = Theme::get(cx);
        let prefs = &self.store.read(cx).prefs;
        let query = self.theme_search.read(cx).text().trim().to_lowercase();
        let grid_state = self.theme_grid;
        let families: Vec<&Family> = match (query.is_empty(), grid_state.filter) {
            (true, Filter::Selected) => selected(&themes, prefs),
            (_, filter) => (themes.own.iter())
                .chain(themes.named.iter())
                .filter(|family| filter.keeps(family))
                .filter(|family| {
                    let name = family.name.to_lowercase();
                    query.split_whitespace().all(|word| name.contains(word))
                })
                .collect(),
        };
        let hidden = families.len().saturating_sub(grid_state.shown);
        let cards: Vec<AnyElement> = (families.iter().take(grid_state.shown))
            .map(|family| self.theme_card(family, prefs, cx))
            .collect();
        let focused = self.theme_search.focus_handle(cx).is_focused(window);
        let view = cx.entity().downgrade();
        let chips =
            h_flex()
                .flex_wrap()
                .gap(dp(4.))
                .children(Filter::ALL.map(|(filter, label)| {
                    let view = view.clone();
                    ui::button(SharedString::from(format!("theme-filter-{label}")), label)
                        .medium()
                        .pressed(filter == grid_state.filter)
                        .on_click(move |_, _, cx| {
                            view.update(cx, |this, cx| this.set_theme_filter(filter, cx))
                                .ok();
                        })
                }));
        let more = (hidden > 0).then(|| {
            ui::button("theme-more", format!("Show {} more", hidden.min(PAGE))).on_click(
                cx.listener(|this, _, _, cx| {
                    this.theme_grid.shown += PAGE;
                    cx.notify();
                }),
            )
        });
        row.with_below(
            div()
                .pt(dp(4.))
                .child(
                    div()
                        .child(
                            ui::field_leading(
                                &self.theme_search,
                                Icon::Search,
                                focused,
                                theme.sizes.control,
                                theme,
                            )
                            .w_full(),
                        )
                        .child(chips.mt(dp(8.))),
                )
                .when(cards.is_empty(), |el| {
                    el.child(muted("No themes match", theme).mt(dp(16.)))
                })
                .child(grid(cards).mt(dp(16.)))
                .children(more.map(|more| h_flex().mt(dp(16.)).child(more))),
        )
    }

    fn theme_card(&self, family: &Family, prefs: &Prefs, cx: &Context<Self>) -> AnyElement {
        let theme = Theme::get(cx);
        let picks: Vec<(Shade, ColorScheme)> =
            [(Shade::Light, &family.light), (Shade::Dark, &family.dark)]
                .into_iter()
                .filter_map(|(shade, variant)| Some((shade, variant.as_ref()?.scheme.clone())))
                .collect();
        let named = picks
            .iter()
            .any(|(_, scheme)| matches!(scheme, ColorScheme::Named(_)));
        let keep = named.then(|| family.name.to_string());
        let pick = |picks: Vec<(Shade, ColorScheme)>| {
            let (store, app, keep) = (self.store.clone(), self.app.clone(), keep.clone());
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                cx.stop_propagation();
                let (picks, keep) = (picks.clone(), keep.clone());
                store.update(cx, |store, cx| {
                    store.set_prefs(
                        |prefs| {
                            for (shade, scheme) in picks {
                                prefs.set_scheme(shade, scheme);
                            }
                            if let Some(keep) = keep.filter(|keep| !prefs.theme_list.contains(keep))
                            {
                                prefs.theme_list.push(keep);
                            }
                        },
                        cx,
                    )
                });
                app.update_later(window, cx, |app, window, cx| {
                    app.apply_appearance(window, cx)
                });
            }
        };
        // The card takes the theme for both modes, a tile for its own.
        let shades = [(Shade::Light, &family.light), (Shade::Dark, &family.dark)];
        let count = shades
            .iter()
            .filter(|(_, variant)| variant.is_some())
            .count();
        let corner = dp(theme.shape.card - 1.);
        let tiles = shades
            .into_iter()
            .filter_map(|(shade, variant)| Some((shade, variant.as_ref()?)))
            .enumerate()
            .map(|(ix, (shade, variant))| {
                tile(
                    SharedString::from(format!("colours-{}-{shade:?}", family.name)),
                    &family.name,
                    variant,
                    shade,
                    variant.scheme == *prefs.scheme(shade),
                    theme,
                )
                // The card's edge rounds the tiles' top corners.
                .when(ix == 0, |el| el.rounded_tl(corner))
                .when(ix + 1 == count, |el| el.rounded_tr(corner))
                .on_click(pick(vec![(shade, variant.scheme.clone())]))
            });
        let label: SharedString = match family.detail() {
            Some(detail) => format!("{} · {detail}", family.name).into(),
            None => family.name.clone(),
        };
        let hover = theme.border_hover;
        let card = div()
            .id(SharedString::from(format!("colours-{}", family.name)))
            .role(Role::Button)
            .aria_label(SharedString::from(format!(
                "Use {} in both modes",
                family.name
            )))
            .w_full()
            .rounded(dp(theme.shape.card))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .hover(move |el| el.border_color(hover))
            .child(h_flex().children(tiles))
            .child(
                div()
                    .p(dp(10.))
                    .truncate()
                    .text_12()
                    .text_color(theme.subtle_foreground)
                    .child(label),
            )
            .on_click(pick(picks));
        tab_stop(card, theme).into_any_element()
    }
}

/// The Selected chip's cards: GitButler's and Ghostty's, a few picks, those added, then any
/// other in use, each once. Picking one adds it at the end, so nothing moves under the pointer.
fn selected<'a>(themes: &'a Themes, prefs: &Prefs) -> Vec<&'a Family> {
    let by_name =
        |name: &str| (themes.named.iter()).find(|family| family.name.eq_ignore_ascii_case(name));
    let featured = FEATURED.iter().filter_map(|name| by_name(name));
    let added = prefs.theme_list.iter().filter_map(|name| by_name(name));
    let in_use = [Shade::Light, Shade::Dark]
        .map(|shade| prefs.scheme(shade))
        .into_iter()
        .filter_map(|scheme| themes.named.iter().find(|family| family.has(scheme)));
    let mut shown: Vec<&Family> = Vec::new();
    for family in themes.own.iter().chain(featured).chain(added).chain(in_use) {
        if !shown.iter().any(|shown| shown.name == family.name) {
            shown.push(family);
        }
    }
    shown
}

/// `cards` three to a row, 8 apart, each a third of the width.
fn grid(cards: Vec<AnyElement>) -> Div {
    let mut rows = Vec::new();
    let mut cards = cards.into_iter().peekable();
    while cards.peek().is_some() {
        let row: Vec<AnyElement> = cards.by_ref().take(3).collect();
        let empty = 3 - row.len();
        rows.push(
            h_flex()
                .when(!rows.is_empty(), |el| el.mt(dp(8.)))
                .items_start()
                .gap(dp(8.))
                .children(
                    row.into_iter()
                        .map(|card| div().flex_1().min_w_0().child(card)),
                )
                .children((0..empty).map(|_| div().flex_1().min_w_0())),
        );
    }
    div().children(rows)
}

/// A scheme's shade as the Figma mock's tile: its ground, "Aa" in its text colour and five of its
/// terminal colours overlapping. In use, it's outlined and badged with a sun or a moon.
fn tile(
    id: SharedString,
    name: &str,
    variant: &Variant,
    shade: Shade,
    in_use: bool,
    theme: &Theme,
) -> Stateful<Div> {
    let swatch = variant.swatch;
    // Each dot is ringed in the ground, so the one after cuts into it.
    const DOT: f32 = 14.;
    const RING: f32 = 1.5;
    let dots = swatch.ink.into_iter().enumerate().map(move |(ix, ink)| {
        div()
            .absolute()
            .left(dp(10. - RING + 7. * ix as f32))
            .top(dp(37. - RING))
            .size(dp(DOT + 2. * RING))
            .p(dp(RING))
            .rounded_full()
            .bg(swatch.ground)
            .child(div().size_full().rounded_full().bg(ink))
    });
    let (glyph, ground, ink) = match shade {
        Shade::Light => (Icon::ThemeLight, theme.background, theme.inverse),
        Shade::Dark => (Icon::ThemeDark, theme.inverse, theme.background),
    };
    let mode = match shade {
        Shade::Light => "light",
        Shade::Dark => "dark",
    };
    // Hovered, the tile shows the badge it would get, as what a click does.
    let group = id.clone();
    let tile = div()
        .id(id)
        .group(group.clone())
        .role(Role::RadioButton)
        .aria_label(SharedString::from(format!("{name} in {mode} mode")))
        .aria_toggled(if in_use {
            Toggled::True
        } else {
            Toggled::False
        })
        .relative()
        .flex_1()
        .min_w_0()
        .h(dp(62.))
        .bg(swatch.ground)
        .child(
            div()
                .absolute()
                .left(dp(10.))
                .top(dp(8.))
                .text_off_scale(20.)
                .line_height(dp(24.))
                .semibold()
                .whitespace_nowrap()
                .text_color(swatch.text)
                .child("Aa"),
        )
        .children(dots)
        .child(
            div()
                .absolute()
                .right(dp(8.))
                .top(dp(49.))
                .size(dp(24.))
                .rounded_full()
                .border_1()
                .border_color(theme.border)
                .bg(ground)
                .flex()
                .items_center()
                .justify_center()
                .child(icon_at(glyph, 16.).text_color(ink))
                .when(!in_use, |el| {
                    el.opacity(0.).group_hover(group, |el| el.opacity(1.))
                }),
        );
    tab_stop(tile, theme)
}

/// A few lines of a diff, drawn as the diff draws them, so the font, its size and its
/// ligatures show, and laid out as the settings below it say, with a line long enough to show
/// what wrapping does.
pub(super) fn code_preview(wrap: bool, split: bool, theme: &Theme) -> impl IntoElement {
    use crate::backend::{DiffLine, LineKind};
    let lines = [
        DiffLine::new(
            LineKind::Context,
            Some(12),
            Some(12),
            "fn draw_status(count: usize) {",
        ),
        DiffLine::new(LineKind::Removed, Some(13), None, "    if count != 0 {"),
        DiffLine::new(
            LineKind::Added,
            None,
            Some(13),
            "    if count != 0 && !hidden {",
        ),
        DiffLine::new(
            LineKind::Context,
            Some(14),
            Some(14),
            "        paint(count, theme.status_foreground(), Align::Trailing, Fade::In);",
        ),
    ];
    ui::diff::excerpt_as(&lines, wrap, split, theme)
}

impl SettingsView {
    /// A terminal's prompt and what `but status` prints, in the terminal's font, size and
    /// colours.
    pub(super) fn terminal_preview(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx);
        let chosen = self.store.read(cx).prefs.terminal_text.map(f32::from);
        let ghostty = self.themes.as_ref().and_then(|themes| themes.ghostty_text);
        let size = chosen.or(ghostty).unwrap_or(13.);
        let ansi = |index: u8, or: Hsla| theme.terminal_color(index).unwrap_or(or);
        let (green, gray) = (
            ansi(2, theme.derived.diff_added),
            ansi(8, theme.muted_foreground),
        );
        let text = theme.foreground;
        let line = |parts: Vec<(&'static str, Hsla)>| {
            h_flex().whitespace_nowrap().children(
                (parts.into_iter()).map(|(part, color)| div().text_color(color).child(part)),
            )
        };
        v_flex()
            .px(dp(12.))
            .py(dp(8.))
            .rounded(dp(theme.shape.card))
            .border_1()
            .border_color(theme.border_subtle)
            .bg(theme.background)
            .overflow_hidden()
            .font(theme.terminal_font.clone())
            .text_off_scale(size)
            .line_height(dp(size * 1.4))
            .child(line(vec![("~/gitbutler", green), (" $ but status", text)]))
            .child(line(vec![("  feat/settings", text), ("  2 commits", gray)]))
            .child(line(vec![
                ("  M ", gray),
                ("crates/but-gpui/src/status_bar.rs", text),
            ]))
    }
}

#[cfg(test)]
mod tests {
    use super::family_name;

    #[test]
    fn a_family_is_named_without_its_shade() {
        assert_eq!(
            family_name("Gruvbox Dark Hard"),
            "Gruvbox Hard",
            "the shade word goes wherever it is"
        );
        assert_eq!(
            family_name("Nord Light"),
            "Nord",
            "so it pairs with plain Nord"
        );
        assert_eq!(
            family_name("iceberg-dark"),
            "iceberg",
            "hyphens split words too"
        );
        assert_eq!(
            family_name("Dark"),
            "Dark",
            "a name that's only a shade keeps it"
        );
    }
}
