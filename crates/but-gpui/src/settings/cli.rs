//! The `but` CLI's row on General and its card on the welcome: install it with a click, then
//! copy the command that gives coding agents GitButler's skill.

use gpui::{App, Context, Div, Entity, div, prelude::*};

use super::{Row, SettingsView};
use crate::clipboard;
use crate::state::Store;
use crate::theme::Theme;
use crate::ui::Text;
use crate::ui::illustration::{Illustration, illustration};
use crate::ui::{
    Button, CodeBlock, StatusLedVariant, button, code_block, dp, h_flex, status_led, v_flex,
};

const AGENT_SETUP: &str = "but agent setup";

const SETUP: &str = "Run this in a terminal to give your coding agents GitButler's skill, which \
                     they need to use the CLI well.";

fn install_button(
    id: &'static str,
    label: &'static str,
    store: &Entity<Store>,
    cx: &App,
) -> Button {
    let store = store.clone();
    match store.read(cx).installing_cli {
        true => button(id, label).waiting(Some("Waiting for the administrator password")),
        false => button(id, label)
            .on_click(move |_, _, cx| store.update(cx, |store, cx| store.install_cli(cx))),
    }
}

/// `but agent setup` as a terminal shows it, on code's ground, with a button that copies it.
fn agent_setup(id: &'static str, store: &Entity<Store>) -> CodeBlock {
    let store = store.clone();
    code_block(id, AGENT_SETUP)
        .prompt()
        .on_copy(move |code, _, cx| clipboard::copy(&store, code.to_string(), cx))
}

impl SettingsView {
    /// The CLI, and once it's installed, the skill for agents. Nothing until `but` has been
    /// looked for, which only macOS does.
    pub(super) fn cli_rows(&self, cx: &Context<Self>) -> Vec<Row> {
        const TITLE: &str = "Command-line interface";
        let store = &self.store;
        let keywords = "cli but install terminal agent skill";
        match store.read(cx).cli.as_ref() {
            None => Vec::new(),
            Some(Some(path)) => vec![
                Row::new(
                    TITLE,
                    format!("Installed at {}", path.display()),
                    install_button("settings-reinstall-cli", "Reinstall", store, cx)
                        .tooltip("Link this app's copy"),
                )
                .with_light(status_led(
                    "cli-light",
                    StatusLedVariant::Safe,
                    "Installed",
                    Theme::get(cx),
                ))
                .with_keywords(keywords),
                Row::new(
                    "Agent skill",
                    "Run once in a terminal, so your coding agents use the CLI well.",
                    div(),
                )
                .with_below(agent_setup("settings-copy-setup", store))
                .with_keywords(keywords),
            ],
            Some(None) => vec![
                Row::new(
                    TITLE,
                    "Lets you and your coding agents use GitButler from a terminal. macOS may ask \
                     for your password to put it in /usr/local/bin.",
                    install_button("settings-install-cli", "Install", store, cx),
                )
                .with_keywords(keywords),
            ],
        }
    }
}

/// The welcome's card: what the CLI is for, installed with a click, then the setup that gives
/// agents GitButler's skill. Nothing until `but` has been looked for, which only macOS does.
pub fn welcome_card(store: &Entity<Store>, theme: &Theme, cx: &App) -> Option<Div> {
    let installed = store.read(cx).cli.as_ref()?.is_some();
    let (title, body) = match installed {
        true => ("Set up your agents", SETUP),
        false => (
            "Let your agents use GitButler",
            "Install the command-line interface, and any coding agent can commit, branch and \
             push with GitButler.",
        ),
    };
    Some(
        h_flex()
            .w(dp(480.))
            .max_w_full()
            .p(dp(16.))
            .gap(dp(16.))
            .rounded(dp(theme.shape.popup))
            .border_1()
            .border_color(theme.border_subtle)
            .bg(theme.background)
            .child(illustration(Illustration::Terminal, theme, cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(dp(4.))
                    .child(
                        div()
                            .text_13()
                            .semibold()
                            .text_color(theme.foreground)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_12()
                            .body()
                            .text_color(theme.muted_foreground)
                            .child(body),
                    )
                    .when(installed, |el| {
                        el.child(
                            div()
                                .mt(dp(6.))
                                .child(agent_setup("welcome-copy-setup", store)),
                        )
                    }),
            )
            .when(!installed, |el| {
                el.child(install_button("welcome-install-cli", "Install", store, cx))
            }),
    )
}
