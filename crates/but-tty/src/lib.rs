//! Ghostty's colour configuration, which GitButler's theme reads, and, with the `terminal`
//! feature, a terminal without a screen: the user's shell on a pseudo-terminal, emulated by
//! libghostty-vt. The feature is on by default. Without it nothing builds Ghostty, which takes Zig.

mod ghostty;
#[cfg(feature = "terminal")]
mod terminal;

pub use ghostty::{Colors, Ghostty, RgbColor};
#[cfg(feature = "terminal")]
pub use terminal::*;
