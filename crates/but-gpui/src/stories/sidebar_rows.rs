use gpui::{AnyElement, Context, Div, Window, prelude::*};

use super::{Example, example, page};
use crate::navigator::authors_stack;
use crate::theme::Theme;
use crate::ui::person::author_avatar;
use crate::ui::{
    ButtonStyle, CommitPlace, Fold, Icon, MetaCountType, MetaStatusVariant, OperationKind,
    PullRequestState, SidebarRow, branch_item, button, chain_guides, commit_item, dp, empty_item,
    empty_state_tidy_start, group_label, icon_at, loading_item, machine_item, machine_status,
    meta_count, meta_status, missing_repo_item, more_item, operation_item, repo_item, row_divider,
    stack_caption, terminal_item, uncommitted_item, upstream_item, v_flex, worktree_item,
};

/// A sidebar card, as the Workspace tree stories' `Card`: a machine's header over its
/// repositories, a `row_divider` under it, all in one padded block, 334 wide, in a subtle ring.
fn card(theme: &Theme, repositories: impl IntoIterator<Item = Div>) -> Div {
    let header = machine_item(
        "machine",
        "pavel--macbook-pro-2",
        icon_at(Icon::Laptop, 14.).text_color(theme.muted_foreground),
        Some(machine_status("online", true, theme).into_any_element()),
    )
    .fold(Fold::Open)
    .build(theme);
    v_flex()
        .w(dp(334.))
        .flex_none()
        .overflow_hidden()
        .border_1()
        .border_color(theme.border_subtle)
        .rounded(dp(theme.shape.card))
        .bg(theme.background)
        .p(dp(8.))
        .child(header)
        .child(row_divider(theme))
        .children(repositories)
}

/// `rows` at their depths with their guides worked out from how deep each sits, as the stories'
/// `guided` does: a stack's branches on the line they hang from, and commits off their branch's
/// guide with their own glyphs.
fn laid_out(rows: Vec<(usize, SidebarRow)>) -> impl Iterator<Item = SidebarRow> {
    // Each row's parent, the last row above it a level up.
    let mut ancestors: Vec<usize> = Vec::new();
    let parents: Vec<Option<usize>> = (rows.iter().enumerate())
        .map(|(ix, (depth, _))| {
            let parent = depth
                .checked_sub(1)
                .and_then(|up| ancestors.get(up).copied());
            ancestors.truncate(*depth);
            ancestors.push(ix);
            parent
        })
        .collect();
    let in_stack = |ix: usize| {
        (parents.get(ix).copied().flatten())
            .and_then(|parent| rows.get(parent))
            .is_some_and(|(_, row)| row.holds_stack())
    };
    let chained: Vec<(usize, bool)> = (rows.iter().enumerate())
        .map(|(ix, (depth, _))| (*depth, in_stack(ix)))
        .collect();
    let guides = chain_guides(&chained);
    (rows.into_iter().zip(guides)).map(|((depth, row), guides)| row.depth(depth, guides))
}

/// One repository's rows, laid out as [`laid_out`] does, as the stories' `Repository` does, a
/// `row_divider` after them unless `last`.
pub(super) fn repository(theme: &Theme, last: bool, rows: Vec<(usize, SidebarRow)>) -> Div {
    v_flex()
        .children(laid_out(rows).map(|row| row.build(theme)))
        .when(!last, |el| el.child(row_divider(theme)))
}

fn age(value: &'static str, theme: &Theme) -> Div {
    meta_count(MetaCountType::Age, Some(value.into()), theme)
}

/// A count's next step in its place, as the stories' `push` and `update`.
fn step(id: &'static str, n: usize, style: ButtonStyle, glyph: Icon) -> AnyElement {
    button(id, n.to_string())
        .in_sidebar_row()
        .style(style)
        .icon(glyph)
        .into_any_element()
}

fn push(id: &'static str, n: usize) -> AnyElement {
    step(id, n, ButtonStyle::Info, Icon::ArrowUp)
}

fn update(id: &'static str, n: usize) -> AnyElement {
    step(id, n, ButtonStyle::Warning, Icon::ArrowDown)
}

