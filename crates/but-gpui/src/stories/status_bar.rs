use gpui::{AnyElement, Context, Div, Window, prelude::*};

use super::{Example, example, page};
use crate::theme::Theme;
use crate::ui::{
    ButtonStyle, Icon, StatusNote, StatusOperation, StatusOperationKind, StatusTone, button, dp,
    h_flex, status_alert, status_bar, status_hint, status_location, status_note, status_operation,
    status_text, v_flex,
};

/// The width the docs site's ground gives a bar, and the narrow window two stories try.
const WIDE: f32 = 720.;
const NARROW: f32 = 480.;

fn bar(
    width: f32,
    start: impl IntoIterator<Item = AnyElement>,
    end: impl IntoIterator<Item = AnyElement>,
    theme: &Theme,
) -> AnyElement {
    status_bar(start, end, theme)
        .w(dp(width))
        .rounded(dp(theme.shape.control))
        .into_any_element()
}

fn note(id: &'static str, note: StatusNote, theme: &Theme) -> AnyElement {
    let name = note.label.clone().unwrap_or_else(|| id.into());
    status_note(id, name, note, theme).into_any_element()
}

fn fetched(id: &'static str, ago: &'static str, theme: &Theme) -> AnyElement {
    note(
        id,
        StatusNote::new(format!("Fetched {ago}")).icon(Icon::Refresh),
        theme,
    )
}

fn commands(id: &'static str, theme: &Theme) -> AnyElement {
    note(
        id,
        StatusNote::new("⌘K Commands").icon(Icon::Keyboard),
        theme,
    )
}

fn hint(keys: &str, label: &'static str, theme: &Theme) -> AnyElement {
    status_hint(keys, label, theme).into_any_element()
}

fn conflicts(
    commits: Option<(&'static str, &'static str)>,
    files: Option<(&'static str, &'static str)>,
    theme: &Theme,
) -> AnyElement {
    let warning = |(id, label): (&'static str, &'static str), icon| {
        note(
            id,
            StatusNote::new(label).tone(StatusTone::Warning).icon(icon),
            theme,
        )
    };
    status_alert(
        (commits.map(|c| warning(c, Icon::Commit)).into_iter())
            .chain(files.map(|f| warning(f, Icon::Diff))),
        theme,
    )
    .into_any_element()
}

fn location(place: &'static str, theme: &Theme) -> AnyElement {
    status_location(None, place, theme).into_any_element()
}

fn row(items: impl IntoIterator<Item = AnyElement>) -> Div {
    h_flex().gap(dp(12.)).children(items)
}

fn column(items: impl IntoIterator<Item = AnyElement>) -> AnyElement {
    v_flex()
        .items_start()
        .gap(dp(12.))
        .children(items)
        .into_any_element()
}

