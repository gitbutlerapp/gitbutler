//! Accounts: the GitButler account, on General, and on Integrations the forge accounts pull
//! requests and CI go through. Connecting one is a page of its own under Integrations: GitHub's
//! browser sign-in, or a token, for GitHub Enterprise and self-hosted GitLab with the server's
//! URL.

use std::time::Duration;

use gpui::{
    AnyElement, ClickEvent, Context, Entity, Focusable as _, SharedString, Window, div, prelude::*,
};

use super::{Card, Row, SettingsView};
use crate::backend::Forge;
use crate::backend::accounts::{self, Account};
use crate::backend::run;
use crate::clipboard;
use crate::theme::Theme;
use crate::ui::person::account_avatar;
use crate::ui::text_input::{InputEvent, TextInput};
use crate::ui::{
    ButtonStyle, Icon, LogoName, Text, button, dp, field, h_flex, logo, segmented, select_disabled,
    text_link, v_flex,
};

/// Where GitHub's browser sign-in takes the code.
const GITHUB_DEVICE_PAGE: &str = "https://github.com/login/device";

/// How long to wait for the browser sign-in, asking every few seconds.
const SIGN_IN_WAIT: Duration = Duration::from_secs(15 * 60);
const SIGN_IN_POLL: Duration = Duration::from_secs(5);

/// The accounts as last read, and any sign-in under way.
#[derive(Default)]
pub(super) struct Accounts {
    list: Vec<Account>,
    /// The Connect page shown over Integrations.
    pub(super) adding: Option<Adding>,
    /// GitHub's browser sign-in, waiting: the code the user enters there.
    github_code: Option<SharedString>,
    /// GitButler's sign-in, waiting for the token its page shows.
    login: Option<Entity<TextInput>>,
}

pub(super) struct Adding {
    forge: Forge,
    /// GitHub's browser sign-in, rather than a token.
    browser: bool,
    /// GitHub Enterprise or self-hosted GitLab, whose URL `other` takes.
    self_hosted: bool,
    token: Entity<TextInput>,
    /// The field before the token, when it's asked for: the server's URL, the account's
    /// email on Bitbucket, or the organization on Azure DevOps.
    other: Entity<TextInput>,
}

impl Adding {
    fn asks_other(&self) -> bool {
        self.self_hosted || matches!(self.forge, Forge::Bitbucket | Forge::Azure)
    }

    /// The page's name, after Integrations in the crumbs.
    pub(super) fn title(&self) -> String {
        format!("Connect {}", self.forge.name())
    }

    /// What the token needs, and where it's made when that's somewhere known.
    fn help(&self) -> (&'static str, Option<&'static str>) {
        match (self.forge, self.self_hosted) {
            (Forge::GitHub, false) => (
                "A classic token with the repo scope.",
                Some("https://github.com/settings/tokens"),
            ),
            (Forge::GitHub, true) => (
                "A classic token with the repo scope, from that server.",
                None,
            ),
            (Forge::GitLab, false) => (
                "A personal access token with the api scope.",
                Some("https://gitlab.com/-/user_settings/personal_access_tokens"),
            ),
            (Forge::GitLab, true) => ("A token with the api scope, made on that server.", None),
            (Forge::Bitbucket, _) => (
                "An Atlassian API token with scopes.",
                Some("https://id.atlassian.com/manage-profile/security/api-tokens"),
            ),
            (Forge::Azure, _) => (
                "A personal access token with Code (Read & write) and Build (Read), made in \
                 that organization's user settings.",
                None,
            ),
            // Nothing offers to add a GitButler Code token.
            (Forge::GitButler, _) => ("", None),
        }
    }
}

/// What a forge's row says on Integrations, and its Connect page's.
fn forge_about(forge: Forge) -> &'static str {
    match forge {
        Forge::GitHub => "Sign in with the browser, or a token.",
        Forge::GitLab => "On gitlab.com or your own server.",
        Forge::Bitbucket => "On bitbucket.org.",
        Forge::Azure => "On dev.azure.com.",
        Forge::GitButler => "",
    }
}

/// A forge's mark, for those that have one.
fn forge_logo(forge: Forge, theme: &Theme, cx: &gpui::App) -> Option<gpui::Img> {
    let name = match forge {
        Forge::GitHub => LogoName::Github,
        Forge::GitLab => LogoName::Gitlab,
        Forge::Bitbucket => LogoName::Bitbucket,
        Forge::Azure | Forge::GitButler => return None,
    };
    Some(logo(name, false, theme, cx))
}

