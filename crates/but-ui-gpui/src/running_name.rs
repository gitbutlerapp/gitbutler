//! A sidebar row's name, as but-ui-react's `Name`: one too long for its row fades out at its end,
//! and under the pointer runs to its end and back.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, ContentMask, Element, ElementId, GlobalElementId, Hitbox, HitboxBehavior,
    InspectorElementId, LayoutId, MouseMoveEvent, Pixels, Point, SharedString, Style, Task,
    TextAlign, TextRun, UnderlineStyle, Window, canvas, point, prelude::*, size,
};

use crate::{clock, dp, easing, fixed};

/// How wide a fade gets, in dp: it's as wide as the text hidden past its edge, up to this.
const FADE: f32 = 24.;
/// How far a name runs in a second, in dp.
const RUN_SPEED: f32 = 24.;
/// How long the pointer rests on a row before its name sets out, so one passing over the list
/// doesn't set every row moving.
const BEAT: f32 = 0.25;
/// The share of each pass a name holds still at either end, so both can be read.
const HOLD: f32 = 0.15;
/// How often a running name is drawn: about a pixel's move on a 2x display.
const STEP: Duration = Duration::from_millis(20);

/// The row a name runs under the pointer of, known once it's laid out.
pub(crate) type RowHitbox = Rc<Cell<Option<Hitbox>>>;

