//! Code on lines of its own, as but-ui-react's `CodeBlock`: commands to run one after another, a
//! snippet to paste, in mono 12 on `muted` in a `border-subtle` ring.

use std::time::Duration;

use gpui::{App, ElementId, SharedString, Window, div, prelude::*};

use crate::theme::Theme;
use crate::*;

#[derive(IntoElement)]
pub struct CodeBlock {
    id: ElementId,
    code: SharedString,
    prompt: bool,
    on_copy: Option<CopyHandler>,
}

type CopyHandler = Box<dyn Fn(&SharedString, &mut Window, &mut App) + 'static>;

/// `code`, one command or line to a line. A line too long for the block scrolls sideways rather
/// than wrapping, so it stays one command.
pub fn code_block(id: impl Into<ElementId>, code: impl Into<SharedString>) -> CodeBlock {
    CodeBlock {
        id: id.into(),
        code: code.into(),
        prompt: false,
        on_copy: None,
    }
}

impl CodeBlock {
    /// A `$` before each line, for commands to run in a terminal. It's drawn, not part of the
    /// code, so copying leaves it behind.
    pub fn prompt(mut self) -> Self {
        self.prompt = true;
        self
    }

    /// A copy button beside the first line, which hands `handler` the whole block. The copying
    /// is the host's.
    pub fn on_copy(
        mut self,
        handler: impl Fn(&SharedString, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_copy = Some(Box::new(handler));
        self
    }
}

/// React's `--code-padding-block`, and a line at mono 12 in the body's line height.
const PADDING_BLOCK: f32 = 8.;
const LINE: f32 = 12. * crate::text::LINE_HEIGHT_BODY;

impl RenderOnce for CodeBlock {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let label = match (self.prompt, self.code.contains('\n')) {
            (true, true) => "Copy commands",
            (true, false) => "Copy command",
            (false, _) => "Copy code",
        };
        let copy = self.on_copy.map(|on_copy| {
            let code = self.code.clone();
            let id = ElementId::NamedChild(std::sync::Arc::new(self.id.clone()), "copy".into());
            copy_button(
                id,
                label,
                move |window, cx| on_copy(&code, window, cx),
                window,
                cx,
            )
        });
        let theme = Theme::get(cx);
        let lines = self.code.split('\n').map(|line| {
            // As CSS's `tab-size: 4`.
            let line = line.replace('\t', "    ");
            h_flex()
                .whitespace_nowrap()
                .when(self.prompt, |el| {
                    el.child(div().text_color(theme.subtle_foreground).child("$ "))
                })
                .child(div().text_color(theme.foreground).child(line))
        });
        // Centred on the first line, so on a one-line block it sits in the middle.
        let top = PADDING_BLOCK + (LINE - theme.sizes.control_sm) / 2.;
        let copy = copy.map(|copy| div().flex_none().mt(dp(top)).mr(dp(6.)).child(copy));
        h_flex()
            .items_start()
            .overflow_hidden()
            .rounded(dp(theme.shape.card))
            .bg(theme.muted)
            .border_1()
            .border_color(theme.border_subtle)
            .child(
                div()
                    .id(self.id)
                    .flex_1()
                    .min_w_0()
                    .overflow_x_scroll()
                    .child(
                        v_flex()
                            .py(dp(PADDING_BLOCK - 1.))
                            .px(dp(12. - 1.))
                            .font_family(theme.mono_font.clone())
                            .text_12()
                            .body()
                            .children(lines),
                    ),
            )
            .children(copy)
    }
}

/// How long the tick stays after a copy.
const COPIED_FOR: Duration = Duration::from_millis(1500);

/// The copy button beside what a [`CodeBlock`] copies, as but-ui-react's `CopyButton`: a small
/// ghost in `muted_foreground`, a step quieter than what it copies, and for a moment after the
/// press a tick and "Copied!".
pub fn copy_button(
    id: ElementId,
    label: &'static str,
    on_copy: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Button {
    // Each press counts, so only the last one's timer takes the tick away.
    let state = window.use_keyed_state(id.clone(), cx, |_, _| (0u32, false));
    let copied = state.read(cx).1;
    let theme = Theme::get(cx);
    icon_button(id, if copied { Icon::Tick } else { Icon::Copy })
        .small()
        .aria_label(label)
        .tooltip(if copied { "Copied!" } else { label })
        .ink(theme.muted_foreground, theme.hover)
        .on_click(move |_, window, cx| {
            on_copy(window, cx);
            let press = state.update(cx, |(presses, copied), cx| {
                *presses += 1;
                *copied = true;
                cx.notify();
                *presses
            });
            let state = state.clone();
            cx.spawn(async move |cx| {
                cx.background_executor().timer(COPIED_FOR).await;
                state.update(cx, |(presses, copied), cx| {
                    if *presses == press {
                        *copied = false;
                        cx.notify();
                    }
                });
            })
            .detach();
        })
}
