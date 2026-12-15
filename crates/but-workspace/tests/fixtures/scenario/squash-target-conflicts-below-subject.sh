#!/usr/bin/env bash

set -eu -o pipefail

git init

git checkout -b base
printf 'a\nb\n' > f.txt
git add f.txt
git commit -m "base"

git checkout -b x
printf 'a\nX\nb\n' > f.txt
git add f.txt
git commit -m "X"

git checkout -b b
printf 'a\nX\nB\n' > f.txt
git add f.txt
git commit -m "B"

git checkout -b r
printf 'a\nB\n' > f.txt
git add f.txt
git commit -m "R"