impl SettingsView {
    pub(super) fn load_accounts(&mut self, cx: &mut Context<Self>) {
        // Another app may have signed in or out meanwhile.
        self.store.update(cx, |store, cx| store.load_account(cx));
        cx.spawn(async move |this, cx| {
            if let Ok(list) = run(|| Ok(accounts::accounts())).await {
                this.update(cx, |this, cx| {
                    this.accounts.list = list;
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// Show `forge`'s Connect page: GitHub's at its browser sign-in, the others at a token.
    fn start_adding(&mut self, forge: Forge, window: &mut Window, cx: &mut Context<Self>) {
        let token = cx.new(|cx| TextInput::new("Paste a token", false, cx).masked());
        let placeholder = match forge {
            Forge::Bitbucket => "you@example.com",
            Forge::Azure => "your-organization",
            Forge::GitLab => "https://gitlab.example.com",
            _ => "https://github.example.com/api/v3",
        };
        let other = cx.new(|cx| TextInput::new(placeholder, false, cx));
        // Enter adds it and Esc goes back from either field, as the URL or email comes first.
        for field in [&token, &other] {
            cx.subscribe_in(field, window, |this, _, event, window, cx| match event {
                InputEvent::Submit => this.add_token(window, cx),
                InputEvent::Cancel => this.stop_adding(cx),
                InputEvent::Changed => {}
            })
            .detach();
        }
        self.accounts.adding = Some(Adding {
            forge,
            browser: forge == Forge::GitHub,
            self_hosted: false,
            token,
            other,
        });
        self.focus_adding(window, cx);
        cx.notify();
    }

    /// Back to Integrations, ending a browser sign-in under way.
    pub(super) fn stop_adding(&mut self, cx: &mut Context<Self>) {
        self.accounts.adding = None;
        self.accounts.github_code = None;
        cx.notify();
    }

    /// Switch the Connect page between the browser, a token and the forge's own server.
    fn adding_mode(
        &mut self,
        browser: bool,
        self_hosted: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(adding) = &mut self.accounts.adding {
            (adding.browser, adding.self_hosted) = (browser, self_hosted);
        }
        self.accounts.github_code = None;
        self.focus_adding(window, cx);
        cx.notify();
    }

    /// The first field the Connect page asks for.
    fn focus_adding(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(adding) = self
            .accounts
            .adding
            .as_ref()
            .filter(|adding| !adding.browser)
        else {
            return;
        };
        let first = if adding.asks_other() {
            &adding.other
        } else {
            &adding.token
        };
        window.focus(&first.focus_handle(cx), cx);
    }

    fn add_token(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(adding) = self
            .accounts
            .adding
            .as_ref()
            .filter(|adding| !adding.browser)
        else {
            return;
        };
        // Enter in the URL or email goes on to the token, while there's none, and back to
        // them while they're empty.
        for (field, asked) in [(&adding.token, true), (&adding.other, adding.asks_other())] {
            if asked && field.read(cx).text().trim().is_empty() {
                return window.focus(&field.focus_handle(cx), cx);
            }
        }
        let (forge, self_hosted) = (adding.forge, adding.self_hosted);
        let token = adding.token.read(cx).text().to_owned();
        let other = adding.other.read(cx).text().to_owned();
        cx.spawn(async move |this, cx| {
            let added = run(move || {
                if self_hosted {
                    accounts::add_self_hosted_token(forge, other, token)
                } else {
                    accounts::add_token(forge, token, other)
                }
            })
            .await;
            this.update(cx, |this, cx| {
                match added {
                    // Back to Integrations, where it's listed; a failure keeps what was typed.
                    Ok(who) => {
                        this.stop_adding(cx);
                        this.store.update(cx, |store, cx| {
                            store.retry_forges();
                            store.snack(format!("Added {who} on {}", forge.name()), cx)
                        })
                    }
                    Err(err) => this.error("Couldn't add the account", err, cx),
                }
                this.load_accounts(cx);
            })
            .ok();
        })
        .detach();
    }

    /// GitHub's browser sign-in: open the page, put the code on the clipboard, and wait
    /// for the user to finish there. The wait outlives Settings, so finishing in the
    /// browser after closing it still adds the account. A code that runs out while Settings
    /// shows it gives way to a new one, once.
    fn sign_in_to_github(&mut self, cx: &mut Context<Self>) {
        let store = self.store.clone();
        // The row that shows the code says it's on the clipboard.
        let show = |this: &mut Self, code: &SharedString, cx: &mut Context<Self>| {
            clipboard::copy_silently(code.to_string(), cx);
            this.accounts.github_code = Some(code.clone());
            cx.notify();
        };
        cx.spawn(async move |this, cx| {
            let (mut code, mut device) = match run(accounts::start_github_sign_in).await {
                Ok((code, device)) => (SharedString::from(code), device),
                Err(err) => {
                    this.update(cx, |this, cx| {
                        this.error("Couldn't start signing in", err, cx)
                    })
                    .ok();
                    return;
                }
            };
            this.update(cx, |this, cx| {
                show(this, &code, cx);
                cx.open_url(GITHUB_DEVICE_PAGE);
            })
            .ok();
            let (mut waited, mut renewed) = (std::time::Instant::now(), false);
            let outcome = loop {
                cx.background_executor().timer(SIGN_IN_POLL).await;
                // This sign-in is the one Settings shows: Cancel, or starting another, ends it,
                // while closing Settings doesn't.
                let shown = (this.update(cx, |this, _| {
                    this.accounts.github_code.as_ref() == Some(&code)
                }))
                .ok();
                if shown == Some(false) {
                    return;
                }
                let asked = device.clone();
                match run(move || accounts::github_signed_in(&asked)).await {
                    Ok(None) if waited.elapsed() < SIGN_IN_WAIT => continue,
                    Ok(Some(who)) => break Ok(Some(who)),
                    Err(err) if !accounts::github_code_expired(&err) => break Err(err),
                    // Left unfinished, as when they added a token instead.
                    _ if renewed || shown.is_none() => break Ok(None),
                    _ => {}
                }
                let (new, new_device) = match run(accounts::start_github_sign_in).await {
                    Ok((new, device)) => (SharedString::from(new), device),
                    Err(err) => break Err(err),
                };
                // Unless it was cancelled meanwhile. The page opened for the first takes it.
                let replaced = this.update(cx, |this, cx| {
                    let current = this.accounts.github_code.as_ref() == Some(&code);
                    if current {
                        show(this, &new, cx);
                    }
                    current
                });
                if !replaced.unwrap_or(false) {
                    return;
                }
                (code, device, waited, renewed) =
                    (new, new_device, std::time::Instant::now(), true);
            };
            store.update(cx, |store, cx| match &outcome {
                Ok(Some(who)) => {
                    store.retry_forges();
                    store.snack(format!("Signed in to GitHub as {who}"), cx)
                }
                // Its code goes from Settings, and nothing more: a snackbar could take the place
                // of one saying the account was added another way meanwhile.
                Ok(None) => {}
                Err(err) => store.failed("Couldn't sign in to GitHub", err, cx),
            });
            this.update(cx, |this, cx| {
                if this.accounts.github_code.as_ref() == Some(&code) {
                    this.accounts.github_code = None;
                    // Signed in from its Connect page, which goes back to Integrations.
                    if matches!(outcome, Ok(Some(_))) {
                        this.accounts.adding = None;
                    }
                }
                this.load_accounts(cx);
            })
            .ok();
        })
        .detach();
    }

    /// GitButler's sign-in: its page shows a token to paste back here.
    pub(super) fn log_in_to_gitbutler(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| TextInput::new("Paste the token", false, cx).masked());
        cx.subscribe(&input, |this, input, event, cx| match event {
            InputEvent::Submit => {
                let token = input.read(cx).text().to_owned();
                if token.trim().is_empty() {
                    return;
                }
                this.accounts.login = None;
                cx.spawn(async move |this, cx| {
                    let logged_in = run(move || accounts::gitbutler_log_in(&token)).await;
                    this.update(cx, |this, cx| {
                        match logged_in {
                            Ok(who) => this.store.update(cx, |store, cx| {
                                store.snack(format!("Signed in to GitButler as {}", who.name), cx)
                            }),
                            Err(err) => this.error("Couldn't sign in", err, cx),
                        }
                        // Whether AI can use GitButler's key changed with it.
                        this.forget_ai();
                        this.store.update(cx, |store, cx| store.load_account(cx));
                    })
                    .ok();
                })
                .detach();
            }
            InputEvent::Cancel => {
                this.accounts.login = None;
                cx.notify();
            }
            InputEvent::Changed => {}
        })
        .detach();
        window.focus(&input.focus_handle(cx), cx);
        self.accounts.login = Some(input);
        cx.notify();
        cx.spawn(async move |this, cx| {
            match run(accounts::gitbutler_login_url).await {
                Ok(url) => this.update(cx, |_, cx| cx.open_url(&url)).ok(),
                Err(err) => this
                    .update(cx, |this, cx| {
                        this.accounts.login = None;
                        this.error("Couldn't reach GitButler", err, cx)
                    })
                    .ok(),
            };
        })
        .detach();
    }

    /// The GitButler account, which General leads with.
    pub(super) fn gitbutler_row(&self, window: &Window, cx: &Context<Self>) -> Row {
        let theme = Theme::get(cx);
        let account = &self.store.read(cx).account;
        let user = account.user.as_ref();
        let gitbutler: AnyElement = match (user, &self.accounts.login) {
            (_, Some(input)) => token_field(input, None, "Sign in", window, theme, cx),
            (Some(_), None) => button("log-out", "Sign out")
                .icon(Icon::Logout)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.forget_ai();
                    this.store.update(cx, |store, cx| store.sign_out(cx))
                }))
                .into_any_element(),
            (None, None) => button("log-in", "Sign in…")
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.log_in_to_gitbutler(window, cx)
                }))
                .into_any_element(),
        };
        match user.filter(|_| self.accounts.login.is_none()) {
            // Who's signed in leads, as the account's cell in 🍑 But UI.
            Some(user) => {
                // With no name or login, the name is the email already.
                let description = match user.email.as_ref().filter(|email| **email != user.name) {
                    Some(email) => format!("{email} · GitButler account"),
                    None => "GitButler account".into(),
                };
                Row::new(user.name.clone(), description, gitbutler)
                    .with_leading(account_avatar(user, account.avatar.clone(), 28., theme))
                    .with_keywords("GitButler sign out AI key")
            }
            None => {
                let description = match &self.accounts.login {
                    Some(_) => "Sign in on the page that opened, then paste the token it shows.",
                    None => "Sign in to use GitButler's AI key, with no key of your own.",
                };
                Row::new("GitButler", description, gitbutler)
            }
        }
    }

    /// Integrations: the forge accounts connected, then a forge each to connect another on.
    pub(super) fn integration_cards(&self, cx: &Context<Self>) -> Vec<Card> {
        let theme = Theme::get(cx);
        let mut connected = Vec::new();
        for account in &self.accounts.list {
            let id = account.id.clone();
            // By forge too, as a GitHub and a GitLab account can share a username, and a shared
            // id takes the second's clicks as the first's.
            let key = format!("forget-{}-{}", account.forge.name(), account.label);
            let forget = match account.browser() {
                true => button(SharedString::from(key), "Sign out").icon(Icon::Logout),
                false => button(SharedString::from(key), "Remove"),
            }
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let id = id.clone();
                this.apply(
                    "Couldn't forget the account",
                    move || accounts::forget(id),
                    Self::load_accounts,
                    cx,
                )
            }));
            let row = Row::new(account.name.clone(), account.how, forget)
                .with_keywords("account forge sign out remove");
            connected.push(match forge_logo(account.forge, theme, cx) {
                Some(logo) => row.with_leading(logo),
                None => row,
            });
        }
        let add = [Forge::GitHub, Forge::GitLab, Forge::Bitbucket, Forge::Azure].map(|forge| {
            let connect = button(
                SharedString::from(format!("connect-{}", forge.name())),
                "Connect",
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.start_adding(forge, window, cx)
            }));
            let row = Row::new(forge.name(), forge_about(forge), connect)
                .with_keywords("add account token sign in forge");
            match forge_logo(forge, theme, cx) {
                Some(logo) => row.with_leading(logo),
                None => row,
            }
        });
        vec![
            Card::new(None, connected),
            Card::new(Some("Add an account"), add.into()),
        ]
    }

    /// A forge's Connect page: how to sign in, the fields that asks for, and the buttons that
    /// add the account or go back.
    pub(super) fn connect_cards(&self, window: &Window, cx: &Context<Self>) -> Vec<Card> {
        let Some(adding) = &self.accounts.adding else {
            return Vec::new();
        };
        let theme = Theme::get(cx);
        let forge = adding.forge;
        let modes: Vec<(&'static str, bool, bool)> = match forge {
            Forge::GitHub => vec![
                ("Browser", true, false),
                ("Token", false, false),
                ("Enterprise", false, true),
            ],
            Forge::GitLab => vec![
                ("gitlab.com", false, false),
                ("Your own server", false, true),
            ],
            _ => Vec::new(),
        };
        let current = (adding.browser, adding.self_hosted);
        // As wide as its labels, not the form.
        let modes = (!modes.is_empty()).then(|| {
            h_flex().child(segmented(
                false,
                theme,
                modes.into_iter().map(|(label, browser, self_hosted)| {
                    let segment = div()
                        .id(SharedString::from(format!("connect-mode-{label}")))
                        .child(label)
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.adding_mode(browser, self_hosted, window, cx)
                        }));
                    (segment, (browser, self_hosted) == current)
                }),
            ))
        });
        let focused = |input: &Entity<TextInput>| input.focus_handle(cx).is_focused(window);
        let labelled = |label: &'static str, input: &Entity<TextInput>| {
            v_flex()
                .gap(dp(6.))
                .child(
                    div()
                        .text_12()
                        .text_color(theme.muted_foreground)
                        .child(label),
                )
                .child(field(input, focused(input), theme))
        };
        let hint = |text: SharedString| {
            div()
                .text_12()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let code = self.accounts.github_code.clone();
        let mut body = v_flex().gap(dp(12.)).children(modes);
        let footer = h_flex().w_full().gap(dp(8.)).justify_end();
        let cancel = button("connect-cancel", "Cancel")
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.stop_adding(cx)));
        let footer = match (adding.browser, code) {
            (true, Some(code)) => {
                let copied = code.clone();
                body = body
                    .child(
                        h_flex()
                            .gap(dp(8.))
                            .child(
                                select_disabled(
                                    "github-code",
                                    code,
                                    "It's on your clipboard",
                                    theme,
                                )
                                .flex_1(),
                            )
                            .child(button("copy-code", "Copy code").on_click(cx.listener(
                                move |this, _: &ClickEvent, _, cx| {
                                    clipboard::copy(&this.store, copied.to_string(), cx)
                                },
                            ))),
                    )
                    .child(hint(
                        "Enter it on the page that opened. It's on your clipboard.".into(),
                    ));
                footer
                    .justify_between()
                    .child(hint("Waiting for GitHub…".into()))
                    .child(cancel)
            }
            (true, None) => {
                body = body.child(hint("Sign in on github.com with a one-time code.".into()));
                footer.child(cancel).child(
                    button("connect-browser", "Sign in with GitHub")
                        .style(ButtonStyle::Pop)
                        .on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.sign_in_to_github(cx)),
                        ),
                )
            }
            (false, _) => {
                let other = match (forge, adding.self_hosted) {
                    (Forge::Bitbucket, _) => Some("Email"),
                    (Forge::Azure, _) => Some("Organization"),
                    (Forge::GitHub, true) => Some("API URL"),
                    (_, true) => Some("Server URL"),
                    _ => None,
                };
                let token = match forge {
                    Forge::Bitbucket => "API token",
                    _ => "Token",
                };
                let (help, make) = adding.help();
                body = body
                    .children(other.map(|label| labelled(label, &adding.other)))
                    .child(labelled(token, &adding.token))
                    .child(
                        h_flex()
                            .gap(dp(4.))
                            .text_12()
                            .child(hint(help.into()))
                            .children(make.map(|url| {
                                text_link(
                                    "make-token",
                                    "Make a token",
                                    move |_, _, cx| cx.open_url(url),
                                    theme,
                                )
                            })),
                    );
                footer.child(cancel).child(
                    button("connect-add", "Add account")
                        .icon(Icon::Tick)
                        .style(ButtonStyle::Pop)
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.add_token(window, cx)
                        })),
                )
            }
        };
        let row = Row::new(forge.name(), forge_about(forge), div()).with_below(body);
        let row = match forge_logo(forge, theme, cx) {
            Some(logo) => row.with_leading(logo),
            None => row,
        };
        vec![Card::new(None, vec![row]).with_footer(footer)]
    }
}

