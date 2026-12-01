use gpui::{AnyElement, Context, Div, Stateful, Window, div, prelude::*};

use super::{Example, example, framed, page, section};
use crate::theme::Theme;
use crate::ui::{Icon, MetaStatusVariant, Tab, Tabs, Text, dp, meta_status, tab, tabs, v_flex};

/// `items` as a row of tabs, `id`, the one at `selected` underlined, the row holding the keys.
fn row(id: &'static str, items: Vec<Tab>, selected: usize, theme: &Theme) -> Tabs {
    tabs(id, true, tab_row(items, selected, theme))
}

fn tab_row(items: Vec<Tab>, selected: usize, theme: &Theme) -> Vec<(Stateful<Div>, bool)> {
    (items.into_iter().enumerate())
        .map(|(ix, item)| {
            (
                tab(("tab", ix), item, ix == selected, theme),
                ix == selected,
            )
        })
        .collect()
}

fn branch() -> Vec<Tab> {
    ["Diff", "Pull Request", "Sessions", "Activity"]
        .map(Tab::new)
        .into()
}

fn icons_and_counts() -> Vec<Tab> {
    vec![
        Tab::new("Changes").icon(Icon::Diff).count(3),
        Tab::new("Pull Request").icon(Icon::Pr),
        Tab::new("Sessions").icon(Icon::Ai).count(2),
        Tab::new("Activity").icon(Icon::Clock),
    ]
}

/// The stories of `Tabs.stories.tsx` this client can draw. `Shortcuts` needs a tab's `kbd`,
/// which GPUI's tabs don't have yet.
pub(super) const EXAMPLES: [Example; 4] = [
    Example {
        id: "components-tabs--default",
        name: "Default",
        draw: |theme| row("default", branch(), 0, theme).into_any_element(),
    },
    Example {
        id: "components-tabs--icons-and-counts",
        name: "Icons And Counts",
        draw: |theme| row("icons-and-counts", icons_and_counts(), 0, theme).into_any_element(),
    },
    Example {
        id: "components-tabs--pull-request",
        name: "Pull Request",
        draw: |theme| {
            let checks = meta_status(MetaStatusVariant::Working, Some("CI".into()), theme);
            let items = vec![
                Tab::new("Diff"),
                Tab::new("PR #512").icon(Icon::Pr).status(checks),
            ];
            row("pull-request", items, 0, theme).into_any_element()
        },
    },
    Example {
        id: "components-tabs--in-a-header",
        name: "In A Header",
        draw: |theme| in_a_header(0, theme),
    },
];

/// In a pane's header: the tabs leave their 10px below them, so the underline sits on the
/// header's divider.
fn in_a_header(selected: usize, theme: &Theme) -> AnyElement {
    let items = vec![Tab::new("Changes").count(3), Tab::new("Activity")];
    v_flex()
        .w(dp(480.))
        .border_1()
        .border_color(theme.border)
        .child(
            div()
                .px(dp(12.))
                .pt(dp(6.))
                .border_b_1()
                .border_color(theme.border)
                .child(row("in-a-header", items, selected, theme)),
        )
        .child(div().p(dp(12.)).text_13().child(match selected {
            0 => "Three changed files.",
            _ => "Nothing happened yet.",
        }))
        .into_any_element()
}

#[derive(Default)]
pub struct TabsStory {
    selected: usize,
}

impl Render for TabsStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx);
        // Pressed, a tab is selected, as the app's are, and the underline slides there.
        let pickable = |id: &'static str, solid: bool| {
            let row = tab_row(icons_and_counts(), self.selected, theme)
                .into_iter()
                .enumerate()
                .map(|(ix, (tab, on))| {
                    let tab = tab.on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = ix;
                        cx.notify();
                    }));
                    (tab, on)
                });
            tabs(id, solid, row)
        };
        let with_keys = pickable("with-keys", true);
        let without_keys = pickable("without-keys", false);
        page(
            EXAMPLES
                .into_iter()
                .map(|e| example(e, theme))
                .chain([section(
                    "Keys",
                    theme,
                    [
                        framed("The row has the keys", theme, with_keys),
                        framed("Somewhere else has them", theme, without_keys),
                    ],
                )]),
        )
    }
}
