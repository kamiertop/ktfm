#!/bin/sh
set -eu
cd "$(dirname "$0")"
rm -rf dist/ktfm
mkdir -p dist/ktfm/en dist/ktfm/screenshots
cp index.html ../build/ktfm.svg IBMPlexSans-Regular.ttf OFL.txt dist/ktfm/
cp en/index.html dist/ktfm/en/
cp -R styles scripts videos dist/ktfm/
cp screenshots/*.png dist/ktfm/screenshots/
cp ../docs/screenshots/*.png dist/ktfm/screenshots/
