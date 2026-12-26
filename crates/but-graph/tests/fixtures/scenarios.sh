#!/usr/bin/env bash

### General Description

# Various directories with different scenarios for testing stack information *with* or *without* a workspace commit.
source "${BASH_SOURCE[0]%/*}/shared.sh"

git init unborn
git init detached
(cd detached
  commit init && git branch other
  commit first && git tag release/v1 && git tag -am "tag object" annotated
  git checkout -f "$(git rev-parse HEAD)"
)

git init main-advanced-remote-advanced-two-shared
(cd main-advanced-remote-advanced-two-shared
  commit init
  commit M1
  git checkout -b soon-origin-main
    commit RM1
  git checkout main
    setup_remote_tracking soon-origin-main main "move"
    commit M2
  add_main_remote_setup
)

git init only-remote-advanced
(cd only-remote-advanced
  commit init
  commit M1
  commit M2
  git checkout -b soon-origin-main
    commit RM1
    git branch soon-other-remote
      setup_remote_tracking soon-other-remote split-segment "move"
    commit RM2
  git checkout main
    setup_remote_tracking soon-origin-main main "move"
  add_main_remote_setup
)

git init single-branch-local-target
(cd single-branch-local-target
  commit M
)

cp -R single-branch-local-target single-branch-local-target-empty-feature
(cd single-branch-local-target-empty-feature
  git checkout -b feature
)

git init single-branch-in-sync
(cd single-branch-in-sync
  commit M
  setup_remote_tracking main
  add_main_remote_setup
)

cp -R single-branch-in-sync single-branch-empty-feature
(cd single-branch-empty-feature
  git checkout -b feature
)

cp -R single-branch-empty-feature single-branch-empty-feature-with-upstream
(cd single-branch-empty-feature-with-upstream
  setup_remote_tracking feature
  git branch --set-upstream-to=origin/feature feature
)

git init history-below-target
(cd history-below-target
  commit old-1
  commit old-2
  commit M
  setup_target_to_match_main
  git checkout -b A
  commit A
)

# Two branches merged into main one after the other, with another commit on top. All commits
# have the same time, so a walk takes them in the order of their ids, which here reaches A before
# "merge A".
git init branches-merged-into-target
(cd branches-merged-into-target
  commit init
  git checkout -b A
    commit A
  git checkout -b B main
    commit B
  git checkout main
  git merge --no-ff -m "merge A" A
  git merge --no-ff -m "merge B" B
  commit upstream
)

git init ad-hoc-branch-integrated-upstream
(cd ad-hoc-branch-integrated-upstream
  commit M1
  git checkout -b old-target
    commit OLD
  git checkout -b feature main
    commit F1
  git checkout -b soon-upstream-trunk
    commit RM1
  setup_remote_tracking soon-upstream-trunk trunk "move"
  git checkout feature
)

cp -R only-remote-advanced only-remote-advanced-with-special-branch-name
(cd only-remote-advanced-with-special-branch-name
  git branch gitbutler/target :/^M1
)

# A top-down split that is highly unusual, but good to assure we can handle it.
git init multi-root
(cd multi-root
  commit A
  git checkout --orphan B && commit B
  git checkout --orphan C && commit C
  git checkout --orphan D && commit D

  git checkout main && git merge --allow-unrelated-histories B
  git checkout C && git merge --allow-unrelated-histories D

  git checkout main && git merge --allow-unrelated-histories C
)

git init ambiguous-worktrees
(cd ambiguous-worktrees
  commit M
  git worktree add ../wt-outside-ambiguous-worktree
  git worktree add wt-inside-ambiguous-worktree
)

# A linked worktree whose branch is ahead of `main`, so its head commit is
# unreachable from any other traversal tip.
git init worktree-ahead
(cd worktree-ahead
  commit M
  git worktree add -b wt-feature ../worktree-ahead-feature
  (cd ../worktree-ahead-feature
    commit W
  )
  git worktree add --detach ../worktree-ahead-detached
  (cd ../worktree-ahead-detached
    commit D
  )
)

# `main` is checked out on the target commit, and so is `idle` in a linked worktree, with no
# commits of its own. The `feature` worktree started there too, and its commits were merged
# into `origin/main`.
git init worktree-merged-beside-worktree-on-target
(cd worktree-merged-beside-worktree-on-target
  commit base
  git worktree add -b feature ../worktree-merged-beside-worktree-on-target-feature
  (cd ../worktree-merged-beside-worktree-on-target-feature
    commit F1
    commit F2
  )
  git worktree add -b idle ../worktree-merged-beside-worktree-on-target-idle
  git checkout -b soon-origin-main
    commit other
    git merge --no-ff -m "merge feature" feature
  git checkout main
  setup_remote_tracking soon-origin-main main "move"
  add_main_remote_setup
)

# A single root that splits up into 4 branches and merges again
git init four-diamond
(cd four-diamond
  commit base
  git checkout -b A && commit A
  git checkout -b B main && commit B
  git checkout -b C main && commit C
  git checkout -b D main && commit D

  git checkout A && git merge B
  git checkout C && git merge D

  git checkout -B merged A && git merge C
)

