#!/usr/bin/env bash
set -euo pipefail
sudo apt-get update -q
sudo apt-get install -yq --no-install-recommends \
  libwebkit2gtk-4.1-dev libasound2-dev librsvg2-dev libxdo-dev patchelf file rpm xdg-utils "$@"
