#!/bin/sh
# Installs loft on a Mac or a Linux computer, for this person only and without an administrator:
#   curl -fsSL https://github.com/nquandt/loft/releases/latest/download/install.sh | sh
# Once is enough: loft then updates itself. Messages and keys are elsewhere and stay.
set -eu

main() {
  from=${LOFT_FROM:-https://github.com/nquandt/loft/releases/latest/download}
  case "$(uname -s)-$(uname -m)" in
    Darwin-arm64) target=mac-arm64 ;;
    Linux-x86_64) target=linux-x64 ;;
    *) stop "There is no loft for this kind of computer yet ($(uname -s), $(uname -m))." ;;
  esac
  if [ "$target" = mac-arm64 ]; then
    folder=$HOME/Applications thing=loft.app
  else
    folder=$HOME/.local/lib/loft thing=loft
  fi
  mkdir -p "$folder"
  # In the same place, so that the last step is one move.
  fresh=$(mktemp -d "$folder/.loft-install.XXXXXX")
  trap 'rm -rf "$fresh"' EXIT
  echo "Getting loft…"
  curl -fsSL "$from/loft-$target.tar.gz" -o "$fresh/loft.tar.gz" || stop "The download did not work."
  tar -xzf "$fresh/loft.tar.gz" -C "$fresh"
  [ -e "$fresh/$thing" ] || stop "The download is damaged."
  if [ "$target" = linux-x64 ] && ! "$fresh/loft" --version >/dev/null 2>&1; then
    missing=$(ldd "$fresh/loft" 2>/dev/null | sed -n 's/^[[:space:]]*\(.*\) => not found.*/\1/p' | tr '\n' ' ')
    case "$missing" in
      "") stop "loft does not start on this system. It may be too old." ;;
      *) stop "This system lacks something that loft needs: $missing
On Ubuntu or Debian this helps: sudo apt install libxkbcommon-x11-0 libxcb1 libx11-xcb1 libwayland-client0 libfontconfig1 libvulkan1
Then run this again." ;;
    esac
  fi
  if [ -e "$folder/$thing" ]; then mv "$folder/$thing" "$fresh/old"; fi
  mv "$fresh/$thing" "$folder/$thing"

  if [ "$target" = mac-arm64 ]; then
    echo "loft is in the Applications folder of your home folder. If it was open, quit it and open it again."
    [ -n "${LOFT_QUIET:-}" ] || open "$folder/loft.app"
  else
    applications=$HOME/.local/share/applications
    mkdir -p "$HOME/.local/bin" "$applications"
    ln -sf "$folder/loft" "$HOME/.local/bin/loft"
    printf '[Desktop Entry]\nType=Application\nName=loft\nComment=Chat with your friends\nExec="%s"\nCategories=Network;Chat;\n' \
      "$folder/loft" > "$applications/loft.desktop"
    echo "loft is in your list of programs. If it was open, quit it and open it again."
  fi
}

stop() {
  echo "$1" >&2
  exit 1
}

# At the end, so that half a download does nothing.
main
