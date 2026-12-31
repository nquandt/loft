#!/bin/sh
# What a build of loft needs on Ubuntu.
set -eu
sudo apt-get update -qq
sudo apt-get install -y -qq --no-install-recommends clang llvm lld pkg-config \
  libfontconfig-dev libfreetype-dev libwayland-dev libx11-xcb-dev libxcb1-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libvulkan1 mesa-vulkan-drivers \
  libasound2-dev libglib2.0-dev libdrm-dev libgbm-dev libx11-dev libxfixes-dev libxdamage-dev \
  libxrandr-dev libxcomposite-dev libxext-dev
# libWebRTC needs a newer clang than Ubuntu has. The key is the one of apt.llvm.org.
release=$(. /etc/os-release && echo "$VERSION_CODENAME")
key=$(mktemp)
curl -fsSL -o "$key" https://apt.llvm.org/llvm-snapshot.gpg.key
gpg --show-keys --with-colons "$key" | grep -q '^fpr:*6084F3CF814B57C1CF12EFD515CF4D18AF4F7421:$'
sudo install -m 644 "$key" /etc/apt/keyrings/llvm.asc
echo "deb [signed-by=/etc/apt/keyrings/llvm.asc] https://apt.llvm.org/$release/ llvm-toolchain-$release-21 main" |
  sudo tee /etc/apt/sources.list.d/llvm.list >/dev/null
sudo apt-get update -qq
sudo apt-get install -y -qq --no-install-recommends clang-21
if [ -n "${GITHUB_ENV:-}" ]; then
  printf 'CC=clang-21\nCXX=clang++-21\n' >> "$GITHUB_ENV"
fi
