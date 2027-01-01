#!/usr/bin/env bash

set -eu -o pipefail

source "${BASH_SOURCE[0]%/*}/shared.sh"

### General Description

# The target branch has a root commit, a commit adding a file, a merged branch of two commits, and
# a commit editing the file. On top is a workspace with the single stack `A`.
git init

echo base >base
git add base
git commit -m "root"
echo one >feature
git add feature
git commit -m "add feature"

git checkout -b topic
  echo 1 >topic-1
  git add topic-1
  git commit -m "topic 1"
  echo 2 >topic-2
  git add topic-2
  git commit -m "topic 2"
git checkout main
git merge --no-ff topic -m "Merge branch 'topic'"
git branch -D topic

echo two >feature
git commit -am "edit feature"
setup_target_to_match_main

git checkout -b A
  echo a >file-a
  git add file-a
  git commit -m A
create_workspace_commit_once A
