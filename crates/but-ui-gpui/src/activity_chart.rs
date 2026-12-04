//! How busy something has been, a bar a day, as but-ui-react's `ActivityChart` and
//! `ActivityDay`.
//!
//! React picks days itself, by press, shift-press, drag and the arrow keys. Here the app keeps
//! what's picked and how a gesture changes it, and hands each day's column to [`ActivityChart::slot`]
//! and the strip to [`ActivityChart::strip`] to listen on.

use std::collections::BTreeSet;

use gpui::{App, ClickEvent, Div, Role, SharedString, Stateful, Window, div, prelude::*};

use crate::theme::{Theme, tokens};
use crate::*;

/// How tall the days stand, as React's `--days-height`.
const DAYS_HEIGHT: f32 = 56.;

/// How a day's bar reads, as React's `ActivityDayVariant`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityDayVariant {
    /// A day in the last week, or among the days picked while some are.
    Solid,
    /// A day before the last week, or outside the days picked.
    Faint,
    /// A day with nothing: a 2px rule, never a faint bar.
    Quiet,
}

/// One day's bar, as React's `ActivityDay`: as tall as its `share` of the busiest day's, from 0 to
/// 100, standing on the baseline, rounded at the top only. A `Quiet` day ignores its share.
pub fn activity_day(tone: ActivityDayVariant, share: f32, theme: &Theme) -> Div {
    let bar = div().flex_grow(1.).rounded_t(dp(theme.shape.xs));
    match tone {
        ActivityDayVariant::Quiet => bar
            .h(dp(2.))
            .rounded_t(dp(theme.shape.xs / 2.))
            .bg(theme.border),
        tone => bar
            .h(gpui::relative(
                (share.clamp(0., 100.) / 100.).max(2. / DAYS_HEIGHT),
            ))
            .bg(match tone {
                ActivityDayVariant::Solid => theme.primary,
                _ => theme.primary_wash_strong,
            }),
    }
}

/// What a day's column becomes once the app listens on it.
type Slot<'a> = Box<dyn Fn(usize, Stateful<Div>) -> Stateful<Div> + 'a>;
type Clear = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// A chart of days, built by [`activity_chart`].
pub struct ActivityChart<'a> {
    days: Vec<u32>,
    caption: SharedString,
    picked: BTreeSet<usize>,
    labels: Vec<SharedString>,
    axis: (SharedString, SharedString),
    slot: Option<Slot<'a>>,
    strip: Option<Box<dyn FnOnce(Div) -> Div + 'a>>,
    on_clear: Option<Clear>,
}

/// How busy something has been, a bar a day of `days`, oldest first and today last: the last
/// week's solid and the days before faint, under a heading named Activity whose `caption` says
/// what the last week held. While days are picked they're solid and the rest faint, the caption
/// says what they held, and Clear beside it lets go of them.
pub fn activity_chart<'a>(days: Vec<u32>, caption: impl Into<SharedString>) -> ActivityChart<'a> {
    let axis = (format!("{} days ago", days.len()).into(), "Today".into());
    ActivityChart {
        labels: days.iter().map(|n| n.to_string().into()).collect(),
        days,
        caption: caption.into(),
        picked: BTreeSet::new(),
        axis,
        slot: None,
        strip: None,
        on_clear: None,
    }
}

impl<'a> ActivityChart<'a> {
    /// The days picked, as indexes into the days.
    pub fn picked(mut self, picked: impl IntoIterator<Item = usize>) -> Self {
        self.picked = picked.into_iter().collect();
        self
    }

    /// Each day's tooltip, as "Wed 12 Nov · 11 pull requests".
    pub fn day_label(mut self, label: impl Fn(usize) -> String) -> Self {
        self.labels = (0..self.days.len()).map(|ix| label(ix).into()).collect();
        self
    }

    /// The axis under the days: where they start and where they end.
    pub fn axis(mut self, start: impl Into<SharedString>, end: impl Into<SharedString>) -> Self {
        self.axis = (start.into(), end.into());
        self
    }

    /// Day `ix`'s whole column, for the app to listen on: a column takes the press, so a short
    /// bar is as easy to hit as a tall one.
    pub fn slot(mut self, slot: impl Fn(usize, Stateful<Div>) -> Stateful<Div> + 'a) -> Self {
        self.slot = Some(Box::new(slot));
        self
    }

    /// The strip of days, for the app to listen on, as for a drag let go anywhere over it.
    pub fn strip(mut self, strip: impl FnOnce(Div) -> Div + 'a) -> Self {
        self.strip = Some(Box::new(strip));
        self
    }

    /// What Clear, shown while days are picked, does.
    pub fn on_clear(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_clear = Some(Box::new(handler));
        self
    }

    pub fn build(self, theme: &Theme) -> Div {
        let most = self.days.iter().copied().max().unwrap_or(0).max(1);
        let last = self.days.len().saturating_sub(1);
        let slot = self.slot;
        let picked = &self.picked;
        let days = self.days.iter().enumerate().map(|(ix, &count)| {
            let inside = picked.contains(&ix);
            let tone = match count {
                0 => ActivityDayVariant::Quiet,
                _ if picked.is_empty() && last - ix < 7 => ActivityDayVariant::Solid,
                _ if inside => ActivityDayVariant::Solid,
                _ => ActivityDayVariant::Faint,
            };
            let label = self.labels.get(ix).cloned().unwrap_or_default();
            let column = h_flex()
                .id(("activity-day", ix))
                .role(Role::Button)
                .aria_label(label.clone())
                .flex_grow(1.)
                .flex_basis(dp(0.))
                .min_w_0()
                .h(dp(DAYS_HEIGHT))
                .items_end()
                .tooltip(Tooltip::text(label))
                .child(activity_day(tone, count as f32 / most as f32 * 100., theme));
            match &slot {
                Some(slot) => slot(ix, column),
                None => column,
            }
        });
        let strip = h_flex()
            .items_end()
            .gap(dp(3.))
            .h(dp(DAYS_HEIGHT))
            .children(days);
        let strip = match self.strip {
            Some(listen) => listen(strip),
            None => strip,
        };
        let clear = (!self.picked.is_empty()).then(|| {
            let button = button("activity-clear", "Clear")
                .small()
                .style(ButtonStyle::Ghost);
            match self.on_clear {
                Some(handler) => button.on_click(handler).into_any_element(),
                None => button.into_any_element(),
            }
        });
        v_flex()
            .gap(dp(tokens::SPACE_MD))
            .child(
                rank_heading(
                    "Activity",
                    [rank_caption(self.caption, RankColumn::Count, theme).into_any_element()]
                        .into_iter()
                        .chain(clear),
                    theme,
                )
                .px_0(),
            )
            .child(strip)
            .child(
                h_flex()
                    .justify_between()
                    .text_11()
                    .text_color(theme.subtle_foreground)
                    .child(self.axis.0)
                    .child(self.axis.1),
            )
    }
}
