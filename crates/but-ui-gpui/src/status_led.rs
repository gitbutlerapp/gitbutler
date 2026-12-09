//! A small light for whether something is up, as but-ui-react's `StatusLed`.

use gpui::{Div, ElementId, SharedString, Stateful, div, prelude::*};

use crate::theme::Theme;
use crate::*;

/// What a [`status_led`] shows, as React's `StatusLedVariant`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusLedVariant {
    /// Lit green: up and fine, as a machine that is online.
    Safe,
    /// Lit amber: up but needs a look, as a machine that is reconnecting.
    Warning,
    /// Unlit: not there, as a machine that is offline.
    Gray,
}

/// An 8px light, as a machine's online light beside its name. `label` says what it shows
/// ("Online", "Offline"), for a screen reader. Say more, such as when it was last seen, in a
/// tooltip on it.
pub fn status_led(
    id: impl Into<ElementId>,
    variant: StatusLedVariant,
    label: impl Into<SharedString>,
    theme: &Theme,
) -> Stateful<Div> {
    let colour = match variant {
        StatusLedVariant::Safe => theme.success_mark,
        StatusLedVariant::Warning => theme.warning_mark,
        StatusLedVariant::Gray => theme.border,
    };
    div()
        .id(id)
        .flex_none()
        .size(dp(8.))
        .rounded_full()
        .bg(colour)
        .role(gpui::Role::Image)
        .aria_label(label.into())
}
