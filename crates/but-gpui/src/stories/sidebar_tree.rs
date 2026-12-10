//! The Workspace tree stories that fold and show one group's guides at a time, as
//! `SidebarRow.stories.tsx`'s `Folding`, `LongStack` and `DeepStack`: every row that holds others
//! folds from its glyph, and the guides show for the group under the pointer.

use std::collections::HashSet;

use gpui::{AnyElement, App, Div, ElementId, IntoElement, RenderOnce, Window, prelude::*};

use super::Example;
use crate::navigator::authors_stack;
use crate::theme::Theme;
use crate::ui::{
    ButtonStyle, CommitPlace, Fold, Icon, MetaCountType, MetaStatusVariant, PullRequestState,
    SidebarRow, branch_item, button, chain_guides, commit_item, dp, icon_at, machine_item,
    machine_status, meta_count, meta_status, more_item, pointed_group, repo_item, row_divider,
    stack_caption, uncommitted_item, upstream_item, v_flex, worktree_item,
};

/// Draws a row, told whether it's folded while it holds others.
type DrawRow = Box<dyn Fn(&Theme, Option<bool>) -> SidebarRow>;

/// A row of the tree and the rows under it, as a host holds them before laying them out, as the
/// stories' `TreeNode`: `row` draws it, told whether it's folded while it holds others.
struct Node {
    id: &'static str,
    row: DrawRow,
    children: Vec<Node>,
    /// A stack's caption: its branches sit on its line.
    stack: bool,
}

fn node(
    id: &'static str,
    row: impl Fn(&Theme, Option<bool>) -> SidebarRow + 'static,
    children: Vec<Node>,
) -> Node {
    Node {
        id,
        row: Box::new(row),
        children,
        stack: false,
    }
}

fn leaf(id: &'static str, row: impl Fn(&Theme) -> SidebarRow + 'static) -> Node {
    node(id, move |theme, _| row(theme), Vec::new())
}

/// A count only while `shown`, as the stories' `folded && …`.
trait MetaIf {
    fn meta_if(self, shown: bool, count: impl FnOnce() -> Div) -> Self;
}

impl MetaIf for SidebarRow {
    fn meta_if(self, shown: bool, count: impl FnOnce() -> Div) -> Self {
        match shown {
            true => self.meta(count()),
            false => self,
        }
    }
}

/// What a fold's state is as `SidebarRow` takes it.
fn fold(folded: bool) -> Fold {
    match folded {
        true => Fold::Folded,
        false => Fold::Open,
    }
}

/// A branch's commits, newest first: the first `unpushed` only here, the first `unread` new.
fn commits(
    id: &'static str,
    messages: &'static [&'static str],
    unpushed: usize,
    unread: usize,
) -> Vec<Node> {
    (messages.iter().enumerate())
        .map(|(ix, message)| {
            let place = match ix < unpushed {
                true => CommitPlace::Local,
                false => CommitPlace::Pushed,
            };
            let row_id = ElementId::NamedInteger(id.into(), ix as u64);
            Node {
                id: Box::leak(format!("{id}-{ix}").into_boxed_str()),
                row: Box::new(move |theme, _| {
                    commit_item(row_id.clone(), *message, place, false, false, theme)
                        .unread(ix < unread)
                }),
                children: Vec::new(),
                stack: false,
            }
        })
        .collect()
}

fn age(value: &'static str, theme: &Theme) -> Div {
    meta_count(MetaCountType::Age, Some(value.into()), theme)
}

fn count(kind: MetaCountType, value: &'static str, theme: &Theme) -> Div {
    meta_count(kind, Some(value.into()), theme)
}

