//! GitButler's design system on GPUI: the theme, read from but-ui's tokens, and the components
//! that have a counterpart in `@gitbutler/but-ui-react`.
//!
//! Each component's module names its counterparts in its first doc paragraph, as
//! "as but-ui-react's `Button`": the docs site reads that to mark those pages GPUI.
// Built into the GPUI client, where a panic quits GitButler.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    clippy::unimplemented,
    clippy::unreachable,
    clippy::allow_attributes,
    clippy::dbg_macro,
    clippy::let_underscore_must_use,
    clippy::undocumented_unsafe_blocks
)]
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::string_slice))]
#![cfg_attr(test, allow(clippy::disallowed_methods))]

pub mod clock;
pub mod easing;
pub mod file_icons;
pub mod illustration;
pub mod modal;
#[expect(
    clippy::disallowed_methods,
    reason = "where colours are made, from but-ui's tokens or a colour scheme"
)]
pub mod theme;

mod activity_chart;
mod avatar;
mod badge;
mod breadcrumbs;
mod button;
mod byline;
mod checkbox;
mod code_block;
mod commit_box;
mod crumb_menu;
mod diff_stats;
mod empty_state;
mod file_list;
mod file_status_badge;
mod focus;
mod fonts;
mod icon;
mod keys;
mod layout;
mod list_row;
mod logo;
mod looping;
mod machine_status;
mod meta_count;
mod meta_part;
mod popup;
mod radio;
mod range;
mod rank_row;
mod running_name;
mod segmented;
mod select;
mod selectable_card;
mod sidebar_row;
mod skeleton_bone;
mod snackbar;
mod split_preview;
mod status_bar;
mod status_led;
mod switch;
mod switch_button;
mod tabs;
mod tag;
mod text;
mod text_link;
mod toast;
mod toggle_group;
mod tooltip;

pub use activity_chart::*;
pub use avatar::*;
pub use badge::*;
pub use breadcrumbs::*;
pub use button::*;
pub use byline::*;
pub use checkbox::*;
pub use code_block::*;
pub use commit_box::*;
pub use crumb_menu::*;
pub use diff_stats::*;
pub use empty_state::*;
pub use file_list::*;
pub use file_status_badge::*;
pub use focus::*;
pub use fonts::*;
pub use icon::*;
pub use keys::*;
pub use layout::*;
pub use list_row::*;
pub use logo::*;
pub use looping::*;
pub use machine_status::*;
pub use meta_count::*;
pub use meta_part::*;
pub use popup::*;
pub use radio::*;
pub use range::*;
pub use rank_row::*;
pub use segmented::*;
pub use select::*;
pub use selectable_card::*;
pub use sidebar_row::*;
pub use skeleton_bone::*;
pub use snackbar::*;
pub use split_preview::*;
pub use status_bar::*;
pub use status_led::*;
pub use switch::*;
pub use switch_button::*;
pub use tabs::*;
pub use tag::*;
pub use text::*;
pub use text_link::*;
pub use toast::*;
pub use toggle_group::*;
pub use tooltip::*;

/// Draws SVGs in tests, which have no app to take the renderer from. Their text isn't drawn.
#[cfg(test)]
fn test_svg_renderer() -> gpui::SvgRenderer {
    use std::sync::Arc;
    let no_text = gpui::TextSystem::new(Arc::new(gpui::NoopTextSystem::new()));
    gpui::SvgRenderer::new(Arc::new(Assets), Arc::new(no_text))
}
