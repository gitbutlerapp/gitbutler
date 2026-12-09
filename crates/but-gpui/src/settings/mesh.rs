//! The Mesh row on General: whether this machine is in the mesh of the user's machines, and a
//! way in or out. Everything else the mesh does is in `state/mesh.rs`.

use gpui::{AnyElement, ClickEvent, Context, SharedString, prelude::*};

use super::{Row, SettingsView};
use crate::state::MeshState;
use crate::theme::Theme;
use crate::ui::{Icon, StatusLedVariant, button, icon_at, status_led};

impl SettingsView {
    pub(super) fn mesh_row(&self, cx: &Context<Self>) -> Row {
        let mesh = &self.store.read(cx).mesh;
        let (description, control): (SharedString, Option<AnyElement>) = match &mesh.state {
            MeshState::Unknown => ("Checking…".into(), None),
            MeshState::Unavailable(why) => (why.clone().into(), None),
            MeshState::SignedOut if mesh.signing_in => (
                "Approve this machine on the page that opened.".into(),
                Some(
                    button("mesh-sign-in", "Sign in…")
                        .small()
                        .busy(Some("Waiting for the browser"))
                        .into_any_element(),
                ),
            ),
            MeshState::SignedOut => (
                "Sign in to see unfinished work on your other machines beside each project, and \
                 show them this one's."
                    .into(),
                Some(
                    button("mesh-sign-in", "Sign in…")
                        .small()
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.store.update(cx, |store, cx| store.mesh_sign_in(cx))
                        }))
                        .into_any_element(),
                ),
            ),
            MeshState::Connected(connection) => {
                let machine = connection.machine.clone();
                (
                    match connection.daemon_running {
                        true => {
                            format!("Projects you watch on {machine} show on your other machines.")
                        }
                        false => format!(
                            "Its daemon isn't running, so your other machines don't see \
                             {machine}'s work. Run `but mesh service restart`."
                        ),
                    }
                    .into(),
                    Some(
                        button("mesh-sign-out", "Leave mesh")
                            .small()
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                let store = this.store.clone();
                                let message = format!("Take {machine} out of your mesh?");
                                this.app.update_later(window, cx, move |app, window, cx| {
                                    app.confirm_then(
                                        None,
                                        message,
                                        "Its daemon stops, and your other machines no longer \
                                         see its work. Its repositories stay as they are.",
                                        "Leave mesh",
                                        window,
                                        cx,
                                        move |_, cx| {
                                            store.update(cx, |store, cx| store.mesh_sign_out(cx))
                                        },
                                    )
                                });
                            }))
                            .into_any_element(),
                    ),
                )
            }
        };
        let row = Row::new(
            "Mesh",
            description,
            control.unwrap_or_else(|| gpui::div().into_any_element()),
        )
        .with_leading(icon_at(Icon::Laptop, 28.).text_color(Theme::get(cx).muted_foreground));
        match &mesh.state {
            // Lit while this machine's work reaches the others, amber while its daemon is down.
            MeshState::Connected(connection) => {
                let (variant, label) = match connection.daemon_running {
                    true => (StatusLedVariant::Safe, "Online"),
                    false => (StatusLedVariant::Warning, "Daemon stopped"),
                };
                row.with_light(status_led("mesh-light", variant, label, Theme::get(cx)))
                    .with_keywords(format!("{} sign out", connection.login))
            }
            _ => row,
        }
    }
}
