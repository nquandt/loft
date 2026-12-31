#!/bin/sh
# What a build of loft needs on Ubuntu.
set -eu
sudo apt-get update -qq
sudo apt-get install -y -qq --no-install-recommends clang llvm lld pkg-config \
  libfontconfig-dev libfreetype-dev libwayland-dev libx11-xcb-dev libxcb1-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libvulkan1 mesa-vulkan-drivers