/// A count's next step in its place, as the stories' `push` and `update`.
fn step(id: &'static str, n: usize, style: ButtonStyle, glyph: Icon) -> AnyElement {
    button(id, n.to_string())
        .small()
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

/// A branch with no commits of its own yet, as a stack's often are.
fn empty_branch(id: &'static str, title: &'static str) -> Node {
    leaf(id, move |theme| {
        branch_item(id, title, None, false, false, theme).fold(Fold::Empty)
    })
}

/// A branch with commits only it has, folding.
fn unpushed_branch(
    id: &'static str,
    title: &'static str,
    messages: &'static [&'static str],
) -> Node {
    let n = messages.len();
    node(
        id,
        move |theme, folded| {
            branch_item(id, title, None, false, false, theme)
                .fold(fold(folded.unwrap_or(false)))
                .action(push(id, n))
        },
        commits(id, messages, n, 0),
    )
}

const PAVEL: (&str, &str) = ("Pavel Laptev", "pavel@example.com");
const KIRIL: (&str, &str) = ("Kiril Videlov", "kiril@example.com");

/// Who `people` are, as a folded row stacks their pictures at its end.
fn faces(row: SidebarRow, people: &[(&'static str, &'static str)], theme: &Theme) -> SidebarRow {
    authors_stack(people.iter().copied(), theme)
        .into_iter()
        .fold(row, SidebarRow::meta)
}

/// What a branch's remote has that it doesn't, folding over its commits.
fn new_on_origin(
    id: &'static str,
    messages: &'static [(&'static str, (&'static str, &'static str))],
    with_action: bool,
) -> Node {
    let n = messages.len();
    let children = (messages.iter().enumerate())
        .map(|(ix, (message, author))| {
            let row_id = ElementId::NamedInteger(id.into(), ix as u64);
            Node {
                id: Box::leak(format!("{id}-{ix}").into_boxed_str()),
                row: Box::new(move |theme, _| {
                    commit_item(
                        row_id.clone(),
                        *message,
                        CommitPlace::Upstream,
                        false,
                        false,
                        theme,
                    )
                    .author(crate::ui::person::author_avatar(
                        author.0, author.1, 14., theme,
                    ))
                }),
                children: Vec::new(),
                stack: false,
            }
        })
        .collect();
    node(
        id,
        move |theme, folded| {
            let row = upstream_item(id, "origin", None, theme).fold(fold(folded.unwrap_or(false)));
            let people: Vec<_> = messages.iter().map(|(_, author)| *author).collect();
            let row = match folded == Some(true) {
                true => faces(row, &people, theme),
                false => row,
            };
            match with_action {
                true => row.action(update(id, n)),
                false => row.count(MetaCountType::Behind, Some(n.to_string().into()), None),
            }
        },
        children,
    )
}

