use gpui::{AnyElement, Context, Div, Window, prelude::*};

use super::{Example, example, page};
use crate::theme::Theme;
use crate::ui::{
    ButtonStyle, Icon, RankColumn, avatar, button, dp, more_item, rank_bar, rank_caption,
    rank_figure, rank_heading, rank_row, v_flex,
};

/// A list as wide as React's stories set it.
fn list() -> Div {
    v_flex().w(dp(320.))
}

fn clear() -> AnyElement {
    button("rank-clear", "Clear")
        .small()
        .style(ButtonStyle::Ghost)
        .into_any_element()
}

const PEOPLE: [(&str, u32); 5] = [
    ("Pavel Laptev", 96),
    ("Kiril Videlov", 88),
    ("David Pedersen", 71),
    ("Jonathan Tan", 24),
    ("Juan Ibiapina", 18),
];

/// People, its top five, the first picked while the list holds the keys.
fn people(theme: &Theme) -> AnyElement {
    let most = PEOPLE[0].1 as f32;
    let rows = PEOPLE.iter().enumerate().map(|(ix, (name, n))| {
        let on = ix == 0;
        rank_row(("person", ix), *name)
            .lead(avatar(name, 16., None, theme))
            .selected(on, true)
            .end(rank_bar(*n as f32 / most * 100., on, theme))
            .end(rank_figure(n.to_string(), RankColumn::Count, on, theme))
            .build(theme)
    });
    list()
        .child(rank_heading("People", [clear()], theme))
        .children(rows)
        .child(more_item("people-more", "Show all 12", false, theme).build(theme))
        .into_any_element()
}

const AREAS: [(&str, u32); 5] = [
    ("crates/but-gpui", 96),
    ("packages/but-ui-react", 41),
    ("packages/but-ui", 33),
    ("crates/but", 9),
    ("Top level", 6),
];

/// Where it merged, the first picked while the keys are elsewhere: the quiet fill.
fn where_it_merged(theme: &Theme) -> AnyElement {
    let most = AREAS[0].1 as f32;
    let rows = AREAS.iter().enumerate().map(|(ix, (area, n))| {
        rank_row(("area", ix), *area)
            .icon(Icon::Folder)
            .selected(ix == 0, false)
            .end(rank_bar(*n as f32 / most * 100., false, theme))
            .end(rank_figure(n.to_string(), RankColumn::Count, false, theme))
            .build(theme)
    });
    list()
        .child(rank_heading(
            "Where it merged",
            [rank_caption("merges", RankColumn::Count, theme).into_any_element()],
            theme,
        ))
        .children(rows)
        .child(more_item("areas-more", "Show all 17", false, theme).build(theme))
        .into_any_element()
}

const LARGEST: [(&str, &str, u32, &str); 3] = [
    (
        "feat(but-gpui): the navigator's rows are SidebarRows",
        "Pavel Laptev",
        95,
        "4.7d",
    ),
    (
        "Hidden projects scroll with the cards",
        "Pavel Laptev",
        28,
        "3h",
    ),
    (
        "The Terminals drawer drags from its edge",
        "Pavel Laptev",
        26,
        "1.1d",
    ),
];

/// Largest: two figures, a count and a time, each under its own caption.
fn largest(theme: &Theme) -> AnyElement {
    let rows = LARGEST
        .iter()
        .enumerate()
        .map(|(ix, (title, by, n, took))| {
            rank_row(("largest", ix), *title)
                .icon(Icon::Pr)
                .end(avatar(by, 16., None, theme))
                .end(rank_figure(n.to_string(), RankColumn::Count, false, theme))
                .end(rank_figure(*took, RankColumn::Time, false, theme))
                .build(theme)
        });
    list()
        .child(rank_heading(
            "Largest",
            [
                rank_caption("commits", RankColumn::Count, theme).into_any_element(),
                rank_caption("to merge", RankColumn::Time, theme).into_any_element(),
            ],
            theme,
        ))
        .children(rows)
        .into_any_element()
}

const RELEASES: [(&str, u32, &str); 3] = [
    ("nightly/0.5.2297", 1, "3d"),
    ("nightly/0.5.2296", 4, "4d"),
    ("nightly/0.5.2295", 2, "5d"),
];

