#!/usr/bin/env bash

set -eu -o pipefail

git init

# Like a repository that uses Git LFS on a machine without `git-lfs`.
echo '*.bin filter=lfs' >.gitattributes
for name in unchanged.bin edited.bin executable.bin deleted.bin renamed.bin plain; do
  echo "$name in Git" >"$name"
done
mkdir data && touch data/.gitkeep
git add . && git commit -m "init"
git config filter.lfs.clean 'does-not-exist %f'

echo edited >>edited.bin
echo edited >>plain
chmod +x executable.bin
rm deleted.bin
mv renamed.bin renamed-to.bin
echo new >new.bin