/// The machine's repositories, as the `Folding` story's `repositories`.
fn repositories() -> Vec<Node> {
    let but_dev = node(
        "but-dev",
        |theme, folded| {
            let row = repo_item("but-dev", "but-dev", theme).fold(fold(folded.unwrap_or(false)));
            match folded == Some(true) {
                true => row
                    .meta(count(MetaCountType::Worktrees, "3", theme))
                    .meta(age("8m", theme)),
                false => row,
            }
        },
        vec![
            node(
                "main",
                |theme, folded| {
                    let folded = folded.unwrap_or(false);
                    worktree_item("main", "Main worktree", true, false, theme)
                        .fold(fold(folded))
                        .meta_if(folded, || count(MetaCountType::Uncommitted, "19", theme))
                        .meta_if(folded, || count(MetaCountType::Branch, "7", theme))
                        .meta(age("1d", theme))
                        .action(update("update-main", 4))
                },
                vec![
                    leaf("main-uncommitted", |theme| {
                        uncommitted_item("main-uncommitted", 19, None, theme)
                    }),
                    node(
                        "ios-push-handoff",
                        |theme, folded| {
                            let folded = folded.unwrap_or(false);
                            branch_item(
                                "ios-push-handoff",
                                "ios-push-handoff",
                                None,
                                false,
                                false,
                                theme,
                            )
                            .fold(fold(folded))
                            .unread(folded)
                            .meta(age("1d", theme))
                            .action(push("push-ios", 7))
                        },
                        commits(
                            "ios-push-handoff",
                            &[
                                "feat: hand off pushes to the phone",
                                "chore: push entitlements",
                            ],
                            2,
                            1,
                        ),
                    ),
                    Node {
                        stack: true,
                        ..node(
                            "stack",
                            |theme, folded| {
                                let caption = stack_caption(
                                    "stack",
                                    2,
                                    "fix: retry stalled transfers",
                                    Some(folded.unwrap_or(false)),
                                    theme,
                                );
                                match folded == Some(true) {
                                    true => caption
                                        .meta(count(MetaCountType::Unpushed, "11", theme))
                                        .meta(age("8m", theme)),
                                    false => caption,
                                }
                            },
                            vec![
                                node(
                                    "pr-377",
                                    |theme, folded| {
                                        branch_item(
                                            "pr-377",
                                            "fix: retry stalled transfers",
                                            Some((377, PullRequestState::Open)),
                                            false,
                                            false,
                                            theme,
                                        )
                                        .fold(fold(folded.unwrap_or(false)))
                                        .meta(meta_status(
                                            MetaStatusVariant::Working,
                                            Some("CI".into()),
                                            theme,
                                        ))
                                        .meta(age("8m", theme))
                                        .action(push("push-377", 4))
                                    },
                                    commits(
                                        "pr-377",
                                        &[
                                            "fix: back off between retries",
                                            "fix: retry stalled transfers",
                                        ],
                                        2,
                                        0,
                                    ),
                                ),
                                node(
                                    "pr-280",
                                    |theme, folded| {
                                        let folded = folded.unwrap_or(false);
                                        branch_item(
                                            "pr-280",
                                            "feat: resume work on another machine",
                                            Some((280, PullRequestState::Open)),
                                            false,
                                            false,
                                            theme,
                                        )
                                        .fold(fold(folded))
                                        .unread(folded)
                                        .meta(meta_status(
                                            MetaStatusVariant::Working,
                                            Some("CI".into()),
                                            theme,
                                        ))
                                        .action(push("push-280", 7))
                                    },
                                    commits(
                                        "pr-280",
                                        &[
                                            "chore: separator tokens",
                                            "feat: 28px hunk separator",
                                            "feat: elapsed time for agents",
                                        ],
                                        1,
                                        2,
                                    ),
                                ),
                            ],
                        )
                    },
                    node(
                        "pr-292",
                        |theme, folded| {
                            branch_item(
                                "pr-292",
                                "chore: bump dependencies",
                                Some((292, PullRequestState::Merged)),
                                false,
                                false,
                                theme,
                            )
                            .fold(fold(folded.unwrap_or(false)))
                            .meta(count(MetaCountType::Commits, "12", theme))
                            .meta(age("8m", theme))
                        },
                        commits("pr-292", &["chore: bump vite", "chore: bump react"], 0, 0),
                    ),
                    leaf("main-more", |theme| {
                        more_item("main-more", "3 more", false, theme)
                    }),
                ],
            ),
            node(
                "mesh-archive",
                |theme, folded| {
                    let folded = folded.unwrap_or(false);
                    worktree_item("mesh-archive", "mesh-archive", false, false, theme)
                        .fold(fold(folded))
                        .meta_if(folded, || count(MetaCountType::Uncommitted, "2", theme))
                        .meta_if(folded, || count(MetaCountType::Branch, "2", theme))
                        .meta(age("5h", theme))
                        .action(update("update-archive", 2))
                },
                vec![
                    leaf("mesh-uncommitted", |theme| {
                        uncommitted_item("mesh-uncommitted", 2, None, theme)
                    }),
                    node(
                        "resume-on-laptop",
                        |theme, folded| {
                            branch_item(
                                "resume-on-laptop",
                                "resume-on-laptop",
                                None,
                                false,
                                false,
                                theme,
                            )
                            .fold(fold(folded.unwrap_or(false)))
                            .meta(age("5h", theme))
                            .action(push("push-laptop", 9))
                        },
                        commits(
                            "resume-on-laptop",
                            &[
                                "feat: pick up where the laptop left off",
                                "feat: sync open files",
                            ],
                            2,
                            0,
                        ),
                    ),
                    empty_branch("offline-cache", "offline-cache"),
                ],
            ),
            leaf("scratch", |theme| {
                worktree_item("scratch", "scratch", false, false, theme)
                    .fold(Fold::Empty)
                    .meta(count(MetaCountType::Head, "empty", theme))
                    .meta(age("3d", theme))
            }),
        ],
    );
    let berlin = node(
        "berlin-brutalism",
        |theme, folded| {
            repo_item("berlin-brutalism", "berlin-brutalism", theme)
                .fold(fold(folded.unwrap_or(false)))
                .meta(age("2h", theme))
                .action(update("update-berlin", 8))
        },
        vec![node(
            "daemon-idle-cpu",
            |theme, folded| {
                branch_item(
                    "daemon-idle-cpu",
                    "daemon-idle-cpu",
                    None,
                    false,
                    false,
                    theme,
                )
                .fold(fold(folded.unwrap_or(false)))
                .meta(count(MetaCountType::Commits, "27", theme))
                .meta(age("5h", theme))
                .action(button("create-pr", "Create PR").small().into_any_element())
            },
            commits(
                "daemon-idle-cpu",
                &[
                    "perf: sleep while the daemon is idle",
                    "perf: batch file events",
                ],
                0,
                0,
            ),
        )],
    );
    vec![but_dev, berlin]
}