# A remote reference is seen while traversing another remote.
git init remote-includes-another-remote
(cd remote-includes-another-remote
  commit init
  git checkout -b A
    git branch soon-remote-A
    commit A
  git checkout -b B
    commit B

  git checkout soon-remote-A
    tick
    commit A
    git checkout -b soon-remote-B
    commit B
  setup_remote_tracking soon-remote-A A "move"
  setup_remote_tracking soon-remote-B B "move"

  git checkout B

cat <<EOF >>.git/config
 [remote "origin"]
 	url = .
 	fetch = +refs/heads/*:refs/remotes/origin/*

 [branch "A"]
   remote = "origin"
   merge = refs/heads/A
 [branch "B"]
   remote = "origin"
   merge = refs/heads/B
EOF

)

git init triple-merge
(cd triple-merge
  for c in $(seq 5); do
    commit "$c"
  done
  git checkout -b A
    git branch B
    git branch C
    for c in $(seq 3); do
      commit "A$c"
    done

  git checkout B
    for c in $(seq 3); do
      commit "B$c"
    done

  git checkout C
    for c in $(seq 3); do
      commit "C$c"
    done
  git merge A B
)

git init special-branches
(cd special-branches
  commit init
    git branch gitbutler/target
  commit middle
    git branch gitbutler/edit
  commit top
)


mkdir ws
(cd ws
  git init local-contained-and-target-ahead
  (cd local-contained-and-target-ahead
    commit init
    commit M2
    commit M3
    create_workspace_commit_once main

    git checkout -b soon-origin-main main
      commit RM1
    git checkout gitbutler/workspace
    add_main_remote_setup
    setup_remote_tracking soon-origin-main main "move"
  )

  git init local-target-and-stack
  (cd local-target-and-stack
      commit init
      git checkout -b A
        commit A1
        commit A2
      git checkout main
        commit M2
        commit M3
    create_workspace_commit_once main A

    git checkout -b soon-origin-main main~1
      commit RM1
    git checkout gitbutler/workspace
    add_main_remote_setup
    setup_remote_tracking soon-origin-main main "move"
  )

  git init reproduce-11483
  (cd reproduce-11483
      commit M1
      git branch below
      setup_target_to_match_main
      git checkout -b A
        commit A
      git checkout -b B main
        commit B
    create_workspace_commit_once B A
  )

  git init advanced-stack-tip-outside-workspace
  (cd advanced-stack-tip-outside-workspace
    commit M
    setup_target_to_match_main
    git checkout -b A
      commit A
    git checkout -b B
      commit B
    create_workspace_commit_once B
    git checkout B
      commit B-outside
    git checkout gitbutler/workspace
  )

  # Like above, but the advance is two commits deep so the workspace walk reaches
  # the fork commit before the stack-branch walk does.
  git init advanced-stack-tip-twice-outside-workspace
  (cd advanced-stack-tip-twice-outside-workspace
    commit M
    setup_target_to_match_main
    git checkout -b A
      commit A
    git checkout -b B
      commit B
    create_workspace_commit_once B
    git checkout B
      commit B-outside-1
      commit B-outside-2
    git checkout gitbutler/workspace
  )

  # Like above, but HEAD stays on the advanced branch (single-branch mode).
  git init advanced-stack-tip-twice-outside-workspace-single-branch
  (cd advanced-stack-tip-twice-outside-workspace-single-branch
    commit M
    setup_target_to_match_main
    git checkout -b A
      commit A
    git checkout -b B
      commit B
    create_workspace_commit_once B
    git checkout B
      commit B-outside-1
      commit B-outside-2
  )

  # A branch created on top of the workspace commit itself, with HEAD on it.
  git init branch-on-top-of-workspace-commit
  (cd branch-on-top-of-workspace-commit
    commit M
    setup_target_to_match_main
    git checkout -b A
      commit A
    create_workspace_commit_once A
    git checkout -b C
      commit C-1
      commit C-2
  )

  git init reproduce-11459
  (cd reproduce-11459
    commit M1
    git branch A
    commit M2
    commit M3
      git branch one
      git branch two
      git branch feat-2
      git branch remote
      setup_target_to_match_main
    git checkout -b soon-remote-two
      commit T1
      setup_remote_tracking soon-remote-two two "move"
    git checkout -b soon-anon feat-2
      commit W1
      commit W2
      git branch three
      git branch four
    git checkout -b X A
      commit X1
      setup_remote_tracking X
      commit X2
    git checkout soon-anon
    create_workspace_commit_once soon-anon X
    git branch -d soon-anon
  )

  git init duplicate-workspace-connection
  (cd duplicate-workspace-connection
    # this repo is for reproducing a real double-connection, which isn't always happening but causes issues downstream.
    commit init
    git branch A
    git branch B
    setup_target_to_match_main
    create_workspace_commit_once main
    commit_with_duplicate_parents=$(git cat-file -p  @ | sed '/parent/ { p; }' | git hash-object -t commit --stdin -w)
    git update-ref refs/heads/gitbutler/workspace "${commit_with_duplicate_parents}"

    git checkout -b soon-origin-main main
      commit RM
    git checkout gitbutler/workspace
    mv .git/refs/heads/soon-origin-main .git/refs/remotes/origin/main
  )

  git init duplicate-workspace-connection-no-target
  (cd duplicate-workspace-connection-no-target
    # like above, but don't let the target be advanced.
    commit init
    git branch A
    git branch B
    setup_target_to_match_main
    create_workspace_commit_once main
    commit_with_duplicate_parents=$(git cat-file -p  @ | sed '/parent/ { p; }' | git hash-object -t commit --stdin -w)
    git update-ref refs/heads/gitbutler/workspace "${commit_with_duplicate_parents}"
  )

  # The target and the tip of a branch are each a parent of the workspace commit twice.
  git init workspace-with-repeated-parents
  (cd workspace-with-repeated-parents
    commit M
    git branch empty
    setup_target_to_match_main
    git checkout -b A
      commit A
    git checkout main
    create_workspace_commit_once main A
    commit_with_repeated_parents=$(git cat-file -p @ | sed '/^parent/ { p; }' | git hash-object -t commit --stdin -w)
    git update-ref refs/heads/gitbutler/workspace "${commit_with_repeated_parents}"
  )

  git init ambiguous-worktrees
  (cd ambiguous-worktrees
    commit M1
    commit M-base

    git branch A
    git worktree add -b A-inside wt-A-inside
    git worktree add -b A-outside ../wt-A-outside

    git checkout -b soon-origin-A main
      commit A-remote
    git checkout main
      commit M-advanced
      setup_target_to_match_main

    git checkout -b B A
      commit B
    git checkout A
    git worktree add wt-B-inside B

    create_workspace_commit_once A B
    setup_remote_tracking soon-origin-A A "move"
    git worktree add wt-origin-A-inside origin/A
  )

  git init remote-and-integrated-tracking-linear
  (cd remote-and-integrated-tracking-linear
     commit M1
     commit M-base
     git branch A
     git checkout -b soon-origin-A main
       commit A-remote
     git checkout main
       commit M-advanced
       setup_target_to_match_main

     git checkout A
     create_workspace_commit_once A
     setup_remote_tracking soon-origin-A A "move"
  )

  git init remote-and-integrated-tracking
  (cd remote-and-integrated-tracking
     commit M1
     commit M2
     git checkout -b tmp1
      commit X
     git checkout main
     commit Y
     git merge --no-ff tmp1 -m "M-base"
     git branch A
     git checkout -b soon-origin-A main
       commit A-remote
     git checkout main
       commit M-advanced
       setup_target_to_match_main

     git checkout A
     create_workspace_commit_once A
     setup_remote_tracking soon-origin-A A "move"
  )

  git init remote-and-integrated-tracking-extra-commit
  (cd remote-and-integrated-tracking-extra-commit
     commit M1
     commit M2
     git checkout -b tmp1
      commit X
     git checkout main
     commit Y
     git merge --no-ff tmp1 -m "M-base"
     git checkout -b A
       commit A-local
     git checkout -b soon-origin-A main
       commit A-remote
     git checkout main
       commit M-advanced
       setup_target_to_match_main

     git checkout A
     create_workspace_commit_once A
     setup_remote_tracking soon-origin-A A "move"
  )

  git init single-stack-ambiguous
  (cd single-stack-ambiguous
     commit init
       setup_target_to_match_main
       git branch new-A
       git branch new-B
     git checkout -b A
       commit segment-A
       for name in A-empty-01 A-empty-02 A-empty-03; do
         git branch "$name"
       done
     git checkout -b B
       git branch soon-origin-B
       commit segment-B~1 && git branch B-empty && git branch ambiguous-01
       commit segment-B && git tag without-ref
       commit with-ref
       setup_remote_tracking soon-origin-B B "move"
     create_workspace_commit_once B
  )

  git init single-stack
  (cd single-stack
     commit init
       setup_target_to_match_main
       git branch new-A
     git checkout -b A
       commit segment-A
     git checkout -b B
       commit segment-B~1
         git branch B-sub
       commit segment-B
     create_workspace_commit_once B
  )

  git init incomplete-metadata-stack-order
  (cd incomplete-metadata-stack-order
     commit M
     setup_target_to_match_main

     git branch B
     git checkout -b A
       commit A
     git checkout B
       commit B
     git checkout -b C
       commit C
     create_workspace_commit_once A C
  )

  git init single-merge-into-main
  (cd single-merge-into-main
     commit init
       git branch B
     git checkout -b A
       commit A
     git checkout B
       commit B
     git checkout -b merge
       git merge --no-ff A
       cp .git/refs/heads/merge .git/refs/heads/main
       setup_target_to_match_main
     git checkout -b C
       commit C
     create_workspace_commit_once C
  )

  git init dual-merge
  (cd dual-merge
     commit init
       setup_target_to_match_main
       git branch B
     git checkout -b A
       commit A
     git checkout B
       commit B
     git checkout -b merge
       git merge --no-ff A
       git branch empty-1-on-merge
       git branch empty-2-on-merge
     git checkout -b C
       git branch D
       commit C
     git checkout D
       commit D
     git checkout -b merge-2
       git merge --no-ff C
     create_workspace_commit_once merge-2
  )

  cp -rv dual-merge dual-merge-no-refs
  (cd dual-merge-no-refs
    git branch -d merge-2 C D A B merge empty-2-on-merge empty-1-on-merge main
    rm .git/refs/remotes/origin/main
  )

  git init graph-splitting
  (cd graph-splitting
     commit init
     commit other-1
     git checkout -b entrypoint
       commit A
       commit B
       commit C
     git checkout main
     commit other-2
     create_workspace_commit_once main
  )

  git init just-init-with-two-branches
  (cd just-init-with-two-branches
    commit init
    git branch A
    git branch B
    git checkout -b gitbutler/workspace
  )

  git init just-init-with-branches
  (cd just-init-with-branches
    commit init && setup_target_to_match_main
    for name in A B C D E F gitbutler/workspace; do
      git branch "$name"
    done
  )

  # The remote of 'main' is officially setup.
  git init proper-remote-ahead
  (cd proper-remote-ahead
    commit init && setup_target_to_match_main
    commit shared
    git checkout -b soon-remote;
      commit only-remote-01;
      commit only-remote-02;
    git checkout main && create_workspace_commit_once main
    setup_remote_tracking soon-remote main "move"
  )

  # Feature publication-remote selection without a project target.
  git init deduced-remote-ahead
  (cd deduced-remote-ahead
    commit init
    git checkout -b A
    commit shared
    git checkout -b soon-remote;
      git checkout -b tmp
        commit feat-on-remote
      git checkout soon-remote
      git merge --no-ff -m "merge" tmp && git branch -d tmp
      commit only-remote-01;
      commit only-remote-02;
    git checkout A
      commit A1
      commit A2
    create_workspace_commit_once A
    setup_remote_tracking soon-remote A "move"
    mkdir .git/refs/remotes/push-remote
    cp .git/refs/remotes/origin/A .git/refs/remotes/push-remote/A

cat <<EOF >>.git/config
[remote "origin"]
  url = ./want-just-a-remote-name
  fetch = +refs/heads/*:refs/remotes/origin/*
EOF

  )

  # A remote reference is seen while traversing another remote.
  git init remote-includes-another-remote
  (cd remote-includes-another-remote
    commit init && setup_target_to_match_main
    git checkout -b A
      git branch soon-remote-A
      commit A
    git checkout -b B
      commit B
    create_workspace_commit_once B

    git checkout soon-remote-A
      tick
      commit A
      git checkout -b soon-remote-B
      commit B
    setup_remote_tracking soon-remote-A A "move"
    setup_remote_tracking soon-remote-B B "move"

    git checkout gitbutler/workspace
  )

  git init disambiguate-by-remote
  (cd disambiguate-by-remote
    commit init && setup_target_to_match_main
    git checkout -b A
      commit A
      git branch soon-remote-on-top-of-A
      git branch ambiguous-A
    git checkout -b B
      commit B
      git branch soon-remote-ahead-of-B
      git branch ambiguous-B
    git checkout -b C
      commit C
      git branch soon-remote-on-top-of-C
      git branch ambiguous-C
      git branch soon-remote-on-top-of-ambiguous-C

    create_workspace_commit_once C
    setup_remote_tracking soon-remote-on-top-of-A A "move"
    setup_remote_tracking soon-remote-on-top-of-C C "move"
    setup_remote_tracking soon-remote-on-top-of-ambiguous-C ambiguous-C "move"

    git checkout soon-remote-ahead-of-B
      commit remote-of-B
      setup_remote_tracking soon-remote-ahead-of-B B "move"

    git checkout gitbutler/workspace
  )

  git init two-segments-one-integrated-without-remote
  (cd two-segments-one-integrated-without-remote
    for c in $(seq 3); do
      commit "$c"
    done
    git checkout -b A
      commit 4
      git checkout -b A-feat
        commit "A-feat-1"
        commit "A-feat-2"
      git checkout A
      git merge --no-ff A-feat
      for c in $(seq 5 8); do
        commit "$c"
      done
    git checkout -b B
      commit "B1"
      commit "B2"

    create_workspace_commit_once B

    tick
    git checkout -b soon-origin-main main
      git merge --no-ff A
      for c in $(seq 2); do
        commit "remote-$c"
      done
      setup_remote_tracking soon-origin-main main "move"
    git checkout gitbutler/workspace
  )

  cp -R two-segments-one-integrated-without-remote two-segments-one-integrated
  (cd two-segments-one-integrated
    add_main_remote_setup
  )

  git init on-top-of-target-with-history
  (cd on-top-of-target-with-history
    commit outdated-main
    git checkout -b soon-origin-main
    for c in $(seq 5); do
      commit "$c"
    done
    for name in A B C D E F gitbutler/workspace; do
      git branch "$name"
    done
    setup_remote_tracking soon-origin-main main "move"
    add_main_remote_setup
    git checkout gitbutler/workspace
  )

  # partition 1: main - start of traversal
  # partition 2: workspace - connected to 1 via short route that isn't including the tip of partition 1
  # partition 3: target - connected to 2 via short route and to 1 via longest rout (2 would find 1 first)
  git init gitlab-case
  (cd gitlab-case
    # there is along tail of history under main which we should be able to traverse as well the entrypoint permits.
    commit M1
    commit M2
    commit M3
    commit M4
    commit M5
    commit M6
    commit M7
    commit M8
    commit M9
    commit M10
    # short link to the workspace, connects to 'main'
    git checkout -b main-to-workspace
      commit Ws1

    git checkout main
    commit M2

    # the long link to the workspace, through 'main'
    git checkout -b long-main-to-workspace main
      commit Wl1
      commit Wl2
      commit Wl3
      commit Wl4

    # workspace finds 'main' through short leg.
    git checkout -b workspace main-to-workspace
    git merge -m "W1-merge" --no-ff long-main-to-workspace
    # NOTE: could have multiple lanes, to be done later for realism.
    git checkout -b workspace-to-target
      commit Ts1
      commit Ts2
      commit Ts3
    git checkout -b long-workspace-to-target workspace
      commit Tl1
      commit Tl2
      commit Tl3
      commit Tl4
      commit Tl5
      commit Tl6
      commit Tl7
    git checkout -b soon-remote-main workspace-to-target
      git merge -m "target" --no-ff long-workspace-to-target
    git checkout workspace
    # This creates a workspace commit outside of the workspace, it can't be reached by the target.
    create_workspace_commit_once workspace

    setup_remote_tracking soon-remote-main main "move"
    add_main_remote_setup
  )

  # like above, but triggers a different case where 'main' can't be reached easily.
  git init gitlab-case2
  (cd gitlab-case2
    commit M1
      git branch A
      git branch B
    # short link to the workspace, connects to 'main'
    git checkout -b main-to-workspace
      commit Ws1
    git checkout -b longer-workspace-to-target
      commit Tll1
      commit Tll2
      commit Tll3
      commit Tll4
      commit Tll5
      commit Tll6

    git checkout main
    commit M2

    # the long link to the workspace, through 'main'
    git checkout -b long-main-to-workspace main
      commit Wl1
      commit Wl2
      commit Wl3
      commit Wl4

    # workspace finds 'main' through short leg.
    git checkout -b workspace main-to-workspace
    git merge -m "W1-merge" --no-ff long-main-to-workspace
    # NOTE: could have multiple lanes, to be done later for realism.
    git checkout -b long-workspace-to-target workspace
      commit Tl1
      git merge -m "Tl-merge" --no-ff longer-workspace-to-target
      commit Tl2
      commit Tl3
      commit Tl4
      commit Tl5
      commit Tl6
      commit Tl7
      commit Tl8
      commit Tl9
      commit Tl10
    # target is connected through a long leg that takes longer than everything else
    git checkout -b soon-remote-main long-workspace-to-target
    git checkout workspace
    # This creates a workspace commit outside of the workspace, it can't be reached by the target.
    create_workspace_commit_once workspace

    setup_remote_tracking soon-remote-main main "move"
    add_main_remote_setup
  )
  git init multi-lane-with-shared-segment
  (cd multi-lane-with-shared-segment
    commit M1
    git checkout -b shared
      commit S1
      commit S2
      commit S3
    git checkout -b A
      git branch B
      git branch C
      commit A1
    git checkout B
      commit B1
      commit B2
    git checkout C
      commit C1
      commit C2
      commit C3
    git checkout -b D
      commit D1
    create_workspace_commit_once A B D
    git checkout -b soon-remote-main main
    commit M2

    git checkout gitbutler/workspace
    setup_remote_tracking soon-remote-main main "move"
    add_main_remote_setup
  )

  git init multi-lane-with-shared-segment-one-integrated
  (cd multi-lane-with-shared-segment-one-integrated
    commit M1
    git checkout -b shared
      commit S1
      commit S2
      commit S3
    git checkout -b A
      git branch B
      git branch C
      commit A1
    git checkout B
      commit B1
      commit B2
    git checkout C
      commit C1
      commit C2
      commit C3
    git checkout -b D
      commit D1
    create_workspace_commit_once A B D
    git checkout -b soon-remote-main main
    git merge --no-ff A

    git checkout gitbutler/workspace
    setup_remote_tracking soon-remote-main main "move"
    add_main_remote_setup
  )

  git init three-branches-one-advanced-ws-commit-advanced-fully-pushed-empty-dependent
  (cd three-branches-one-advanced-ws-commit-advanced-fully-pushed-empty-dependent
    commit "init"
    setup_target_to_match_main
    git checkout -b lane main

    git checkout -b advanced-lane
    commit "change"
    # This works without an official remote setup as we go by name as fallback.
    remote_tracking_caught_up advanced-lane
    git branch dependent
    git branch on-top-of-dependent

    create_workspace_commit_once advanced-lane
  )

  git init two-branches-one-advanced-two-parent-ws-commit-advanced-fully-pushed-empty-dependent
  (cd two-branches-one-advanced-two-parent-ws-commit-advanced-fully-pushed-empty-dependent
    commit "init"
    setup_target_to_match_main
    git checkout -b lane main

    git checkout -b advanced-lane
    commit "change"

    create_workspace_commit_aggressively lane advanced-lane

    remote_tracking_caught_up advanced-lane
    git branch dependent advanced-lane
  )

  # There are multiple stacked branches that could lead towards a shared stack.
  git init multiple-stacks-with-shared-segment-and-remote
  (cd multiple-stacks-with-shared-segment-and-remote
    commit init && setup_target_to_match_main
    git checkout -b A
     commit A
     git checkout -b soon-origin-A
       commit A-on-remote

    git checkout -b B-on-A A
      commit "B-on-A"

    git checkout -b C-on-A A
      commit "C-on-A"

    setup_remote_tracking soon-origin-A A "move"
    create_workspace_commit_once B-on-A C-on-A
  )

  git init two-branches-one-advanced-two-parent-ws-commit-diverged-ttb
  (cd two-branches-one-advanced-two-parent-ws-commit-diverged-ttb
    commit "init"
    git checkout -b lane main

    git checkout -b advanced-lane
    commit "change"

    create_workspace_commit_aggressively advanced-lane lane
    # swap trees - Git puts 'lane' first for some reason, but we really need the other way to reproduce a bug!
    commit_swapped_parents=$(git commit-tree -p "HEAD^2" -p "HEAD^1" -m "GitButler Workspace Commit" "HEAD^{tree}")
    echo "${commit_swapped_parents}" >.git/refs/heads/gitbutler/workspace

    git checkout --orphan disjoint-target-tracking
    commit "disjoint remote target"

    setup_remote_tracking disjoint-target-tracking main 'move'
    add_main_remote_setup
    git checkout gitbutler/workspace
  )

  git init two-dependent-branches-with-interesting-remote-setup
  (cd two-dependent-branches-with-interesting-remote-setup
    commit init
    setup_target_to_match_main

    git checkout -b integrated
      commit "integrated in target"
      commit "other integrated"

    git checkout -b soon-A-remote
      commit "shared by name"
    setup_remote_tracking soon-A-remote A "move"

    git checkout -b soon-main-remote integrated
      commit "another unrelated"

    git checkout -b A
      commit "shared by name" --allow-empty

    setup_remote_tracking soon-main-remote main "move"
    create_workspace_commit_once A
  )

  git init no-target-without-ws-commit
  (cd no-target-without-ws-commit
    git remote add origin ./fake/local/path/which-is-fine-as-we-dont-fetch-or-push
    git config branch.A.remote origin
    git config branch.A.merge refs/heads/A
    commit init
    git checkout -b A
      commit A1
      commit A2
    git branch gitbutler/workspace
    git checkout -b soon-A-remote
      commit A-remote
      setup_remote_tracking soon-A-remote A "move"
    git checkout gitbutler/workspace
  )

  git init no-target-without-ws-commit-ambiguous
  (cd no-target-without-ws-commit-ambiguous
    git remote add origin ./fake/local/path/which-is-fine-as-we-dont-fetch-or-push
    git config branch.A.remote origin
    git config branch.A.merge refs/heads/A
    commit init
    git checkout -b A
      commit A1
      commit A2
    git branch gitbutler/workspace
    git branch B
    git checkout -b soon-A-remote
      commit A-remote
      setup_remote_tracking soon-A-remote A "move"
    git checkout gitbutler/workspace
  )

  cp -R no-target-without-ws-commit-ambiguous no-target-without-ws-commit-ambiguous-ahead
  (cd no-target-without-ws-commit-ambiguous-ahead
    # Keep A and B at A2, with both local commits above A's upstream.
    git update-ref refs/remotes/origin/A main
  )

  cp -R no-target-without-ws-commit-ambiguous no-target-without-ws-commit-ambiguous-with-remotes
  (cd no-target-without-ws-commit-ambiguous-with-remotes
    add_main_remote_setup
    remote_tracking_caught_up A
    remote_tracking_caught_up B
    git branch --set-upstream-to=origin/B B
  )

  cp -R no-target-without-ws-commit-ambiguous-with-remotes no-target-without-ws-commit-ambiguous-with-remotes-ahead
  (cd no-target-without-ws-commit-ambiguous-with-remotes-ahead
    # Both upstreams are below the shared local tip, keeping both branch associations visible.
    git update-ref refs/remotes/origin/A main
    git update-ref refs/remotes/origin/B main
  )

  git init no-target-with-ws-commit
  (cd no-target-with-ws-commit
    git remote add origin ./fake/local/path/which-is-fine-as-we-dont-fetch-or-push
    git config branch.A.remote origin
    git config branch.A.merge refs/heads/A
    commit init
    git checkout -b A
      commit A1
      commit A2
    git checkout -b soon-A-remote
      commit A-remote
      setup_remote_tracking soon-A-remote A "move"

    git checkout A
    create_workspace_commit_once A
  )

  git init ws-commit-pushed-to-target
  (cd ws-commit-pushed-to-target
    commit init
    git checkout -b A
      commit A1
    create_workspace_commit_once A
    git checkout -b soon-main-remote
      setup_remote_tracking soon-main-remote main "move"
    add_main_remote_setup

    git checkout gitbutler/workspace
  )

  git init no-ws-no-target-commit-with-managed-ref
  (cd no-ws-no-target-commit-with-managed-ref
    commit init
    git checkout -b A
      commit A1
    git checkout -b gitbutler/workspace
      commit unmanaged
  )

  git init one-stacks-many-refs
  (cd one-stacks-many-refs
    commit init && setup_target_to_match_main
    for name in A B C;  do
      git branch "$name"
    done
    git checkout -b S1
      commit 1
        git branch D
        git branch E
      commit 2
        git branch F
        git branch G

    create_workspace_commit_once S1
  )

  git init multiple-dependent-branches-per-stack-without-ws-commit
  (cd multiple-dependent-branches-per-stack-without-ws-commit
    git commit -m "init" --allow-empty
    setup_target_to_match_main

    git branch lane-segment-01
    git branch lane-segment-02

    git branch lane-2
    git branch lane-2-segment-01
    git branch lane-2-segment-02

    git checkout -b lane
    commit "change"

    git checkout -b gitbutler/workspace
  )
  git init "two-dependent-branches-first-rebased-and-merged"
  (cd "two-dependent-branches-first-rebased-and-merged"
    echo init>file && git add file && git commit -m "init"
    git checkout -b A && echo A >>file && git commit -am "A"
    git checkout -b B && echo B >>file && git commit -am "B"
    create_workspace_commit_once B
    git checkout -b soon-origin-main main
      tick
      git cherry-pick A

    git checkout gitbutler/workspace
    setup_remote_tracking soon-origin-main main "move"

    add_main_remote_setup
    cp .git/refs/remotes/origin/main .git/refs/remotes/origin/A
  )

  git init "two-dependent-branches-rebased-with-remotes-merge-one-local"
  (cd "two-dependent-branches-rebased-with-remotes-merge-one-local"
    echo init>file && git add file && git commit -m "init"
    git checkout -b A && echo A >>file && git commit -am "A"
    git checkout -b B && echo B >>file && git commit -am "B"
    create_workspace_commit_once B
    git checkout -b soon-origin-A main
      tick
      git cherry-pick A
      git checkout -b soon-origin-B
      git cherry-pick B
    git checkout -b soon-origin-main main
      git merge --no-ff A
    git checkout gitbutler/workspace

    setup_remote_tracking soon-origin-A A "move"
    setup_remote_tracking soon-origin-B B "move"
    setup_remote_tracking soon-origin-main main "move"

    add_main_remote_setup
  )

  git init "two-dependent-branches-rebased-with-remotes-squash-merge-one-remote"
  (cd "two-dependent-branches-rebased-with-remotes-squash-merge-one-remote"
    echo init>file && git add file && git commit -m "init"
    git checkout -b A && echo A >>file && git commit -am "A"
    git checkout -b B && echo B >>file && git commit -am "B"
    git checkout -b C && echo C >>file && git commit -am "C"
    git checkout -b D && echo D >>file && git commit -am "D"

    git checkout main
      tick
      # easy squash-merge simulation of only A
      git cherry-pick A
      setup_target_to_match_main
    git checkout -b rebased-D
      git cherry-pick B
      git cherry-pick C
      git cherry-pick D

      # setup free-standing remotes that were previously pushed.
      # replace local branches as they don't matter there.
      setup_remote_tracking A A "move"
      setup_remote_tracking B B "move"
      setup_remote_tracking C C "move"
      setup_remote_tracking D D "move"

      # get our rebased tip back
      git branch -m D

    create_workspace_commit_once D
  )

  git init "two-dependent-branches-rebased-with-remotes-squash-merge-one-remote-ambiguous"
  (cd "two-dependent-branches-rebased-with-remotes-squash-merge-one-remote-ambiguous"
    echo init>file && git add file && git commit -m "init"
    git checkout -b A && echo A >>file && git commit -am "A"
    git branch B
    git branch C
    git checkout -b D && echo D >>file && git commit -am "D"

    git checkout main
      tick
      # easy squash-merge simulation of only A
      git cherry-pick A
      setup_target_to_match_main
    git checkout -b rebased-D
      git cherry-pick D

      # setup free-standing remotes that were previously pushed.
      # replace local branches as they don't matter there.
      setup_remote_tracking A A "move"
      setup_remote_tracking B B "move"
      setup_remote_tracking C C "move"
      setup_remote_tracking D D "move"

      # get our rebased tip back
      git branch -m D

    create_workspace_commit_once D
  )

  git init "stacked-bottom-remote-still-points-at-now-split-top"
  (cd "stacked-bottom-remote-still-points-at-now-split-top"
    commit init
    setup_target_to_match_main
    git checkout -b bottom
        commit "B"
    git checkout -b top
        commit "T"
    # origin/bottom previously pointed at the combined push (T), but the
    # branches were since split locally so that bottom now contains only B
    # and top contains T on top of bottom. Force-push is required to clear
    # T from origin/bottom.
    setup_remote_tracking top bottom "cp"
    create_workspace_commit_once top
  )

  git init special-branches
  (cd special-branches
    commit init
      git branch gitbutler/target
    commit middle
      git branch gitbutler/edit
    commit top
    create_workspace_commit_once main
  )

  git init special-branches-edgecase
  (cd special-branches-edgecase
    commit init
    commit M1
    git branch gitbutler/target
    setup_remote_tracking "gitbutler/target"
    commit M2
    setup_target_to_match_main
    git checkout -b A
    commit middle
      git branch gitbutler/edit
    commit top
    create_workspace_commit_once A
  )

  git init branches-ahead-of-workspace
  (cd branches-ahead-of-workspace
    commit init
    add_main_remote_setup

    git checkout -b A
      git branch B
      git branch C
      git branch D
      commit A1
      git branch A-middle
      commit A2
    git checkout B
      commit B1
      commit B2
      git branch B-middle
      remote_tracking_caught_up B-middle
      commit B3
    git checkout C
      commit C1
      git branch C-bottom
      commit C2
    git checkout D
      commit D1
      git branch new-name-for-D

    git checkout main
      git merge --no-ff A
      git merge --no-ff B-middle
      remote_tracking_caught_up main

    git checkout A
    create_workspace_commit_once A B C D

    git checkout A
      commit A2-outside
    git checkout A-middle
      commit A1-outside
      remote_tracking_caught_up A-middle
    git checkout B-middle
      commit B2-outside
      git branch intermediate-branch
      commit B3-outside
    git checkout C-bottom
      commit C1-outside
      git checkout -b tmp @~1
        tick
        commit C1-outside2
      git checkout C-bottom
      git merge --no-ff tmp -m "C2 merge commit"
    git checkout D
      commit D2-outside
    git checkout gitbutler/workspace
  )

  git init advanced-workspace-ref
  (cd advanced-workspace-ref
    commit M1
    commit M2
    setup_target_to_match_main
    git checkout -b A
      git branch B
      commit A1
    git checkout B
      commit B1

    create_workspace_commit_once B A
    commit on-top1
    git checkout -b branch-on-top
      commit on-top-sibling
    git checkout gitbutler/workspace
    git merge --no-ff branch-on-top -m "on-top2-merge"
    commit on-top3
    git branch intermediate-ref
    commit on-top4
  )

  git init advanced-workspace-ref-and-single-stack
  (cd advanced-workspace-ref-and-single-stack
    commit M1
    commit M2
    setup_target_to_match_main
    git checkout -b A
      commit A1
    create_workspace_commit_once A
    commit on-top1
    git checkout -b branch-on-top
      commit on-top-sibling
    git checkout gitbutler/workspace
    git merge --no-ff branch-on-top -m "on-top2-merge"
    commit on-top3
    git branch intermediate-ref
    commit on-top4

    git checkout gitbutler/workspace
  )

  git init two-branches-one-below-base
  (cd two-branches-one-below-base
    commit M1
    commit M2
    git checkout -b A
      commit A1
    git checkout main
      tick
      commit M3
      # important to have a clear target right below B,
      # so A is below that.
      git branch B
      commit M4
      setup_target_to_match_main
    git checkout B
      commit B1
    create_workspace_commit_once B A
  )

  git init two-branches-one-above-base
  (cd two-branches-one-above-base
    commit M1
    commit M2
    git branch B
    commit M3
    setup_target_to_match_main
    git checkout -b A
      commit A1
    git checkout B
      tick
      commit B1
    create_workspace_commit_once B A
  )

  git init dependent-branch-on-base
  (cd dependent-branch-on-base
    commit M1
    setup_target_to_match_main
    git branch B
    git branch below-below-A
    git branch below-A
    git branch below-B
    git branch below-below-B
    git branch C
    git branch below-C
    git branch below-below-C
    git checkout -b A
      commit A1
    git checkout C
      commit C1
      git branch C1-1
      git branch C1-2
      git branch C1-3
      commit C2
      git branch C2-1
      git branch C2-2
      git branch C2-3
    create_workspace_commit_aggressively C B A
  )

  mkdir edit-commit
  (cd edit-commit
    git init simple
    (cd simple
      commit init
      setup_target_to_match_main
      git checkout -b A
        commit A1
        git branch gitbutler/edit
        commit A2
      create_workspace_commit_once A
    )
  )

  git init local-target-ahead-and-on-stack-tip
  (cd local-target-ahead-and-on-stack-tip
    commit init
    setup_target_to_match_main
    commit A
    git checkout -b A
    create_workspace_commit_once A
  )

  git init unapplied-branch-on-base
  (cd unapplied-branch-on-base
    commit init
    git branch unapplied
    setup_target_to_match_main
    create_workspace_commit_once main
  )

  # A branch ahead of the workspace base stands in for a linked-worktree HEAD -
  # unreachable from the workspace or target unless seeded as a worktree tip.
  git init worktree-ahead
  (cd worktree-ahead
    commit init
    setup_target_to_match_main
    git checkout -b wt-feature
      commit W
    git checkout main
    create_workspace_commit_once main
  )

  # Like worktree-ahead, but wt-feature is checked out in a real linked worktree.
  git init worktree-ahead-checkout
  (cd worktree-ahead-checkout
    commit init
    setup_target_to_match_main
    git checkout -b wt-feature
      commit W
    git checkout main
    create_workspace_commit_once main
    git worktree add ../worktree-ahead-checkout-feature wt-feature
  )

  # The worktree fork predates the target, beyond its normal traversal allowance.
  git init worktree-behind-target
  (cd worktree-behind-target
    commit init
    tick
    commit base
    git branch wt-feature
    for n in $(seq 1 6); do
      tick
      commit "M$n"
    done
    setup_target_to_match_main
    create_workspace_commit_once main
    git worktree add ../worktree-behind-target-feature wt-feature
    (cd ../worktree-behind-target-feature
      tick
      commit W1
      tick
      commit W2
    )
  )

  git init target-shared-with-unapplied-and-origin-head
  (cd target-shared-with-unapplied-and-origin-head
    commit init
    commit M1
    setup_target_to_match_main
    setup_remote_tracking main HEAD

    git branch unapplied
    git branch base-peer
    for n in $(seq 1 8); do
      git branch "base-peer-$n"
    done

    git checkout -b survivor
      commit S1
      commit S2

    create_workspace_commit_once survivor
  )

  git init remote-far-in-ancestry
  (cd remote-far-in-ancestry
    commit M1
    git checkout -b soon-A-remote
      commit R2
      commit R3
      setup_remote_tracking soon-A-remote A move
    git checkout main
    commit M2
    commit M3
    commit M4
    commit M5
    commit M6
    commit M7
    commit M8
    commit M9
    commit M10
    commit M11
    commit M12
    setup_target_to_match_main
    git checkout -b A
    commit A1
    commit A2
    commit A3
    create_workspace_commit_once A
  )


  git init no-ws-ref-no-ws-commit-two-branches
  (cd no-ws-ref-no-ws-commit-two-branches
    commit M1
    commit M2
    setup_target_to_match_main

    git branch A
    git branch B

    create_workspace_commit_once A B
  )

  git init main-with-remote-and-workspace-ref
  (cd main-with-remote-and-workspace-ref
    commit M1
    commit on-remote-only
    setup_target_to_match_main
    git reset --hard @~1
    git branch gitbutler/workspace
  )

  # Complex merge history with origin/master as target, simulating a real-world
  # GitButler workspace scenario with multiple merged PRs and a local stack.
  # This models the git history:
  #
  # *   (origin/master) Merge pull request #11567
  # |\
  # | * Address Copilot review
  # | * refactor
  # | * rub: uncommitted hunk
  # | * id: ensure branch IDs work
  # * | (tag: nightly/0.5.1755) refactor-remove-unused-css-variables
  # * |   Merge pull request #11571
  # |\ \
  # | * | Restrict visibility of some functions
  # |/ /
  # | | * (HEAD -> gitbutler/workspace) GitButler Workspace Commit
  # | | * (reimplement-insert-blank-commit) compatibility improvements
  # | | * rename reword_commit
  # | | * Reimplement insert blank commit
  # | |/
  # |/|
  # * |   (tag: nightly/0.5.1754) Merge pull request #11574
  # |\ \
  # | * (Byron/fix) Adjust type...
  # * |   Merge pull request #11573
  git init reproduce-12146
  (cd reproduce-12146
      commit "add M"
      setup_target_to_match_main
      git checkout -b A
        commit "add A"
      git checkout -b B
        commit "New commit on branch B"
      git checkout A
    create_workspace_commit_once A B
  )

  git init complex-merge-origin-main
  (cd complex-merge-origin-main
    # Start with initial history
    commit init
    commit base

    # Create the Byron/fix branch for PR #11574
    git checkout -b byron-fix
      commit "Adjust type of ui.check_for_updates_interval_in_seconds"
    git checkout main

    # Create base for PR #11573
    git checkout -b pr-11573
      commit "fix kiril reword example"
    git checkout main

    # Merge PR #11573 into main
    tick
    git merge --no-ff pr-11573 -m "Merge pull request #11573"

    # Merge PR #11574 (Byron/fix)
    tick
    git tag nightly/0.5.1754
    git merge --no-ff byron-fix -m "Merge pull request #11574 from Byron/fix"

    # Create PR #11571 branch
    git checkout -b pr-11571
      commit "Restrict visibility of some functions"
    git checkout main

    # Merge PR #11571
    tick
    git merge --no-ff pr-11571 -m "Merge pull request #11571"

    # Create the refactor commit (PR #11576)
    tick
    commit "refactor-remove-unused-css-variables (#11576)"
    git tag nightly/0.5.1755

    # Create the jt/uhunk2 PR branch (#11567) from earlier point
    git checkout -b jt-uhunk2 "HEAD~3"
      commit "id: ensure that branch IDs work"
      commit "rub: uncommitted hunk to unassigned area"
      commit "refactor"
      commit "Address Copilot review"
    git checkout main

    # Merge PR #11567 into main to create origin/main
    tick
    git merge --no-ff jt-uhunk2 -m "Merge pull request #11567 from gitbutlerapp/jt/uhunk2"

    # Setup origin/main as remote tracking
    setup_target_to_match_main

    # Now create the workspace branch from an earlier point in history
    # (branching off before the latest merges, simulating local work)
    git checkout -b local-stack "nightly/0.5.1754"
      commit "Reimplement insert blank commit"
      commit "rename reword_commit to commit_reword"
      commit "composability improvements"
      git branch reimplement-insert-blank-commit
      git branch reconstructed-insert-blank-commit-branch

    # Create the workspace commit
    git checkout -b gitbutler/workspace
    git commit --allow-empty -m "GitButler Workspace Commit"
  )

  # A stack where the bottom commit is a local merge that's already integrated
  # into origin/main. The merge commit is kept because it is above the fork
  # point — it's part of the branch's history.
  #
  # History:
  #   ws ─ D ─ C ─ local-merge ─ init
  #                     │            │
  #                     └── fix ─────┘
  #   origin/main: upstream-merge ─ fix ─ init
  #
  # "local-merge" and "upstream-merge" merge the same branch ("fix") but are
  # different commits (different committer, like GitHub vs local).
  git init integrated-merge-at-bottom
  (cd integrated-merge-at-bottom
     commit init

     # Create the fix branch
     git checkout -b fix
       commit fix

     # Simulate GitHub merging the PR into main (upstream merge)
     git checkout main
       GIT_COMMITTER_NAME="GitHub" GIT_COMMITTER_EMAIL="noreply@github.com" \
         git merge --no-ff -m "Merge pull request #1 from fix" fix
       setup_target_to_match_main

     # Create a local merge of the same branch (as if the user had merged locally)
     git checkout -b local-stack main~1
       git merge --no-ff -m "Merge pull request #1 from fix" fix

     # Add two real commits on top
       commit C
       commit D

     create_workspace_commit_once local-stack
  )

  # A branch with a commit, then a merge from main, then another commit.
  # The merge-from-main moves the merge base up past the first commit,
  # so merge-base-counting pruning should still show both real commits.
  git init merge-from-main-in-branch
  (cd merge-from-main-in-branch
     commit init

     # Create the branch from init
     git checkout -b my-branch
       commit branch-commit-1

     # Advance main with a commit after the branch was created
     git checkout main
       commit main-advance
       setup_target_to_match_main

     # Back to the branch: merge main into it, then add another commit
     git checkout my-branch
       git merge --no-ff -m "Merge main into my-branch" main
       commit branch-commit-2

     create_workspace_commit_once my-branch
  )

  # A branch whose commits are integrated (merged upstream via origin/main)
  # but the workspace target hasn't advanced past them yet.
  # The target_commit_id will be set to "init" in the test, while origin/main
  # has moved forward to include the branch's commits via a merge.
  #
  # History:
  #   gitbutler/workspace ─ B ─ A ─ init   (my-branch at B)
  #   origin/main: merge(my-branch) ─ B ─ A ─ init
  #
  # With target at "init", A and B are above the target and should be kept
  # even though they're marked integrated.
  # A ref (tag or branch) points at the workspace commit itself,
  # and that ref is the entrypoint for traversal.
  git init entrypoint-on-workspace-commit
  (cd entrypoint-on-workspace-commit
    commit init
    setup_target_to_match_main

    git checkout -b A
      commit A1
      commit A2

    create_workspace_commit_once A
    # Place a tag on the workspace commit so it can be used as entrypoint
    git tag my-tag HEAD
  )

  # A workspace where the local branch was deleted, leaving only the remote
  # tracking branch. The workspace commit still has the old branch tip as parent.
  # This tests whether a remote-only segment at the start of a stack is handled.
  git init remote-only-stack-top
  (cd remote-only-stack-top
    commit init
    setup_target_to_match_main

    git checkout -b A
      commit A1
      commit A2

    # Copy A to origin/A, then delete local A
    setup_remote_tracking A A cp
    create_workspace_commit_once A

    # Delete the local branch (we're on gitbutler/workspace now)
    git branch -D A
  )

  # A local branch B stacked on top of a remote-only branch origin/A.
  # origin/A has commits on the first-parent path between B and main.
  # This tests whether a remote-only segment trailing a local segment is handled.
  git init remote-trailing-local-stack
  (cd remote-trailing-local-stack
    commit init
    setup_target_to_match_main

    git checkout -b soon-origin-A
      commit A1
      commit A2
    setup_remote_tracking soon-origin-A A move

    git checkout -b B
      commit B1
      commit B2

    create_workspace_commit_once B
  )

  # A workspace where the only ref on the branch commits is origin/A (remote).
  # The local branch never existed - only the remote was fetched.
  # This tests that a remote-only ref at the top of the stack still produces the
  # correct workspace output without requiring any special pruning.
  git init remote-ref-as-stack-top
  (cd remote-ref-as-stack-top
    commit init
    setup_target_to_match_main

    # Create commits and move them directly to origin/A (no local branch ever)
    git checkout -b temp-A
      commit A1
      commit A2
    setup_remote_tracking temp-A A move
    # temp-A is now gone, only origin/A exists

    # Manually create workspace merging origin/A's commit
    git checkout main
    git checkout -b gitbutler/workspace
    git merge --no-ff -m "GitButler Workspace Commit" origin/A
  )

  git init integrated-above-target
  (cd integrated-above-target
     commit init

     # Branch with two commits
     git checkout -b my-branch
       commit A
       commit B

     # Simulate upstream merging the branch
     git checkout main
       git merge --no-ff -m "Merge branch my-branch" my-branch
       setup_target_to_match_main

     # Back to branch for workspace
     git checkout my-branch
     create_workspace_commit_once my-branch
  )

  # origin/main has advanced past the stored target, and an old branch forks below
  # the target - dragging the workspace base below it so the integrated commits
  # between base and target are exposed in every stack.
  git init integrated-below-target-upstream-ahead
  (cd integrated-below-target-upstream-ahead
     commit init
     commit base
     commit target
     commit upstream
     setup_target_to_match_main

     # Old branch forks at 'base', below the (later) stored target.
     git checkout -b old-branch main~2
       commit O
     # Real work on top of the stored target.
     git checkout -b my-branch main~1
       commit W
     create_workspace_commit_once my-branch old-branch
  )

  # X forks below the target (at 'c1') and catches up via `merge origin/main`, so the
  # target enters X only through the merge's second parent. The trunk below the fork
  # ('c1', 'init') must be pruned, leaving X's own commits; origin/main stays ahead.
  git init catchup-merge-leak
  (cd catchup-merge-leak
     commit init
     commit c1
     commit c2
     commit T
     commit B
     commit U
     setup_target_to_match_main
     git checkout -b X main~4
       commit x1
       git merge --no-ff main -m "catch up to origin/main"
       commit x2
     create_workspace_commit_once X
  )

  # A branch checked out in a linked worktree points at the tip commit of an
  # applied workspace branch, so the worktree ref competes with the stack
  # branch for that commit.
  git init worktree-ref-at-applied-branch
  (cd worktree-ref-at-applied-branch
    commit init
    setup_target_to_match_main
    git checkout -b foo
      commit A
    git worktree add -b wsref ../worktree-ref-at-applied-branch-wt foo
    create_workspace_commit_once foo
  )

  # A branch checked out in a linked worktree points at the tip of an applied
  # branch that also has a remote tracking branch.
  git init worktree-ref-at-remote-tracked-branch
  (cd worktree-ref-at-remote-tracked-branch
    commit init
    setup_target_to_match_main
    git checkout -b foo
      commit A
    git checkout -b soon-origin-foo foo
    git checkout -b soon-origin-wsref foo
    git checkout foo
    setup_remote_tracking soon-origin-foo foo "move"
    setup_remote_tracking soon-origin-wsref wsref "move"
    git worktree add -b wsref ../worktree-ref-at-remote-tracked-branch-wt foo
    create_workspace_commit_once foo
  )

  # A branch checked out in a linked worktree points into the middle of an
  # applied branch's commits, below its tip.
  git init worktree-ref-mid-stack
  (cd worktree-ref-mid-stack
    commit init
    setup_target_to_match_main
    git checkout -b foo
      commit A1
      commit A2
    git worktree add -b wsref ../worktree-ref-mid-stack-wt foo~1
    create_workspace_commit_once foo
  )
)
