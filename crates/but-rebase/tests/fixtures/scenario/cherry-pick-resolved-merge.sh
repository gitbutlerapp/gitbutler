#!/bin/bash

# Merges of `main` and `feature` whose conflict in `file` was resolved by hand.
#
# base ─┬─ feature ─┬─ keeps-feature, takes-main, combines (`main` is its first parent)
#       ├─ main ────┘
#       │  ├─ adds-other   main moves on without touching `file`
#       │  ├─ edits-again  main edits the same line again
#       │  ├─ reverts      `file` is `base` again
#       │  └─ deletes      `file` is gone, `restores` is its merge with `feature`
#       └─ upstream ── upstream-edits ── upstream-cleans-up
#          never contains `main`, adds `other`, then edits `file`, then deletes `other`.
#          `clean` is the merge of `upstream` and `feature`, which don't conflict

set -eu -o pipefail

git init

echo base > file && git add . && git commit -m "base"
git branch feature
echo main > file && git commit -am "main"

git switch -c adds-other
echo other > other && git add . && git commit -m "adds-other"

git switch -c edits-again main
echo "main again" > file && git commit -am "edits-again"

git switch -c reverts main
echo base > file && git commit -am "reverts"

git switch -c deletes main
git rm file && git commit -m "deletes"

git switch -c upstream feature
echo other > other && git add . && git commit -m "upstream"
git switch -c upstream-edits
echo upstream > file && git commit -am "upstream-edits"
git switch -c upstream-cleans-up
git rm other && git commit -m "upstream-cleans-up"

git switch feature
echo feature > file && git commit -am "feature"

resolve() {
  git switch -c "$1" "$2"
  git merge "$3" || true
  echo "$4" > file && git add file && git commit -am "$1"
}
resolve keeps-feature feature main feature
resolve takes-main feature main main
resolve combines main feature "feature and main"
resolve restores deletes feature feature
git switch -c clean upstream && git merge --no-edit feature