/// The Workspace tree stories' `Tree`, `selected` naming the row picked, `solid` while its card
/// holds the keys.
fn tree(selected: &str, solid: bool, theme: &Theme) -> [Div; 2] {
    let is = |name: &str| selected == name;
    let but_dev = vec![
        (0, repo_item("repo", "but-dev", theme).fold(Fold::Open)),
        (
            1,
            worktree_item("main", "Main worktree", true, false, theme)
                .fold(Fold::Open)
                .meta(age("1d", theme))
                .action(update("update-main", 4)),
        ),
        (
            2,
            uncommitted_item("uncommitted", 19, None, theme).selected(is("uncommitted"), solid),
        ),
        (
            2,
            branch_item(
                "ios",
                "ios-push-handoff",
                None,
                false,
                is("ios-push-handoff"),
                theme,
            )
            .fold(Fold::Folded)
            .selected(is("ios-push-handoff"), solid)
            .action(push("push-ios", 7)),
        ),
        (
            2,
            stack_caption(
                "stack",
                2,
                "fix: retry stalled transfers",
                Some(false),
                theme,
            ),
        ),
        (
            3,
            branch_item(
                "retry",
                "fix: retry stalled transfers",
                Some((377, PullRequestState::Open)),
                false,
                false,
                theme,
            )
            .fold(Fold::Folded)
            .meta(meta_status(
                MetaStatusVariant::Working,
                Some("CI".into()),
                theme,
            ))
            .meta(age("8m", theme))
            .action(push("push-retry", 4)),
        ),
        (
            3,
            branch_item(
                "resume",
                "feat: resume work on another machine",
                Some((280, PullRequestState::Open)),
                false,
                false,
                theme,
            )
            .fold(Fold::Open)
            .meta(meta_status(
                MetaStatusVariant::Working,
                Some("CI".into()),
                theme,
            ))
            .action(push("push-resume", 7)),
        ),
        (
            4,
            commit_item(
                "c1",
                "chore: separator tokens",
                CommitPlace::Local,
                false,
                false,
                theme,
            ),
        ),
        (
            4,
            commit_item(
                "c2",
                "feat: 28px hunk separator",
                CommitPlace::Pushed,
                false,
                false,
                theme,
            )
            .selected(is("commit"), solid),
        ),
        (
            4,
            commit_item(
                "c3",
                "feat: elapsed time for agents",
                CommitPlace::Pushed,
                false,
                false,
                theme,
            ),
        ),
        (
            2,
            branch_item(
                "bump",
                "chore: bump dependencies",
                Some((292, PullRequestState::Merged)),
                false,
                false,
                theme,
            )
            .fold(Fold::Folded)
            .meta(meta_count(MetaCountType::Commits, Some("12".into()), theme))
            .meta(age("8m", theme)),
        ),
        (2, more_item("more", "3 more", false, theme)),
        (
            1,
            worktree_item("archive", "mesh-archive", false, false, theme)
                .fold(Fold::Open)
                .meta(age("5h", theme))
                .action(update("update-archive", 2)),
        ),
        (2, uncommitted_item("uncommitted-2", 2, None, theme)),
        (
            2,
            branch_item("laptop", "resume-on-laptop", None, false, false, theme)
                .fold(Fold::Folded)
                .action(push("push-laptop", 9)),
        ),
        (
            2,
            branch_item("offline", "offline-cache", None, false, false, theme).fold(Fold::Empty),
        ),
    ];
    let berlin = vec![
        (
            0,
            repo_item("repo-2", "berlin-brutalism", theme)
                .fold(Fold::Open)
                .meta(age("2h", theme))
                .action(update("update-berlin", 8)),
        ),
        (
            1,
            branch_item("idle", "daemon-idle-cpu", None, false, false, theme)
                .fold(Fold::Folded)
                .meta(meta_count(MetaCountType::Commits, Some("27".into()), theme))
                .meta(age("5h", theme))
                .action(
                    button("create-pr", "Create PR")
                        .in_sidebar_row()
                        .into_any_element(),
                ),
        ),
    ];
    [
        repository(theme, false, but_dev),
        repository(theme, true, berlin),
    ]
}

const INACTIVE: [(&str, &str); 2] = [
    ("dazzling-sinoussi-031b8a", "6d"),
    ("quirky-hopper-7f2e10", "9d"),
];

/// The stories' `InactiveWorktreesCard`: a repository whose quiet linked worktrees fold away
/// behind a MoreItem after the active ones, shown while `open`.
fn inactive_worktrees(open: bool, theme: &Theme) -> Div {
    let mut rows = vec![
        (0, repo_item("repo", "but-dev", theme).fold(Fold::Open)),
        (
            1,
            worktree_item("main", "Main worktree", true, false, theme)
                .fold(Fold::Folded)
                .meta(age("1d", theme)),
        ),
        (
            1,
            worktree_item("archive", "mesh-archive", false, false, theme)
                .fold(Fold::Folded)
                .meta(age("5h", theme)),
        ),
    ];
    if open {
        rows.extend(INACTIVE.into_iter().map(|(name, since)| {
            (
                1,
                worktree_item(name, name, false, false, theme)
                    .fold(Fold::Folded)
                    .meta(age(since, theme)),
            )
        }));
    }
    let label = match open {
        true => "Hide inactive worktrees".to_owned(),
        false => format!("{} inactive worktrees", INACTIVE.len()),
    };
    rows.push((1, more_item("inactive", label, open, theme)));
    card(theme, [repository(theme, true, rows)])
}

