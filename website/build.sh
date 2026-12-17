#!/bin/sh
set -eu
cd "$(dirname "$0")"
rm -rf dist/ktfm
mkdir -p dist/ktfm/screenshots
cp index.html style.css demo.js IBMPlexSans-Regular.ttf OFL.txt dist/ktfm/
cp screenshots/*.png dist/ktfm/screenshots/