/// Releases: no bar, the newest one's tag in the primary colour.
fn releases(theme: &Theme) -> AnyElement {
    let rows = RELEASES.iter().enumerate().map(|(ix, (tag, n, age))| {
        let row = rank_row(("release", ix), *tag);
        match ix {
            0 => row.lead(crate::ui::icon_at(Icon::Tag, 16.).text_color(theme.primary_text)),
            _ => row.icon(Icon::Tag),
        }
        .end(rank_figure(n.to_string(), RankColumn::Count, false, theme))
        .end(rank_figure(*age, RankColumn::Time, false, theme))
        .build(theme)
    });
    list()
        .child(rank_heading(
            "Releases",
            [
                rank_caption("pull requests", RankColumn::Count, theme).into_any_element(),
                rank_caption("released", RankColumn::Time, theme).into_any_element(),
            ],
            theme,
        ))
        .children(rows)
        .child(more_item("releases-more", "Show all 41", false, theme).build(theme))
        .into_any_element()
}

/// The stories of `RankRow.stories.tsx` and its parts'.
pub(super) const EXAMPLES: [Example; 14] = [
    Example {
        id: "components-rankrow--default",
        name: "Default",
        draw: |theme| {
            list()
                .child(
                    rank_row("default", "Pavel Laptev")
                        .lead(avatar("Pavel Laptev", 16., None, theme))
                        .end(rank_bar(100., false, theme))
                        .end(rank_figure("96", RankColumn::Count, false, theme))
                        .build(theme),
                )
                .into_any_element()
        },
    },
    Example {
        id: "components-rankrow--people",
        name: "People",
        draw: people,
    },
    Example {
        id: "components-rankrow--where-it-merged",
        name: "Where It Merged",
        draw: where_it_merged,
    },
    Example {
        id: "components-rankrow--largest",
        name: "Largest",
        draw: largest,
    },
    Example {
        id: "components-rankrow--releases",
        name: "Releases",
        draw: releases,
    },
    Example {
        id: "components-rankheading--default",
        name: "Default",
        draw: |theme| {
            list()
                .child(rank_heading(
                    "People",
                    [rank_caption("merges", RankColumn::Count, theme).into_any_element()],
                    theme,
                ))
                .into_any_element()
        },
    },
    Example {
        id: "components-rankheading--two-columns",
        name: "Two Columns",
        draw: |theme| {
            list()
                .child(rank_heading(
                    "Largest",
                    [
                        rank_caption("commits", RankColumn::Count, theme).into_any_element(),
                        rank_caption("to merge", RankColumn::Time, theme).into_any_element(),
                    ],
                    theme,
                ))
                .into_any_element()
        },
    },
    Example {
        id: "components-rankheading--with-clear",
        name: "With Clear",
        draw: |theme| {
            list()
                .child(rank_heading("People", [clear()], theme))
                .into_any_element()
        },
    },
    Example {
        id: "components-rankcaption--default",
        name: "Default",
        draw: |theme| rank_caption("merges", RankColumn::Count, theme).into_any_element(),
    },
    Example {
        id: "components-rankcaption--time",
        name: "Time",
        draw: |theme| rank_caption("to merge", RankColumn::Time, theme).into_any_element(),
    },
    Example {
        id: "components-rankfigure--default",
        name: "Default",
        draw: |theme| rank_figure("96", RankColumn::Count, false, theme).into_any_element(),
    },
    Example {
        id: "components-rankfigure--time",
        name: "Time",
        draw: |theme| rank_figure("4.7d", RankColumn::Time, false, theme).into_any_element(),
    },
    Example {
        id: "components-rankbar--default",
        name: "Default",
        draw: |theme| rank_bar(62., false, theme).into_any_element(),
    },
    Example {
        id: "components-rankbar--largest-and-smallest",
        name: "Largest And Smallest",
        draw: |theme| {
            v_flex()
                .gap(dp(8.))
                .child(rank_bar(100., false, theme))
                .child(rank_bar(4., false, theme))
                .into_any_element()
        },
    },
];

pub struct RankStory;

impl Render for RankStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx);
        page(EXAMPLES.into_iter().map(|e| example(e, theme)))
    }
}