/// The Unread story's tree as it opens, every branch folded: a branch with new commits inside
/// carries their bar, notched into the card's edge.
fn unread(theme: &Theme) -> Div {
    let rows = vec![
        (0, repo_item("repo", "but-dev", theme).fold(Fold::Open)),
        (1, uncommitted_item("uncommitted", 10, None, theme)),
        (
            1,
            branch_item("review-cards", "review-cards", None, false, false, theme)
                .fold(Fold::Folded)
                .unread(true)
                .action(push("push-review", 3)),
        ),
        (
            1,
            branch_item(
                "454",
                "fix: unique cursor names",
                Some((454, PullRequestState::Open)),
                false,
                false,
                theme,
            )
            .fold(Fold::Folded)
            .action(push("push-454", 2)),
        ),
        (
            1,
            branch_item("cursor-api", "cursor-api", None, false, false, theme)
                .fold(Fold::Folded)
                .unread(true)
                .meta(meta_count(MetaCountType::Commits, Some("3".into()), theme)),
        ),
        (
            1,
            branch_item(
                "132",
                "feat: archive old worktrees",
                Some((132, PullRequestState::Merged)),
                false,
                false,
                theme,
            )
            .fold(Fold::Folded)
            .meta(meta_count(MetaCountType::Commits, Some("2".into()), theme)),
        ),
    ];
    card(theme, [repository(theme, true, rows)])
}

/// The Upstream story's tree with the heading open or folded, and the branch open or folded, as
/// 🍑 But UI's Sidebar · upstream draws the three. Folded, a row shows who the commits it hides
/// are from, then Update.
fn upstream(heading_open: bool, branch_open: bool, theme: &Theme) -> Div {
    // Each card's rows their own ids: a chevron turns by its row's id, so one card's fold would
    // turn another's.
    let card_ix = usize::from(heading_open) + 2 * usize::from(branch_open);
    let pavel = ("Pavel Laptev", "pavel@example.com");
    let kiril = ("Kiril Videlov", "kiril@example.com");
    let face = |(name, email): (&str, &str)| author_avatar(name, email, 14., theme);
    let fold = |open: bool| match open {
        true => Fold::Open,
        false => Fold::Folded,
    };
    let faces = |row: SidebarRow| {
        authors_stack([pavel, kiril].into_iter(), theme)
            .into_iter()
            .fold(row, SidebarRow::meta)
    };
    let branch = branch_item(
        ("perf", card_ix),
        "perf: cheaper status polling",
        None,
        false,
        false,
        theme,
    )
    .fold(fold(branch_open))
    .meta(meta_status(
        MetaStatusVariant::Working,
        Some("CI".into()),
        theme,
    ));
    let mut rows = vec![
        (
            0,
            repo_item(("repo", card_ix), "but-dev", theme).fold(Fold::Open),
        ),
        (
            1,
            match branch_open {
                true => branch,
                false => faces(branch).action(update("update-perf", 3)),
            },
        ),
    ];
    if branch_open {
        let heading =
            upstream_item(("upstream", card_ix), "origin", None, theme).fold(fold(heading_open));
        let heading = match heading_open {
            true => heading,
            false => faces(heading),
        };
        rows.push((2, heading.action(update("update-upstream", 3))));
        if heading_open {
            let upstream = |id: &'static str, message: &'static str, merge: bool| {
                commit_item(
                    (id, card_ix),
                    message,
                    CommitPlace::Upstream,
                    merge,
                    false,
                    theme,
                )
            };
            rows.extend([
                (
                    3,
                    upstream("merge", "Merge #12: retry on timeout", true).fold(Fold::Open),
                ),
                (
                    4,
                    upstream("fix", "fix: retry on timeout", false).author(face(kiril)),
                ),
                (
                    3,
                    upstream("test", "test: cover a stalled transfer", false).author(face(pavel)),
                ),
            ]);
        }
        let own = |id: &'static str, message: &'static str, place: CommitPlace| {
            commit_item((id, card_ix), message, place, false, false, theme)
        };
        rows.extend([
            (2, own("docs", "docs: handoff notes", CommitPlace::Pushed)),
            (
                2,
                own("hunk", "feat: 28px hunk separator", CommitPlace::Local),
            ),
            (
                2,
                own("tokens", "chore: separator tokens", CommitPlace::Local),
            ),
        ]);
    }
    card(theme, [repository(theme, true, rows)])
}

