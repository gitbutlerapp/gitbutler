use gpui::{AnyElement, Context, Div, Window, prelude::*};

use super::{Example, example, page};
use crate::theme::Theme;
use crate::ui::{Icon, MetaPartTone, dp, meta_part, meta_path, v_flex};

fn column(parts: impl IntoIterator<Item = Div>) -> AnyElement {
    v_flex()
        .items_start()
        .gap(dp(8.))
        .children(parts)
        .into_any_element()
}

fn part(glyph: Icon, tone: MetaPartTone, words: &'static str, theme: &Theme) -> Div {
    meta_part(glyph, tone, theme).child(words)
}

/// The stories of `MetaPart.stories.tsx` this client can draw. `Link` opens a page, and the
/// header ones need a `ViewHeader`, so they aren't here.
pub(super) const EXAMPLES: [Example; 4] = [
    Example {
        id: "components-metapart--tones",
        name: "Tones",
        draw: |theme| {
            column([
                part(Icon::Tag, MetaPartTone::Neutral, "CLI 0.2.1662", theme),
                part(Icon::Tick, MetaPartTone::Green, "CLI 0.2.1662", theme),
                part(
                    Icon::ArrowUp,
                    MetaPartTone::Amber,
                    "CLI 0.2.1521 outdated",
                    theme,
                ),
                part(Icon::ArrowUp, MetaPartTone::Blue, "4 unpushed", theme),
                part(Icon::Pr, MetaPartTone::Red, "2 PRs · 1 failing", theme),
            ])
        },
    },
    Example {
        id: "components-metapart--pull-request-states",
        name: "Pull Request States",
        draw: |theme| {
            column([
                part(Icon::Pr, MetaPartTone::Green, "Open #512", theme),
                part(Icon::PrDraft, MetaPartTone::Neutral, "Draft #512", theme),
                part(
                    Icon::BranchMerge,
                    MetaPartTone::Purple,
                    "Merged #512",
                    theme,
                ),
                part(Icon::PrClose, MetaPartTone::Red, "Closed #512", theme),
            ])
        },
    },
    Example {
        id: "components-metapart--states-and-places",
        name: "States And Places",
        draw: |theme| {
            column([
                part(Icon::Warning, MetaPartTone::Amber, "2 conflicted", theme),
                part(Icon::BranchMerge, MetaPartTone::Neutral, "In master", theme),
                part(Icon::Cloud, MetaPartTone::Amber, "Only on origin", theme),
                part(Icon::Signed, MetaPartTone::Neutral, "Signed", theme),
                part(
                    Icon::Refresh,
                    MetaPartTone::Neutral,
                    "Fetched 5m ago",
                    theme,
                ),
                part(
                    Icon::FolderCopy,
                    MetaPartTone::Neutral,
                    "2 worktrees",
                    theme,
                ),
                part(
                    Icon::Globe,
                    MetaPartTone::Neutral,
                    "2 on other machines",
                    theme,
                ),
            ])
        },
    },
    Example {
        id: "components-metapart--path",
        name: "Path",
        draw: |theme| {
            column([
                meta_path("~/Documents/GitHub/gitbutler", theme),
                gpui::div()
                    .flex()
                    .w(dp(160.))
                    .child(meta_path("~/Documents/GitHub/gitbutler", theme)),
            ])
        },
    },
];

pub struct MetaPartStory;

impl Render for MetaPartStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx);
        page(EXAMPLES.into_iter().map(|e| example(e, theme)))
    }
}