/// A masked token field, with another field (a URL or an email) before it when given, and
/// `submit`, which sends it.
fn token_field(
    token: &Entity<TextInput>,
    other: Option<&Entity<TextInput>>,
    submit: &'static str,
    window: &Window,
    theme: &Theme,
    cx: &Context<SettingsView>,
) -> AnyElement {
    let focused = |input: &Entity<TextInput>| input.focus_handle(cx).is_focused(window);
    let buttons = h_flex()
        .gap(dp(6.))
        .child({
            let token = token.clone();
            button("cancel-token", "Cancel")
                .style(ButtonStyle::Ghost)
                .on_click(move |_, _, cx| token.update(cx, |_, cx| cx.emit(InputEvent::Cancel)))
        })
        .child({
            let token = token.clone();
            button("add-token", submit)
                .style(ButtonStyle::Pop)
                .on_click(move |_, _, cx| token.update(cx, |_, cx| cx.emit(InputEvent::Submit)))
        });
    let token = field(token, focused(token), theme);
    match other {
        // Two fields stack, with the buttons under them, so the row's text keeps its room.
        Some(other) => v_flex()
            .gap(dp(6.))
            .items_end()
            .child(field(other, focused(other), theme).w(dp(240.)))
            .child(token.w(dp(240.)))
            .child(buttons),
        None => h_flex().gap(dp(6.)).child(token.w(dp(180.))).child(buttons),
    }
    .into_any_element()
}