/// The stories of `SidebarRow.stories.tsx` this client can draw so far.
pub(super) const EXAMPLES: [Example; 11] = [
    Example {
        id: "components-sidebarrow--selection",
        name: "Selection",
        draw: |theme| {
            gpui::div()
                .flex()
                .flex_wrap()
                .items_start()
                .gap(dp(24.))
                .child(card(theme, tree("commit", true, theme)))
                .child(card(theme, tree("ios-push-handoff", false, theme)))
                .into_any_element()
        },
    },
    Example {
        id: "components-sidebarrow--selected-next-step",
        name: "Selected Next Step",
        draw: |theme| {
            gpui::div()
                .flex()
                .flex_wrap()
                .items_start()
                .gap(dp(24.))
                .child(next_step_sidebar(0, "cursor-api", true, theme))
                .child(next_step_sidebar(1, "berlin-brutalism", true, theme))
                .child(next_step_sidebar(2, "104", true, theme))
                .child(next_step_sidebar(3, "104", false, theme))
                .into_any_element()
        },
    },
    Example {
        id: "components-sidebarrow--inactive-worktrees",
        name: "Inactive Worktrees",
        draw: |theme| {
            gpui::div()
                .flex()
                .flex_wrap()
                .items_start()
                .gap(dp(24.))
                .child(inactive_worktrees(false, theme))
                .child(inactive_worktrees(true, theme))
                .into_any_element()
        },
    },
    Example {
        id: "components-sidebarrow--unread",
        name: "Unread",
        draw: |theme| unread(theme).into_any_element(),
    },
    Example {
        id: "components-sidebarrow--loading",
        name: "Loading",
        draw: |theme| loading(theme).into_any_element(),
    },
    Example {
        id: "components-sidebarrow--missing",
        name: "Missing",
        draw: |theme| missing(theme).into_any_element(),
    },
    Example {
        id: "components-sidebarrow--no-commits",
        name: "No Commits",
        draw: |theme| no_commits(theme).into_any_element(),
    },
    Example {
        id: "components-sidebarrow--nothing-applied",
        name: "Nothing Applied",
        draw: |theme| nothing_applied(theme).into_any_element(),
    },
    Example {
        id: "components-sidebarrow--filtered",
        name: "Filtered",
        draw: |theme| filtered(theme).into_any_element(),
    },
    Example {
        id: "components-sidebarrow--divided-header",
        name: "Divided Header",
        draw: |theme| divided_header(theme).into_any_element(),
    },
    Example {
        id: "components-sidebarrow--upstream",
        name: "Upstream",
        draw: |theme| {
            gpui::div()
                .flex()
                .flex_wrap()
                .items_start()
                .gap(dp(24.))
                .child(upstream(true, true, theme))
                .child(upstream(false, true, theme))
                .child(upstream(false, false, theme))
                .into_any_element()
        },
    },
];

/// A repository's card headed by its row, a `row_divider` under it in the same block as its rows,
/// as the stories' `RepoCard`.
fn repo_card(theme: &Theme, header: SidebarRow, rows: Vec<(usize, SidebarRow)>) -> Div {
    v_flex()
        .w(dp(334.))
        .flex_none()
        .overflow_hidden()
        .border_1()
        .border_color(theme.border_subtle)
        .rounded(dp(theme.shape.card))
        .bg(theme.background)
        .p(dp(8.))
        .child(header.build(theme))
        .child(row_divider(theme))
        .children(laid_out(rows).map(|row| row.build(theme)))
}

/// The `DividedHeader` story: each repository's row heads its card over a `row_divider`.
fn divided_header(theme: &Theme) -> Div {
    let count = |kind, value: &'static str| meta_count(kind, Some(value.into()), theme);
    let ci = || meta_status(MetaStatusVariant::Working, Some("CI".into()), theme);
    let but_dev = vec![
        (
            0,
            worktree_item("main", "Main worktree", true, false, theme)
                .fold(Fold::Open)
                .meta(count(MetaCountType::Uncommitted, "22"))
                .meta(age("3d", theme)),
        ),
        (
            1,
            branch_item("review", "review-cards", None, false, false, theme)
                .fold(Fold::Folded)
                .meta(count(MetaCountType::Unpushed, "8"))
                .meta(count(MetaCountType::AgentWaiting, "12m")),
        ),
        (
            1,
            branch_item(
                "pr-454",
                "fix: unique cursor names",
                Some((454, PullRequestState::Open)),
                false,
                false,
                theme,
            )
            .fold(Fold::Folded)
            .meta(ci())
            .meta(count(MetaCountType::Unpushed, "5"))
            .meta(count(MetaCountType::AgentWorking, "2m")),
        ),
        (
            1,
            branch_item(
                "pr-410",
                "perf: cheaper diff stats",
                Some((410, PullRequestState::Open)),
                false,
                false,
                theme,
            )
            .fold(Fold::Open)
            .meta(ci())
            .meta(count(MetaCountType::Unpushed, "5"))
            .meta(age("8m", theme)),
        ),
        (
            2,
            commit_item(
                "c1",
                "feat: 28px hunk separator",
                CommitPlace::Local,
                false,
                false,
                theme,
            ),
        ),
        (
            2,
            commit_item(
                "c2",
                "docs: handoff notes",
                CommitPlace::Pushed,
                false,
                false,
                theme,
            ),
        ),
        (
            2,
            commit_item(
                "c3",
                "chore: separator tokens",
                CommitPlace::Pushed,
                false,
                false,
                theme,
            ),
        ),
        (
            2,
            branch_item(
                "pr-132",
                "feat: archive old worktrees",
                Some((132, PullRequestState::Merged)),
                false,
                false,
                theme,
            )
            .fold(Fold::Folded)
            .meta(count(MetaCountType::Commits, "7"))
            .meta(age("2d", theme)),
        ),
        (
            0,
            worktree_item("review-ios", "review-ios", false, false, theme)
                .fold(Fold::Open)
                .meta(count(MetaCountType::Uncommitted, "17"))
                .meta(count(MetaCountType::Behind, "8"))
                .meta(age("3d", theme)),
        ),
        (
            1,
            branch_item("ios", "ios-push-handoff", None, false, false, theme)
                .fold(Fold::Folded)
                .meta(count(MetaCountType::Unpushed, "4"))
                .meta(count(MetaCountType::AgentWaiting, "40m")),
        ),
    ];
    let berlin = vec![(
        0,
        branch_item("cursor", "cursor-unique-names", None, false, false, theme)
            .fold(Fold::Folded)
            .meta(count(MetaCountType::Commits, "23"))
            .meta(age("2h", theme)),
    )];
    v_flex()
        .gap(dp(8.))
        .child(repo_card(
            theme,
            repo_item("but-dev", "but-dev", theme).fold(Fold::Open),
            but_dev,
        ))
        .child(repo_card(
            theme,
            repo_item("berlin", "berlin-brutalism", theme)
                .fold(Fold::Open)
                .meta(age("3d", theme)),
            berlin,
        ))
}