/// A repository as a long-lived one gets, as the `LongStack` story's `busyRepository`.
fn busy_repository() -> Vec<Node> {
    let mut stack = vec![
        node(
            "pr-24",
            |theme, folded| {
                let folded = folded.unwrap_or(false);
                let row = branch_item(
                    "pr-24",
                    "change a few (1-3) files. Just want to check",
                    Some((24, PullRequestState::Open)),
                    false,
                    false,
                    theme,
                )
                .fold(fold(folded));
                match folded {
                    true => faces(row, &[KIRIL], theme),
                    false => row,
                }
            },
            vec![new_on_origin(
                "pr-24-origin",
                &[("fix: typo in the readme", KIRIL)],
                true,
            )],
        ),
        empty_branch("pl-branch-10", "pl-branch-10"),
        node(
            "pl-branch-12",
            |theme, folded| {
                branch_item("pl-branch-12", "pl-branch-12", None, false, false, theme)
                    .fold(fold(folded.unwrap_or(false)))
            },
            vec![new_on_origin(
                "pl-branch-12-origin",
                &[("chore: rename the config key", KIRIL)],
                false,
            )],
        ),
    ];
    stack.extend(
        [
            "pl-branch-14",
            "pl-branch-15",
            "pl-branch-17",
            "pl-branch-5",
            "pl-branch-7asdasd",
            "pl-branch-7asdasd-1",
            "pl-branch-7asdasd-2",
            "pl-branch-8",
        ]
        .map(|name| empty_branch(name, name)),
    );
    vec![
        leaf("r2-uncommitted", |theme| {
            uncommitted_item("r2-uncommitted", 36, None, theme)
        }),
        empty_branch("pl-branch-25", "pl-branch-25"),
        empty_branch("auth", "feature/add-new-user-authentication"),
        unpushed_branch(
            "pl-branch-4",
            "pl-branch-4asdasda-dsfsdfsdfsdfsdf",
            &[
                "feat: sign in with a passkey",
                "feat: passkey prompt",
                "chore: webauthn types",
                "fix: session refresh",
                "test: passkey sign-in",
                "chore: bump auth deps",
            ],
        ),
        unpushed_branch(
            "pl-branch-2",
            "pl-branch-2",
            &["fix: empty state copy", "chore: tidy imports"],
        ),
        unpushed_branch("pl-branch-26", "pl-branch-26", &["docs: readme"]),
        Node {
            stack: true,
            ..node(
                "r2-stack",
                |theme, folded| {
                    stack_caption(
                        "r2-stack",
                        11,
                        "change a few (1-3) files. Just want to check",
                        Some(folded.unwrap_or(false)),
                        theme,
                    )
                },
                stack,
            )
        },
        node(
            "unnamed",
            |theme, folded| {
                branch_item("unnamed", "Unnamed branch", None, false, false, theme)
                    .fold(fold(folded.unwrap_or(false)))
                    .meta(count(MetaCountType::Unpushed, "1", theme))
            },
            commits("unnamed", &["wip"], 1, 0),
        ),
    ]
}

