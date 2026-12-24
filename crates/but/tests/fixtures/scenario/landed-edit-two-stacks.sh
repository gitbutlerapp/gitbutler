#!/usr/bin/env bash

set -eu -o pipefail

source "${BASH_SOURCE[0]%/*}/shared.sh"

### General Description

# A ws-ref points to a workspace commit with two stacks, which both change a file that a landed commit
# edits. A changes the line that the landed commit edits, B another one.
git-init-frozen
seq 9 >file && git add file && git commit -m "add file"
{ echo 1; echo two; seq 3 9; } >file && git commit -am "edit line 2"
setup_target_to_match_main

git branch B
git checkout -b A
  { echo 1; echo zwei; seq 3 9; } >file && git commit -am "edit line 2 again"
git checkout B
  { echo 1; echo two; seq 3 8; echo nine; } >file && git commit -am "edit line 9"
create_workspace_commit_once A B