/// The stories' `NextStepSidebar`: a sidebar of repositories with the row named `selected` picked,
/// on the solid fill while the list is `focused`. `sidebar` keeps its ids apart from the others'.
fn next_step_sidebar(sidebar: usize, selected: &str, focused: bool, theme: &Theme) -> Div {
    let flipped = theme.for_solid();
    // The marks of a row on the solid fill take the other scheme's colours, as the app's do.
    let marks = |id: &str| match focused && selected == id {
        true => &flipped,
        false => theme,
    };
    let step = |id: &'static str, n: usize, style: ButtonStyle, glyph: Icon| {
        button((id, sidebar), n.to_string())
            .in_sidebar_row()
            .style(style)
            .icon(glyph)
            .inverted(focused && selected == id)
            .into_any_element()
    };
    let push = |id, n| step(id, n, ButtonStyle::Info, Icon::ArrowUp);
    let update = |id, n| step(id, n, ButtonStyle::Warning, Icon::ArrowDown);
    let repo = |id: &'static str| {
        repo_item((id, sidebar), id, theme)
            .fold(Fold::Open)
            .selected(selected == id, focused)
    };
    let branch = |id: &'static str, title: &'static str, pr| {
        let row = branch_item((id, sidebar), title, pr, false, selected == id, theme)
            .fold(Fold::Folded)
            .selected(selected == id, focused);
        (0, row)
    };
    let with = |(depth, row): (usize, SidebarRow), action| (depth, row.action(action));
    let (depth, pull_request) = branch(
        "104",
        "fix: retry stalled transfers",
        Some((104, PullRequestState::Open)),
    );
    let pull_request = pull_request
        .meta(meta_status(
            MetaStatusVariant::Passed,
            Some("CI".into()),
            marks("104"),
        ))
        .action(push("104", 2));
    v_flex()
        .gap(dp(8.))
        .child(repo_card(
            theme,
            repo("mesh-archive"),
            vec![
                with(
                    branch("review-cards", "review-cards", None),
                    push("review-cards", 1),
                ),
                with(
                    branch("cursor-api", "cursor-api", None),
                    push("cursor-api", 3),
                ),
            ],
        ))
        .child(repo_card(
            theme,
            repo("berlin-brutalism").action(update("berlin-brutalism", 3)),
            vec![
                (
                    0,
                    uncommitted_item(("uncommitted", sidebar), 1, None, theme)
                        .selected(selected == "uncommitted", focused),
                ),
                (depth, pull_request),
                branch(
                    "92",
                    "chore: bump dependencies",
                    Some((92, PullRequestState::Merged)),
                ),
            ],
        ))
        .child(repo_card(
            theme,
            repo("but-dev").action(update("but-dev", 23)),
            vec![with(
                branch("hunk-separator", "hunk-separator", None),
                push("hunk-separator", 1),
            )],
        ))
}

/// A repository's card while its rows load, as the `Loading` story: the header as it will be, over
/// a `row_divider` and rows of bones, each a glyph and a name.
fn loading(theme: &Theme) -> Div {
    let rows = [156., 76., 199., 116.]
        .into_iter()
        .enumerate()
        .map(|(ix, width)| (0, loading_item(("loading", ix), width)))
        .collect();
    repo_card(
        theme,
        repo_item("repo", "but-dev", theme).fold(Fold::Open),
        rows,
    )
}