/// A repository whose stack nests deepest, as the `DeepStack` story's `deepRepository`.
fn deep_repository() -> Vec<Node> {
    let merge = node(
        "pr-405-merge",
        |theme, folded| {
            let folded = folded.unwrap_or(false);
            let row = commit_item(
                "pr-405-merge",
                "Merge #401: chained guides",
                CommitPlace::Upstream,
                true,
                false,
                theme,
            )
            .fold(fold(folded));
            match folded {
                true => faces(row, &[KIRIL], theme),
                false => row,
            }
        },
        vec![leaf("pr-405-merged", |theme| {
            commit_item(
                "pr-405-merged",
                "feat: chained guides",
                CommitPlace::Upstream,
                false,
                false,
                theme,
            )
            .author(crate::ui::person::author_avatar(
                KIRIL.0, KIRIL.1, 14., theme,
            ))
        })],
    );
    let origin = node(
        "pr-405-origin",
        |theme, folded| {
            let folded = folded.unwrap_or(false);
            let row = upstream_item("pr-405-origin", "origin", None, theme).fold(fold(folded));
            let row = match folded {
                true => faces(row, &[KIRIL, PAVEL], theme),
                false => row,
            };
            row.action(update("update-405", 2))
        },
        vec![
            merge,
            leaf("pr-405-test", |theme| {
                commit_item(
                    "pr-405-test",
                    "test: guides for a stack",
                    CommitPlace::Upstream,
                    false,
                    false,
                    theme,
                )
                .author(crate::ui::person::author_avatar(
                    PAVEL.0, PAVEL.1, 14., theme,
                ))
            }),
        ],
    );
    let mut pr_405 = vec![origin];
    pr_405.extend(commits(
        "pr-405",
        &["refactor: one pass over the rows", "chore: guide kinds"],
        0,
        0,
    ));
    vec![
        leaf("r3-uncommitted", |theme| {
            uncommitted_item("r3-uncommitted", 4, None, theme)
        }),
        Node {
            stack: true,
            ..node(
                "r3-stack",
                |theme, folded| {
                    stack_caption(
                        "r3-stack",
                        3,
                        "feat: stubs off the group's line",
                        Some(folded.unwrap_or(false)),
                        theme,
                    )
                },
                vec![
                    node(
                        "pr-412",
                        |theme, folded| {
                            branch_item(
                                "pr-412",
                                "feat: stubs off the group's line",
                                Some((412, PullRequestState::Open)),
                                false,
                                false,
                                theme,
                            )
                            .fold(fold(folded.unwrap_or(false)))
                            .meta(meta_status(
                                MetaStatusVariant::Working,
                                Some("CI".into()),
                                theme,
                            ))
                            .action(push("push-412", 2))
                        },
                        commits(
                            "pr-412",
                            &["feat: stubs", "feat: light the group's line"],
                            2,
                            0,
                        ),
                    ),
                    node(
                        "pr-405",
                        |theme, folded| {
                            branch_item(
                                "pr-405",
                                "refactor: tree guides from the list",
                                Some((405, PullRequestState::Draft)),
                                false,
                                false,
                                theme,
                            )
                            .fold(fold(folded.unwrap_or(false)))
                        },
                        pr_405,
                    ),
                    node(
                        "pr-398",
                        |theme, folded| {
                            branch_item(
                                "pr-398",
                                "chore: guide colour tokens",
                                Some((398, PullRequestState::Merged)),
                                false,
                                false,
                                theme,
                            )
                            .fold(fold(folded.unwrap_or(false)))
                        },
                        commits("pr-398", &["chore: guide colour tokens"], 0, 0),
                    ),
                ],
            )
        },
        unpushed_branch("hotfix", "hotfix/unread-bar", &["fix: unread bar height"]),
        Node {
            stack: true,
            ..node(
                "r3-stack-2",
                |theme, folded| {
                    stack_caption(
                        "r3-stack-2",
                        2,
                        "docs: sidebar notes",
                        Some(folded.unwrap_or(false)),
                        theme,
                    )
                },
                vec![
                    empty_branch("pr-421", "docs: sidebar notes"),
                    empty_branch("pr-420", "fix: folded rows carry unread"),
                ],
            )
        },
    ]
}

