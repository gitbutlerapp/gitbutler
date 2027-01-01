#!/usr/bin/env bash

set -eu -o pipefail

source "${BASH_SOURCE[0]%/*}/shared.sh"

git-init-frozen
setup_secret_filter
echo base > file.txt
printf 'base\n' >a.secret
printf 'base\n' >b.secret
git add .gitattributes file.txt a.secret b.secret
git commit -m "base"
git update-ref refs/heads/base HEAD

git checkout -b A
echo change-on-A > file.txt
printf 'changed on A\n' >a.secret
git add file.txt a.secret
git commit -m "A-change"

git checkout main
echo change-on-main > file.txt
git add file.txt
git commit -m "main-change"
setup_target_to_match_main

git checkout A
create_workspace_commit_once A