/// A repository whose folder isn't there any more, as the `Missing` story: its header wears the
/// crossed-out glyph in red, over the empty state that offers to relocate it.
fn missing(theme: &Theme) -> Div {
    let relocate = button("relocate", "Relocate folder")
        .medium()
        .style(ButtonStyle::Outline)
        .icon(Icon::Folder)
        .into_any_element();
    repo_card(
        theme,
        missing_repo_item("repo", "berlin-brutalism", theme).fold(Fold::Open),
        Vec::new(),
    )
    .child(
        gpui::div()
            .py(dp(8.))
            .px(dp(10.))
            .child(empty_state_tidy_start(
                "",
                "This project folder isn’t there any more.",
                [relocate],
                theme,
            )),
    )
}

/// A repository's card with nothing under its header, as 🍑 But UI's empty project cards: one
/// quiet line saying why, and nothing to press.
fn empty_repo_card(theme: &Theme, line: &'static str) -> Div {
    repo_card(
        theme,
        repo_item("repo", "but-dev", theme).fold(Fold::Open),
        Vec::new(),
    )
    .child(empty_item(line, theme))
}

/// A repository with no commits at all, as the `NoCommits` story. Folded, its row reads `empty`
/// and nothing else.
fn no_commits(theme: &Theme) -> Div {
    let open = empty_repo_card(theme, "No commits yet");
    let folded = repo_item("folded", "but-dev", theme)
        .fold(Fold::Folded)
        .meta(meta_count(
            MetaCountType::Empty,
            Some("empty".into()),
            theme,
        ));
    let folded = v_flex()
        .w(dp(334.))
        .flex_none()
        .overflow_hidden()
        .border_1()
        .border_color(theme.border_subtle)
        .rounded(dp(theme.shape.card))
        .bg(theme.background)
        .p(dp(8.))
        .child(folded.build(theme));
    gpui::div()
        .flex()
        .flex_wrap()
        .items_start()
        .gap(dp(24.))
        .child(open)
        .child(folded)
}

/// Nothing applied, with branches to apply or without, as the `NothingApplied` story.
fn nothing_applied(theme: &Theme) -> Div {
    empty_repo_card(theme, "Nothing applied")
}

/// The tree while a filter lists what it finds, here "al", as the `Filtered` story: each row's
/// name underlines where it has the words typed, and a branch shown only for its commit, nothing.
fn filtered(theme: &Theme) -> Div {
    let header = repo_item("repo", "berlin-brutalism", theme)
        .fold(Fold::Open)
        .found(std::iter::once(11..13));
    let rows = vec![
        (
            0,
            branch_item(
                "branch",
                "Sidebar empty states: quiet lines",
                Some((17595, PullRequestState::Open)),
                false,
                false,
                theme,
            )
            .fold(Fold::Open),
        ),
        (
            1,
            commit_item(
                "commit",
                "feat(gpui): quiet, left-aligned sidebar empty states",
                CommitPlace::Local,
                false,
                false,
                theme,
            )
            .found(std::iter::once(24..26)),
        ),
    ];
    repo_card(theme, header, rows)
}

/// What a terminal's program is at, as `TerminalItem.stories.tsx`'s `Statuses` gives each.
fn statuses(theme: &Theme) -> Div {
    let status = |variant| meta_status(variant, None, theme);
    let rows = [
        (
            "claude",
            "gpui-row-buttons",
            Some(meta_count(MetaCountType::AgentWaiting, None, theme)),
        ),
        (
            "pi",
            "review-cards",
            Some(meta_count(MetaCountType::AgentWorking, None, theme)),
        ),
        (
            "cargo build",
            "Main worktree",
            Some(meta_count(MetaCountType::Running, None, theme)),
        ),
        (
            "cargo test",
            "Main worktree",
            Some(status(MetaStatusVariant::Passed)),
        ),
        (
            "codex",
            "Main worktree",
            Some(status(MetaStatusVariant::Failed)),
        ),
        ("Terminal", "Main worktree", None),
    ];
    column(rows.into_iter().map(|(name, place, meta)| {
        let row = terminal_item(name, name, Some(place.into()), theme);
        match meta {
            Some(meta) => row.meta(meta),
            None => row,
        }
        .build(theme)
    }))
}

/// The terminal stories' `Column`, 316 wide as their page is.
fn column(rows: impl IntoIterator<Item = impl IntoElement>) -> Div {
    v_flex().w(dp(316.)).children(rows)
}

/// The stories of `TerminalItem.stories.tsx` this client can draw so far.
pub(super) const TERMINAL_EXAMPLES: [Example; 2] = [
    Example {
        id: "components-sidebarrow-terminal--default",
        name: "Default",
        draw: |theme| {
            column([terminal_item(
                "terminal",
                "review-cards",
                Some("gpui-row-buttons".into()),
                theme,
            )
            .build(theme)])
            .into_any_element()
        },
    },
    Example {
        id: "components-sidebarrow-terminal--statuses",
        name: "Statuses",
        draw: |theme| statuses(theme).into_any_element(),
    },
];

