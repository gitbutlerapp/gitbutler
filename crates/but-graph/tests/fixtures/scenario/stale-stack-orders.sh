#!/usr/bin/env bash
set -eu -o pipefail

# Many stacks of two branches that forked off `main` long ago, which has moved on by many commits
# since, and `A` checked out on top of `main` with `A-top` stacked on it. The tests persist the
# stack orders of all of them. `passed-on-main` rests on an old commit of `main`, and the remote
# `other` left its `main` at the fork point, while `origin/main` is up to date.
git init -b main
git config user.name Test
git config user.email test@example.com
git config commit.gpgsign false

time=946684800
function commit() {
  time=$((time + 60))
  GIT_AUTHOR_DATE="$time +0000" GIT_COMMITTER_DATE="$time +0000" \
    git commit --quiet --allow-empty -m "$1"
}

commit fork-point
for n in $(seq 1 20); do
  git checkout --quiet -b "stale-$n" main
  commit "stale-$n"
  git checkout --quiet -b "stale-$n-top"
  commit "stale-$n-top"
done

git checkout --quiet main
for n in $(seq 1 50); do
  commit "M$n"
done
git branch passed-on-main main~49

git remote add origin https://example.com/origin.git
git update-ref refs/remotes/origin/main main
git config branch.main.remote origin
git config branch.main.merge refs/heads/main
git remote add other https://example.com/other.git
git update-ref refs/remotes/other/main "$(git rev-list --max-parents=0 main)"

git checkout --quiet -b A
commit A
git checkout --quiet -b A-top
commit A-top
git checkout --quiet A
