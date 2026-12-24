#!/usr/bin/env bash

set -eu -o pipefail

source "${BASH_SOURCE[0]%/*}/shared.sh"

git init
commit "local target"
setup_target_to_match_main
mode=${1:-merge}

git checkout -b upstream
commit-file first
case "$mode" in
  merged-upstream)
    ;;
  linear)
    commit-file second
    ;;
  diverged)
    git checkout main
    commit-file local
    git checkout upstream
    ;;
  *)
    if [[ "$mode" == second-parent* ]]; then
      git checkout -b side main
      commit-file side
      git branch -f main HEAD
    else
      git checkout -b side
      commit-file side
    fi
    git checkout upstream
    git merge --no-ff -m "merge side" side
    git branch -d side
    ;;
esac

if [[ "$mode" == second-parent-diverged ]]; then
  git checkout main
  commit-file local
fi
git checkout -b B main
commit-file independent
if [[ "$mode" == diverged || "$mode" == merged-upstream ]]; then
  git checkout -b A main
else
  git checkout -b A upstream
fi
commit-file feature
git checkout upstream
if [[ "$mode" == ahead ]]; then
  commit-file beyond-cutoff
  git branch -f main HEAD
fi
if [[ "$mode" == merged-upstream ]]; then
  git checkout main
  git merge --no-ff -m "already merged upstream" upstream
else
  commit-file tip
fi
git checkout A
setup_remote_tracking upstream main 'move'

# Empty stacks share a single workspace parent at the stored cutoff.
git branch empty-1 A~
git branch empty-2 A~
git checkout -b gitbutler/workspace A~
git merge --no-ff -m "GitButler Workspace Commit" A B