/// An operation as the story lists it: its glyph, its kind, its words, and whether they say
/// what it was done to.
type Operation = (Icon, OperationKind, &'static str, bool);

/// The `OperationsHistory` story's days.
const OPERATION_DAYS: [(&str, &[Operation]); 3] = [
    (
        "Today",
        &[
            (
                Icon::Absorb,
                OperationKind::Rewrite,
                "feat(but-ui-gpui): Tag, FilterInput, ActivityChart and RankRow",
                true,
            ),
            (
                Icon::Commit,
                OperationKind::Commit,
                "feat(but-gpui): the project's Shipped overview, in GPUI",
                true,
            ),
            (
                Icon::ArrowLineDown,
                OperationKind::Update,
                "9 commits from origin/master, 3 commits in your branches",
                true,
            ),
            (
                Icon::Undo,
                OperationKind::Discard,
                "feat(but-gpui): the project's Shipped overview, in GPUI",
                true,
            ),
        ],
    ),
    (
        "Yesterday",
        &[
            (
                Icon::Commit,
                OperationKind::Commit,
                "feat(but-ui-react): RankRow and its parts, for ranked lists",
                true,
            ),
            (
                Icon::Branch,
                OperationKind::Branch,
                "but-ui-react-rank",
                true,
            ),
        ],
    ),
    (
        "Wed, 2 Dec",
        &[
            (
                Icon::Commit,
                OperationKind::Commit,
                "docs(but-ui-react): give RowDivider a pantry page",
                true,
            ),
            (
                Icon::Bin,
                OperationKind::Discard,
                "Discarded changes",
                false,
            ),
            (Icon::Camera, OperationKind::Snapshot, "Snapshot", false),
        ],
    ),
];

/// A day's operations under its label, each day after the first 8 under the last, the first row
/// selected while the list has the keys, as React's `History`.
fn operations_history(theme: &Theme) -> Div {
    v_flex()
        .w(dp(376.))
        .gap(dp(2.))
        .children(
            OPERATION_DAYS
                .iter()
                .enumerate()
                .map(|(day_ix, (day, operations))| {
                    v_flex()
                        .gap(dp(2.))
                        .when(day_ix > 0, |el| el.pt(dp(8.)))
                        .child(group_label(("day", day_ix), *day, None, None, theme).build(theme))
                        .children(operations.iter().enumerate().map(
                            |(ix, (icon, kind, title, said))| {
                                operation_item(
                                    ("operation", day_ix * 10 + ix),
                                    *title,
                                    *icon,
                                    *kind,
                                    *said,
                                )
                                .selected(day_ix == 0 && ix == 0, true)
                                .build(theme)
                            },
                        ))
                }),
        )
}

/// The stories of `OperationItem.stories.tsx`.
pub(super) const OPERATION_EXAMPLES: [Example; 3] = [
    Example {
        id: "components-operationitem--default",
        name: "Default",
        draw: |theme| {
            column([operation_item(
                "operation",
                "feat(but-gpui): the project's Shipped overview, in GPUI",
                Icon::Commit,
                OperationKind::Commit,
                true,
            )
            .glyph_tooltip("Created a commit")
            .build(theme)])
            .into_any_element()
        },
    },
    Example {
        id: "components-operationitem--selected",
        name: "Selected",
        draw: |theme| {
            column([operation_item(
                "operation",
                "feat(but-ui-gpui): Tag, FilterInput, ActivityChart and RankRow, as React's",
                Icon::Absorb,
                OperationKind::Rewrite,
                true,
            )
            .glyph_tooltip("Amended a commit")
            .selected(true, false)
            .build(theme)])
            .into_any_element()
        },
    },
    Example {
        id: "components-operationitem--operations-history",
        name: "Operations History",
        draw: |theme| operations_history(theme).into_any_element(),
    },
];

/// The `Chained` story's `MeshTree`: one repository with a stack of three and a pull request, in
/// its own card under its row.
fn mesh(theme: &Theme) -> Div {
    let branch = |id: &'static str, title: &'static str, fold: Fold| {
        branch_item(id, title, None, false, false, theme).fold(fold)
    };
    let commit = |id: &'static str, message: &'static str, place: CommitPlace| {
        commit_item(id, message, place, false, false, theme)
    };
    let rows = vec![
        (0, uncommitted_item("uncommitted", 1, None, theme)),
        (0, terminal_item("terminal", "Terminal", None, theme)),
        (
            0,
            stack_caption("stack", 3, "mesh-on-enroute", Some(false), theme),
        ),
        (1, branch("mesh-on-enroute", "mesh-on-enroute", Fold::Empty)),
        (
            1,
            branch("enroute-experiment", "enroute-experiment", Fold::Open)
                .action(push("push-enroute", 3)),
        ),
        (
            2,
            commit("signing", "Signing is optional", CommitPlace::Local),
        ),
        (
            2,
            commit("split", "Split enroute repositories", CommitPlace::Local),
        ),
        (
            2,
            commit(
                "answer",
                "Answer enroute's authorization",
                CommitPlace::Local,
            ),
        ),
        (
            1,
            branch("co-branch-1", "co-branch-1", Fold::Empty).selected(true, false),
        ),
        (
            0,
            branch_item(
                "preview",
                "Preview of enroute experiment",
                Some((778, PullRequestState::Draft)),
                false,
                false,
                theme,
            )
            .fold(Fold::Open)
            .meta(meta_status(
                MetaStatusVariant::Failed,
                Some("CI".into()),
                theme,
            )),
        ),
        (1, commit("ga", "Enable GA again", CommitPlace::Pushed)),
        (
            1,
            commit("port", "Port enroute-compute module", CommitPlace::Pushed),
        ),
        (
            1,
            commit(
                "disable",
                "Disable enroute compute and mesh",
                CommitPlace::Pushed,
            ),
        ),
        (
            1,
            commit("back", "Add back preview mesh", CommitPlace::Pushed),
        ),
        (
            1,
            commit("add", "Add enroute experiment", CommitPlace::Pushed),
        ),
    ];
    repo_card(
        theme,
        repo_item("repo", "mesh", theme).fold(Fold::Open),
        rows,
    )
}

/// The stories of `BranchItem.stories.tsx` this client can draw so far.
/// The `Merging` story: a pull request merging from the branch's menu takes the merged look as
/// the merge starts, and the clock stands in its glyph's place until it is done. Its checks step
/// aside; what is still to push and its age stay.
fn merging(theme: &Theme) -> Div {
    column([branch_item(
        "merging",
        "fix: redact remote URLs in logs",
        Some((32, PullRequestState::Merged)),
        false,
        false,
        theme,
    )
    .fold(Fold::Folded)
    .busy(true)
    .count(MetaCountType::Unpushed, Some("3".into()), None)
    .meta(age("8m", theme))
    .build(theme)])
}

/// The `Merged` story: merged work reads as merged whether or not its pull request is known. Both
/// take the merge glyph; a request shows its number in a badge, a branch with none known shows
/// none. Open, its commits are integrated, in purple. A worktree whose only branch merged is done
/// with: it shows its age, and Delete.
fn merged(theme: &Theme) -> Div {
    let rows = vec![
        (
            1,
            worktree_item("archive", "mesh-archive", false, false, theme)
                .fold(Fold::Open)
                .meta(age("2h", theme)),
        ),
        (
            2,
            branch_item(
                "archive-old",
                "feat: archive old worktrees",
                Some((31, PullRequestState::Merged)),
                false,
                false,
                theme,
            )
            .fold(Fold::Folded)
            .meta(age("3d", theme)),
        ),
        (
            2,
            branch_item("tidy", "tidy-sidebar-rows", None, true, false, theme)
                .fold(Fold::Open)
                .meta(age("5d", theme)),
        ),
        (
            3,
            commit_item(
                "padding",
                "fix: rows keep their end padding",
                CommitPlace::Integrated,
                false,
                false,
                theme,
            ),
        ),
        (
            3,
            commit_item(
                "tidy-rows",
                "feat: tidy the sidebar's rows",
                CommitPlace::Integrated,
                false,
                false,
                theme,
            ),
        ),
        (
            1,
            worktree_item("retry", "retry-transfers", false, false, theme)
                .fold(Fold::Open)
                .meta(age("1d", theme))
                .action(
                    button("delete-retry", "Delete")
                        .in_sidebar_row()
                        .into_any_element(),
                ),
        ),
        (
            2,
            branch_item("retry-branch", "retry-transfers", None, true, false, theme)
                .fold(Fold::Folded)
                .meta(age("1d", theme)),
        ),
    ];
    column(laid_out(rows).map(|row| row.build(theme)))
}

pub(super) const BRANCH_EXAMPLES: [Example; 3] = [
    Example {
        id: "components-sidebarrow-branch--merged",
        name: "Merged",
        draw: |theme| merged(theme).into_any_element(),
    },
    Example {
        id: "components-sidebarrow-branch--merging",
        name: "Merging",
        draw: |theme| merging(theme).into_any_element(),
    },
    Example {
        id: "components-sidebarrow-branch--chained",
        name: "Chained",
        draw: |theme| mesh(theme).into_any_element(),
    },
];

pub struct SidebarRowsStory;

impl Render for SidebarRowsStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx);
        page(
            (super::sidebar_tree::EXAMPLES.into_iter())
                .chain(EXAMPLES)
                .chain(BRANCH_EXAMPLES)
                .chain(TERMINAL_EXAMPLES)
                .map(|e| example(e, theme)),
        )
    }
}
