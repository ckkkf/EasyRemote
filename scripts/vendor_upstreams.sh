#!/bin/sh
# Vendor the three upstream projects EasyRemote is built on.
#
# The sources are not committed (see .gitignore): this script reproduces them at
# the exact commits the integration was written against.
set -eu

here=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$here/third_party"
cd "$here/third_party"

fetch() {
  name=$1; repo=$2; commit=$3; submodules=$4
  if [ -d "$name" ] && [ -n "$(ls -A "$name" 2>/dev/null)" ]; then
    echo "==> $name already present"
    return
  fi
  echo "==> $name @ $commit"
  if [ "$submodules" = "yes" ]; then
    git clone --quiet "https://github.com/$repo.git" "$name"
    git -C "$name" checkout --quiet "$commit"
    git -C "$name" submodule update --init --recursive --depth 1 --quiet
  else
    git clone --quiet --depth 1 "https://github.com/$repo.git" "$name"
  fi
}

fetch EasyTier            EasyTier/EasyTier                     6ddcb67 no
fetch moonlight-common-c  moonlight-stream/moonlight-common-c   b618ef2 yes
fetch Sunshine            LizardByte/Sunshine                  738edb6 yes

echo "==> done"
du -sh EasyTier moonlight-common-c Sunshine 2>/dev/null