/// The stories of `StatusBar.stories.tsx`, each under its docs site id.
pub(super) const EXAMPLES: [Example; 20] = [
    Example {
        id: "components-statusbar--default",
        name: "Default",
        draw: |theme| {
            bar(
                WIDE,
                [
                    fetched("default-fetched", "2m ago", theme),
                    note(
                        "default-unread",
                        StatusNote::new("1 unread").icon(Icon::Commit),
                        theme,
                    ),
                    location("Main worktree", theme),
                ],
                [
                    hint("R", "Rename", theme),
                    commands("default-commands", theme),
                ],
                theme,
            )
        },
    },
    Example {
        id: "components-statusbar--conflicted-commits",
        name: "Conflicted Commits",
        draw: |theme| {
            bar(
                WIDE,
                [
                    fetched("cc-fetched", "just now", theme),
                    conflicts(Some(("cc-commits", "2 commits")), None, theme),
                    location("Main worktree", theme),
                ],
                [
                    hint("⌘Z", "Undo update from upstream", theme),
                    commands("cc-commands", theme),
                ],
                theme,
            )
        },
    },
    Example {
        id: "components-statusbar--files-in-linked-worktree",
        name: "Files In Linked Worktree",
        draw: |theme| {
            bar(
                WIDE,
                [
                    fetched("lw-fetched", "2m ago", theme),
                    conflicts(None, Some(("lw-files", "3 uncommitted files")), theme),
                    location("feature-x", theme),
                ],
                [
                    hint("⌘B", "Pull Request", theme),
                    hint("R", "Rename", theme),
                    hint("⌘R", "Fetch", theme),
                    commands("lw-commands", theme),
                ],
                theme,
            )
        },
    },
    Example {
        id: "components-statusbar--notes",
        name: "Notes",
        draw: |theme| {
            let glyph = |id, tone, icon| {
                let note = StatusNote::default().tone(tone).icon(icon);
                status_note(id, id, note, theme).into_any_element()
            };
            column([
                row([
                    fetched("notes-fetched", "2m ago", theme),
                    note(
                        "notes-unread",
                        StatusNote::new("1 unread").icon(Icon::Commit),
                        theme,
                    ),
                    glyph("1 unread", StatusTone::Default, Icon::Commit),
                ])
                .into_any_element(),
                row([
                    note(
                        "notes-conflicts",
                        StatusNote::new("With conflicts")
                            .tone(StatusTone::Warning)
                            .icon(Icon::Warning),
                        theme,
                    ),
                    glyph("With conflicts", StatusTone::Warning, Icon::Warning),
                    note(
                        "notes-fetch",
                        StatusNote::new("Couldn’t fetch")
                            .tone(StatusTone::Warning)
                            .icon(Icon::Refresh),
                        theme,
                    ),
                ])
                .into_any_element(),
                row([
                    note(
                        "notes-ci",
                        StatusNote::new("CI failed")
                            .tone(StatusTone::Danger)
                            .icon(Icon::Cross),
                        theme,
                    ),
                    glyph("CI failed", StatusTone::Danger, Icon::Cross),
                ])
                .into_any_element(),
            ])
        },
    },
    Example {
        id: "components-statusbar--conflicts-alert",
        name: "Conflicts Alert",
        draw: |theme| {
            conflicts(
                Some(("alert-commits", "3 commits")),
                Some(("alert-files", "2 uncommitted files")),
                theme,
            )
        },
    },
    Example {
        id: "components-statusbar--fetch-failed",
        name: "Fetch Failed",
        draw: |theme| {
            bar(
                WIDE,
                [
                    note(
                        "ff-fetch",
                        StatusNote::new("Couldn’t fetch")
                            .tone(StatusTone::Warning)
                            .icon(Icon::Refresh),
                        theme,
                    ),
                    location("Main worktree", theme),
                ],
                [
                    hint("⌘B", "Pull Request", theme),
                    hint("R", "Rename", theme),
                    hint("⌘R", "Fetch", theme),
                    commands("ff-commands", theme),
                ],
                theme,
            )
        },
    },
    Example {
        id: "components-statusbar--going-through-files",
        name: "Going Through Files",
        draw: |theme| {
            bar(
                WIDE,
                [
                    fetched("gf-fetched", "just now", theme),
                    status_text("File 12 of 36", theme).into_any_element(),
                ],
                [
                    hint("⌘Z", "Undo update from upstream", theme),
                    commands("gf-commands", theme),
                ],
                theme,
            )
        },
    },
    Example {
        id: "components-statusbar--dev-button",
        name: "Dev Button",
        draw: |theme| {
            bar(
                WIDE,
                [fetched("dev-fetched", "just now", theme)],
                [
                    hint("⌘Z", "Undo update from upstream", theme),
                    commands("dev-commands", theme),
                    button("dev-build", "Build and restart")
                        .small()
                        .style(ButtonStyle::Outline)
                        .icon(Icon::Play)
                        .into_any_element(),
                ],
                theme,
            )
        },
    },
    Example {
        id: "components-statusbar--moving",
        name: "Moving",
        draw: |theme| {
            bar(
                WIDE,
                [status_operation(
                    StatusOperation::new(StatusOperationKind::Move)
                        .subject(Some(Icon::Commit), "Add test file 18 to collection")
                        .at("to the top of")
                        .place(Some(Icon::Branch), "pl-branch-3"),
                    theme,
                )
                .into_any_element()],
                [hint("↩", "Drop here", theme), hint("Esc", "Cancel", theme)],
                theme,
            )
        },
    },
    Example {
        id: "components-statusbar--running",
        name: "Running",
        draw: |theme| {
            bar(
                WIDE,
                [status_operation(
                    StatusOperation::new(StatusOperationKind::Move)
                        .at("below")
                        .place(Some(Icon::Commit), "d6f0501")
                        .running(Some("3s".into())),
                    theme,
                )
                .into_any_element()],
                [commands("running-commands", theme)],
                theme,
            )
        },
    },
    Example {
        id: "components-statusbar--running-elsewhere",
        name: "Running Elsewhere",
        draw: |theme| {
            bar(
                WIDE,
                [status_operation(
                    StatusOperation::verb("Pushing main…", None)
                        .at("· 2 more")
                        .running(Some("3s".into())),
                    theme,
                )
                .into_any_element()],
                [commands("elsewhere-commands", theme)],
                theme,
            )
        },
    },
    Example {
        id: "components-statusbar--arranging",
        name: "Arranging",
        draw: |theme| {
            bar(
                WIDE,
                [
                    status_operation(StatusOperation::verb("Arranging tiles", None), theme)
                        .into_any_element(),
                ],
                [
                    hint("hjkl", "Move tile", theme),
                    hint("↩", "Done", theme),
                    hint("Esc", "Cancel", theme),
                    commands("arranging-commands", theme),
                ],
                theme,
            )
        },
    },
    Example {
        id: "components-statusbar--swapping",
        name: "Swapping",
        draw: |theme| {
            bar(
                WIDE,
                [status_operation(
                    StatusOperation::verb("Swapping tiles", None).at("press a tile’s letter"),
                    theme,
                )
                .into_any_element()],
                [
                    hint("Esc", "Cancel", theme),
                    commands("swapping-commands", theme),
                ],
                theme,
            )
        },
    },
    Example {
        id: "components-statusbar--selected",
        name: "Selected",
        draw: |theme| {
            bar(
                WIDE,
                [status_operation(
                    StatusOperation::verb("2 commits selected", Some(Icon::Commit)).subject(
                        None,
                        "drag them together, or right-click to squash, uncommit or discard them",
                    ),
                    theme,
                )
                .into_any_element()],
                [
                    hint("Esc", "Cancel", theme),
                    hint("F2", "Reword", theme),
                    hint("⌥⌘⌫", "Uncommit", theme),
                    commands("selected-commands", theme),
                ],
                theme,
            )
        },
    },
    Example {
        id: "components-statusbar--operations",
        name: "Operations",
        draw: |theme| {
            let op = |op: StatusOperation| status_operation(op, theme).into_any_element();
            let commit = Some(Icon::Commit);
            column([
                op(StatusOperation::new(StatusOperationKind::Move)
                    .subject(commit, "Add test file 18 to collection")
                    .at("to the top of")
                    .place(Some(Icon::Branch), "pl-branch-3")),
                op(StatusOperation::new(StatusOperationKind::Squash)
                    .subject(commit, "Fix typo in test file creation message")
                    .at("into")
                    .place(commit, "Add test file 20 and update content")),
                op(StatusOperation::new(StatusOperationKind::Amend)
                    .at("into")
                    .place(commit, "Fix typo in the error message")),
                op(StatusOperation::new(StatusOperationKind::Commit)
                    .at("to the top of")
                    .place(Some(Icon::Branch), "feature-x")),
                op(StatusOperation::new(StatusOperationKind::CherryPick)
                    .subject(commit, "Fix typo in the error message")
                    .at("below")
                    .place(commit, "Validate the email field")),
                op(StatusOperation::new(StatusOperationKind::Cut)
                    .subject(commit, "Fix typo in the error message")),
                op(StatusOperation::new(StatusOperationKind::Move)
                    .subject(commit, "3 commits")
                    .at("to a new stack")),
            ])
        },
    },
    Example {
        id: "components-statusbar--location",
        name: "Location",
        draw: |theme| location("Main worktree", theme),
    },
    Example {
        id: "components-statusbar--text",
        name: "Text",
        draw: |theme| status_text("File 12 of 36", theme).into_any_element(),
    },
    Example {
        id: "components-statusbar--hints",
        name: "Hints",
        draw: |theme| {
            column([
                hint("⌘Z", "Undo move commit", theme),
                hint("R", "Rename", theme),
            ])
        },
    },
    Example {
        id: "components-statusbar--narrow",
        name: "Narrow",
        draw: |theme| {
            bar(
                NARROW,
                [
                    fetched("narrow-fetched", "2m ago", theme),
                    conflicts(
                        Some(("narrow-commits", "3 commits")),
                        Some(("narrow-files", "2 uncommitted files")),
                        theme,
                    ),
                    note(
                        "narrow-unread",
                        StatusNote::new("1 unread").icon(Icon::Commit),
                        theme,
                    ),
                ],
                [
                    hint("R", "Rename", theme),
                    commands("narrow-commands", theme),
                ],
                theme,
            )
        },
    },
    Example {
        id: "components-statusbar--narrow-operation",
        name: "Narrow Operation",
        draw: |theme| {
            bar(
                NARROW,
                [status_operation(
                    StatusOperation::new(StatusOperationKind::Squash)
                        .subject(Some(Icon::Commit), "Fix typo in test file creation message")
                        .at("into")
                        .place(Some(Icon::Commit), "Add test file 20 and update content"),
                    theme,
                )
                .into_any_element()],
                [
                    hint("R", "Rename", theme),
                    commands("narrow-op-commands", theme),
                ],
                theme,
            )
        },
    },
];

pub struct StatusBarStory;

impl Render for StatusBarStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx);
        page(EXAMPLES.into_iter().map(|e| example(e, theme)))
    }
}
