use std::collections::BTreeSet;

use gpui::{Context, MouseButton, MouseDownEvent, Window, div, prelude::*};

use super::{Example, example, framed, page, section};
use crate::theme::Theme;
use crate::ui::{ActivityDayVariant, activity_chart, activity_day, dp, h_flex};

/// Thirty days of merges, oldest first, as React's stories have them.
const MERGES: [u32; 30] = [
    5, 7, 3, 6, 4, 1, 0, 4, 6, 7, 3, 2, 1, 2, 1, 1, 2, 2, 0, 1, 1, 3, 2, 1, 1, 0, 1, 0, 2, 3,
];

/// Day `ix` of the thirty up to Thursday 3 December, as "Wed 25 Nov".
fn date(ix: usize) -> String {
    const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    let before = (MERGES.len() - 1 - ix) as i64;
    let weekday = WEEKDAYS
        .get((7 - before % 7) as usize % 7)
        .copied()
        .unwrap_or_default();
    match 3 - before {
        day if day > 0 => format!("{weekday} {day} Dec"),
        day => format!("{weekday} {} Nov", 30 + day),
    }
}

fn pull_requests(n: u32) -> String {
    match n {
        1 => "1 pull request".to_owned(),
        n => format!("{n} pull requests"),
    }
}

fn day_label(ix: usize) -> String {
    let n = MERGES.get(ix).copied().unwrap_or_default();
    format!("{} · {}", date(ix), pull_requests(n))
}

/// What the heading says of `picked`, or of the last week while nothing is.
fn caption(picked: &BTreeSet<usize>) -> String {
    let (Some(&first), Some(&last)) = (picked.first(), picked.last()) else {
        return "8 in the last 7 days".to_owned();
    };
    let held = (first..=last).filter_map(|ix| MERGES.get(ix)).sum();
    let span = match first == last {
        true => date(first),
        false => format!("{} – {}", date(first), date(last)),
    };
    format!("{span} · {}", pull_requests(held))
}

fn chart(picked: BTreeSet<usize>, theme: &Theme) -> gpui::AnyElement {
    div()
        .w(dp(570.))
        .child(
            activity_chart(MERGES.to_vec(), caption(&picked))
                .picked(picked)
                .day_label(day_label)
                .build(theme),
        )
        .into_any_element()
}

/// One day's bar in a column as tall as the chart's.
fn day(tone: ActivityDayVariant, theme: &Theme) -> gpui::AnyElement {
    h_flex()
        .items_end()
        .w(dp(18.))
        .h(dp(56.))
        .child(activity_day(tone, 70., theme))
        .into_any_element()
}

/// The stories of `ActivityChart.stories.tsx` and `ActivityDay.stories.tsx`.
pub(super) const EXAMPLES: [Example; 5] = [
    Example {
        id: "components-activitychart--default",
        name: "Default",
        draw: |theme| chart(BTreeSet::new(), theme),
    },
    Example {
        id: "components-activitychart--days-picked",
        name: "Days Picked",
        draw: |theme| chart((7..=11).collect(), theme),
    },
    Example {
        id: "components-activityday--default",
        name: "Default",
        draw: |theme| day(ActivityDayVariant::Solid, theme),
    },
    Example {
        id: "components-activityday--faint",
        name: "Faint",
        draw: |theme| day(ActivityDayVariant::Faint, theme),
    },
    Example {
        id: "components-activityday--quiet",
        name: "Quiet",
        draw: |theme| day(ActivityDayVariant::Quiet, theme),
    },
];

/// The chart's stories, and one to pick days on: a press picks a day, a shift-press the days
/// from the one pressed before.
#[derive(Default)]
pub struct ActivityChartStory {
    picked: BTreeSet<usize>,
    anchor: Option<usize>,
}

impl Render for ActivityChartStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx);
        let tried = activity_chart(MERGES.to_vec(), caption(&self.picked))
            .picked(self.picked.iter().copied())
            .day_label(day_label)
            .slot(|ix, column| {
                column.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        let from = this.anchor.filter(|_| event.modifiers.shift);
                        this.picked = match from {
                            Some(from) => (from.min(ix)..=from.max(ix)).collect(),
                            None => [ix].into(),
                        };
                        if from.is_none() {
                            this.anchor = Some(ix);
                        }
                        cx.notify();
                    }),
                )
            })
            .on_clear(cx.listener(|this, _, _, cx| {
                this.picked.clear();
                this.anchor = None;
                cx.notify();
            }))
            .build(theme);
        page(
            EXAMPLES
                .into_iter()
                .map(|e| example(e, theme))
                .chain([section(
                    "Try it",
                    theme,
                    [framed(
                        "Press a day, shift-press another",
                        theme,
                        div().w(dp(570.)).child(tried),
                    )],
                )]),
        )
    }
}
