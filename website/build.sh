#!/bin/sh
set -eu
cd "$(dirname "$0")"
rm -rf dist/ktfm
mkdir -p dist/ktfm
cp index.html ../build/ktfm.svg IBMPlexSans-Regular.ttf OFL.txt dist/ktfm/
cp -R styles scripts screenshots videos dist/ktfm/
