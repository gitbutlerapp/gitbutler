#!/usr/bin/env bash

set -eu -o pipefail

source "${BASH_SOURCE[0]%/*}/shared.sh"

git init
commit "local target"
setup_target_to_match_main

git checkout -b upstream
commit "shared parent"
git checkout -b side
commit-file side
git checkout upstream
git merge --no-ff -m "merge side" side
git branch -d side
commit "remote tip"

git checkout -b B main
commit-file independent
git checkout -b A upstream~
setup_remote_tracking upstream main 'move'
commit-file feature
# Empty stacks share a single workspace parent at the stored cutoff.
git branch empty-1 A~
git branch empty-2 A~
git checkout -b gitbutler/workspace A~
git merge --no-ff -m "GitButler Workspace Commit" A B
