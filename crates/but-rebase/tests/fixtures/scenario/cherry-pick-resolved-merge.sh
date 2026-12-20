#!/bin/bash

# Merges of `main` and `feature` whose conflict in `file` was resolved by hand.
#
# base ─┬─ feature ─┬─ keeps-feature, takes-main, combines (`main` is its first parent)
#       └─ main ────┘
#          ├─ adds-other   main moves on without touching `file`
#          ├─ edits-again  main edits the same line again
#          └─ reverts      `file` is `base` again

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

git switch feature
echo feature > file && git commit -am "feature"

resolve() {
  git switch -c "$1" "$2"
  git merge "$3" || true
  echo "$4" > file && git commit -am "$1"
}
resolve keeps-feature feature main feature
resolve takes-main feature main main
resolve combines main feature "feature and main"