/// What finds the pointer over the whole row it's put in.
pub(crate) fn row_hitbox(row: RowHitbox) -> impl IntoElement {
    canvas(
        move |bounds, window, _| {
            row.set(Some(window.insert_hitbox(bounds, HitboxBehavior::Normal)));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

/// `text` in the text style around it, with the `found` byte ranges underlined.
pub(crate) fn running_name(
    id: impl Into<ElementId>,
    text: SharedString,
    found: Vec<Range<usize>>,
    row: RowHitbox,
) -> RunningName {
    // Shaped as one line, which takes no breaks.
    let text = match text.contains('\n') {
        true => text.replace('\n', " ").into(),
        false => text,
    };
    RunningName {
        id: id.into(),
        text,
        found,
        row,
    }
}

pub(crate) struct RunningName {
    id: ElementId,
    text: SharedString,
    found: Vec<Range<usize>>,
    row: RowHitbox,
}

/// The name shaped as a line, and the size and runs it was shaped at.
pub(crate) struct Shaped {
    font_size: Pixels,
    line_height: Pixels,
    width: Pixels,
    runs: Vec<TextRun>,
}

/// A run under way, dropped with the timer for its next step once the pointer leaves.
struct Run {
    since: Instant,
    _next: Task<()>,
}

/// How far along its run a name is, from 0 to 1, `elapsed` after the pointer came onto its row,
/// with `run` dp of it hidden, and how long until it next has to be drawn.
fn along(elapsed: Duration, run: f32) -> (f32, Duration) {
    let pass = 1. + run / RUN_SPEED;
    // The first pass skips the hold at the start: the beat before it is pause enough.
    let at = elapsed.as_secs_f32() - BEAT + HOLD * pass;
    let into = at.max(0.) % (pass * 2.);
    let back = into >= pass;
    let through = (into % pass) / pass;
    let moved = ((through - HOLD) / (1. - 2. * HOLD)).clamp(0., 1.);
    let eased = match moved {
        0. | 1. => moved,
        _ => {
            let t = easing::solve(moved, |t| easing::bezier(t, 0.35, 0.65));
            easing::bezier(t, 0.15, 0.85)
        }
    };
    let still = if elapsed.as_secs_f32() < BEAT {
        BEAT - elapsed.as_secs_f32()
    } else if through < HOLD {
        (HOLD - through) * pass
    } else if through >= 1. - HOLD {
        (1. - through + HOLD) * pass
    } else {
        0.
    };
    let next = STEP.max(Duration::from_secs_f32(still));
    (if back { 1. - eased } else { eased }, next)
}

impl RunningName {
    fn runs(&self, window: &Window) -> Vec<TextRun> {
        let style = window.text_style();
        let mut runs = Vec::new();
        let mut at = 0;
        let mut push = |to: usize, underline: Option<UnderlineStyle>| {
            if to > at {
                runs.push(TextRun {
                    underline,
                    ..style.to_run(to - at)
                });
                at = to;
            }
        };
        for found in &self.found {
            push(found.start.min(self.text.len()), None);
            push(
                found.end.min(self.text.len()),
                Some(UnderlineStyle {
                    thickness: fixed(1.),
                    ..Default::default()
                }),
            );
        }
        push(self.text.len(), None);
        runs
    }

    /// How far the name has run, `hidden` of it past its end, asking for the next step.
    fn shift(
        &self,
        id: Option<&GlobalElementId>,
        hidden: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) -> Pixels {
        let (Some(id), Some(row), false) = (id, self.row.take(), cx.reduce_motion()) else {
            return Pixels::ZERO;
        };
        let view = window.current_view();
        let hovered = row.is_hovered(window) && !cx.has_active_drag();
        window.on_mouse_event(move |_: &MouseMoveEvent, phase, window, cx| {
            if phase.bubble() && row.is_hovered(window) != hovered {
                cx.notify(view);
            }
        });
        window.with_element_state(id, |run: Option<Option<Run>>, window| {
            if !hovered {
                return (Pixels::ZERO, None);
            }
            let now = clock::now();
            let since = run.flatten().map_or(now, |run| run.since);
            let dp = dp(1.).to_pixels(window.rem_size());
            let (along, next) = along(now.saturating_duration_since(since), hidden / dp);
            let next = cx.spawn(async move |cx| {
                cx.background_executor().timer(next).await;
                cx.update(|cx| cx.notify(view));
            });
            (hidden * along, Some(Run { since, _next: next }))
        })
    }

    /// The name from `origin`, as much of it as shows between `from` and `to`, at `strength`.
    fn slice(
        &self,
        shaped: &Shaped,
        origin: Point<Pixels>,
        (from, to): (Pixels, Pixels),
        strength: f32,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (from, to) = (window.pixel_snap(from), window.pixel_snap(to));
        if to <= from {
            return;
        }
        let runs: Vec<TextRun> = (shaped.runs.iter().cloned())
            .map(|mut run| {
                #[expect(clippy::disallowed_methods, reason = "the row's ink, fading out")]
                let ink = run.color.opacity(strength);
                run.color = ink;
                run
            })
            .collect();
        let line =
            (window.text_system()).shape_line(self.text.clone(), shaped.font_size, &runs, None);
        let mask = ContentMask {
            bounds: Bounds::new(point(from, origin.y), size(to - from, shaped.line_height)),
        };
        window.with_content_mask(Some(mask), |window| {
            // A glyph that can't be drawn leaves its gap, as in any of GPUI's text.
            line.paint(
                origin,
                shaped.line_height,
                TextAlign::Left,
                None,
                window,
                cx,
            )
            .ok();
        });
    }
}

impl Element for RunningName {
    type RequestLayoutState = Shaped;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        _: &mut App,
    ) -> (LayoutId, Shaped) {
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = (style.line_height).to_pixels(font_size.into(), window.rem_size());
        let line_height = window.pixel_snap(line_height);
        let runs = self.runs(window);
        let width = (window.text_system())
            .shape_line(self.text.clone(), font_size, &runs, None)
            .width()
            .ceil();
        let layout = window
            .request_measured_layout(Style::default(), move |_, _, _, _| size(width, line_height));
        let shaped = Shaped {
            font_size,
            line_height,
            width,
            runs,
        };
        (layout, shaped)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Shaped,
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        shaped: &mut Shaped,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let (left, right) = (bounds.left(), bounds.right());
        let hidden = shaped.width - bounds.size.width;
        if hidden < fixed(1.) {
            self.slice(shaped, bounds.origin, (left, right), 1., window, cx);
            return;
        }
        let shift = self.shift(id, hidden, window, cx);
        let start = point(left - shift, bounds.top());
        // GPUI has no gradient mask, so a fade is drawn in strips a dp wide, each fainter than the
        // last. A cover in the ground's colour wouldn't do: a row's ground is see-through under
        // the pointer.
        let step = dp(1.).to_pixels(window.rem_size());
        let widest = (step * FADE).min(bounds.size.width / 2.);
        let (head, tail) = (shift.min(widest), (hidden - shift).min(widest));
        let body = (left + head, right - tail);
        self.slice(shaped, start, body, 1., window, cx);
        for (fade, edge, inward) in [(head, left, 1.), (tail, right, -1.)] {
            let strips = (fade / step).ceil();
            for strip in 0..strips as usize {
                let strip = strip as f32;
                let near = edge + fade * (strip / strips) * inward;
                let far = edge + fade * ((strip + 1.) / strips) * inward;
                let strength = (strip + 0.5) / strips;
                let ends = (near.min(far), near.max(far));
                self.slice(shaped, start, ends, strength, window, cx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: f32) -> (f32, Duration) {
        // 24dp hidden: two seconds a pass, 0.3 of them held at each end.
        along(Duration::from_secs_f32(seconds), 24.)
    }

    #[test]
    fn a_name_waits_a_beat_then_runs_to_its_end_and_back() {
        assert_eq!(at(0.).0, 0., "it's at its start as the pointer lands");
        assert_eq!(at(0.2).0, 0., "it waits a beat");
        assert!(
            (at(0.95).0 - 0.5).abs() < 0.01,
            "it's halfway at the middle of its pass"
        );
        assert_eq!(at(1.8).0, 1., "it holds at its end");
        assert!(
            (at(2.95).0 - 0.5).abs() < 0.01,
            "it's halfway back a pass later"
        );
        assert_eq!(at(3.8).0, 0., "it holds at its start");
        assert!((at(4.95).0 - 0.5).abs() < 0.01, "and it goes round again");
    }

    #[test]
    fn a_name_is_only_drawn_often_while_it_moves() {
        assert_eq!(at(0.95).1, STEP, "a step at a time as it runs");
        assert!(
            (at(0.).1.as_secs_f32() - BEAT).abs() < 0.01,
            "once the beat is over"
        );
        assert!(
            (at(1.8).1.as_secs_f32() - 0.45).abs() < 0.01,
            "once both passes' holds at its end are over"
        );
    }
}