/// What a tree holds between frames: what's folded, and the row the pointer's on.
struct TreeState {
    folded: HashSet<&'static str>,
    pointed: Option<&'static str>,
}

/// The card's header: a machine's, over its repositories, or a repository's, over its rows.
#[derive(Clone, Copy)]
enum Header {
    Machine,
    Repo(&'static str),
}

/// A card of repositories laid out as a host lays them out, as the stories' `layOut`: each
/// repository's rows flattened, skipping what's folded, its guides from that list, a stack's
/// branches chained on the line they hang from, and lit for the group under the pointer
/// (`pointed_group`). Every row that holds others folds from its glyph.
#[derive(IntoElement)]
struct GuidedTree {
    id: &'static str,
    header: Header,
    repositories: fn() -> Vec<Vec<Node>>,
    folded: &'static [&'static str],
}

impl RenderOnce for GuidedTree {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = Theme::get(cx).clone();
        let folded = self.folded;
        let state = window.use_keyed_state(ElementId::Name(self.id.into()), cx, |_, _| TreeState {
            folded: folded.iter().copied().collect(),
            pointed: None,
        });
        let (shut, pointed) = {
            let state = state.read(cx);
            (state.folded.clone(), state.pointed)
        };
        let toggle = |id: &'static str| {
            let state = state.clone();
            move |window: &mut Window, cx: &mut App| {
                state.update(cx, |state, _| {
                    if !state.folded.remove(id) {
                        state.folded.insert(id);
                    }
                });
                window.refresh();
            }
        };
        let point = |id: Option<&'static str>| {
            let state = state.clone();
            move |hovered: &bool, window: &mut Window, cx: &mut App| {
                if *hovered {
                    state.update(cx, |state, _| state.pointed = id);
                    window.refresh();
                }
            }
        };
        let header_id = match self.header {
            Header::Machine => "machine",
            Header::Repo(name) => name,
        };
        let header_folded = shut.contains(header_id);
        let header = match self.header {
            Header::Machine => machine_item(
                "machine",
                "pavel--macbook-pro-2",
                icon_at(Icon::Laptop, 14.).text_color(theme.muted_foreground),
                Some(machine_status("online", true, &theme).into_any_element()),
            )
            .meta_if(header_folded, || count(MetaCountType::Repos, "2", &theme))
            .meta_if(header_folded, || age("8m", &theme)),
            Header::Repo(name) => repo_item(name, name, &theme),
        }
        .fold(fold(header_folded))
        .on_toggle(toggle(header_id))
        .build(&theme)
        .on_hover(point(None));
        let repositories = match header_folded {
            true => Vec::new(),
            false => (self.repositories)(),
        };
        let last = repositories.len().saturating_sub(1);
        let blocks = repositories.into_iter().enumerate().map(|(ix, nodes)| {
            let mut shown: Vec<(&Node, usize, bool)> = Vec::new();
            fn visit<'a>(
                nodes: &'a [Node],
                depth: usize,
                stacked: bool,
                shut: &HashSet<&'static str>,
                shown: &mut Vec<(&'a Node, usize, bool)>,
            ) {
                for node in nodes {
                    shown.push((node, depth, stacked));
                    if !node.children.is_empty() && !shut.contains(node.id) {
                        visit(&node.children, depth + 1, node.stack, shut, shown);
                    }
                }
            }
            visit(&nodes, 0, false, &shut, &mut shown);
            let chained: Vec<(usize, bool)> = (shown.iter())
                .map(|(_, depth, stacked)| (*depth, *stacked))
                .collect();
            let guides = chain_guides(&chained);
            let depths: Vec<usize> = shown.iter().map(|(_, depth, _)| *depth).collect();
            let at = pointed.and_then(|id| shown.iter().position(|(node, _, _)| node.id == id));
            let lit = pointed_group(&depths, at);
            let rows: Vec<_> = (shown.iter().zip(guides).zip(lit))
                .map(|(((node, depth, _), guides), lit)| {
                    let holds = !node.children.is_empty();
                    let folded = holds.then(|| shut.contains(node.id));
                    let row = (node.row)(&theme, folded)
                        .depth(*depth, guides)
                        .pointer_guides(true)
                        .lit_guide(lit);
                    let row = match holds {
                        true => row.on_toggle(toggle(node.id)),
                        false => row,
                    };
                    (node.id, row)
                })
                .collect();
            // Unread rows one after another join into one line, as the navigator's do.
            let unread: Vec<bool> = rows.iter().map(|(_, row)| row.is_unread()).collect();
            let unread_at = |at: Option<usize>| at.and_then(|at| unread.get(at)) == Some(&true);
            let rows: Vec<AnyElement> = (rows.into_iter().enumerate())
                .map(|(ix, (id, row))| {
                    row.unread_joins(unread_at(ix.checked_sub(1)), unread_at(Some(ix + 1)))
                        .build(&theme)
                        .on_hover(point(Some(id)))
                        .into_any_element()
                })
                .collect();
            v_flex()
                .gap(dp(1.))
                .children(rows)
                .when(ix != last, |el| el.child(row_divider(&theme)))
        });
        let leave = state.clone();
        v_flex()
            .id(self.id)
            .w(dp(334.))
            .flex_none()
            .overflow_hidden()
            .border_1()
            .border_color(theme.border_subtle)
            .rounded(dp(theme.shape.card))
            .bg(theme.background)
            .gap(dp(1.))
            .p(dp(8.))
            .on_hover(move |hovered, window, cx| {
                if !*hovered {
                    leave.update(cx, |state, _| state.pointed = None);
                    window.refresh();
                }
            })
            .child(header)
            .when(!header_folded, |el| el.child(row_divider(&theme)))
            .children(blocks)
    }
}

/// The trees of `SidebarRow.stories.tsx` that fold and show one group's guides at a time.
pub(super) const EXAMPLES: [Example; 3] = [
    Example {
        id: "components-sidebarrow--folding",
        name: "Folding",
        draw: |_| {
            GuidedTree {
                id: "folding",
                header: Header::Machine,
                repositories: || repositories().into_iter().map(|repo| vec![repo]).collect(),
                folded: &[
                    "ios-push-handoff",
                    "pr-377",
                    "pr-292",
                    "resume-on-laptop",
                    "daemon-idle-cpu",
                ],
            }
            .into_any_element()
        },
    },
    Example {
        id: "components-sidebarrow--long-stack",
        name: "Long Stack",
        draw: |_| {
            GuidedTree {
                id: "long-stack",
                header: Header::Repo("test-repo-2"),
                repositories: || vec![busy_repository()],
                folded: &[
                    "pl-branch-4",
                    "pl-branch-2",
                    "pl-branch-26",
                    "pr-24-origin",
                    "pl-branch-12-origin",
                    "unnamed",
                ],
            }
            .into_any_element()
        },
    },
    Example {
        id: "components-sidebarrow--deep-stack",
        name: "Deep Stack",
        draw: |_| {
            GuidedTree {
                id: "deep-stack",
                header: Header::Repo("but-dev"),
                repositories: || vec![deep_repository()],
                folded: &["pr-412", "pr-398", "hotfix"],
            }
            .into_any_element()
        },
    },
];
