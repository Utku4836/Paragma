#!/bin/sh
# Installs pg (Paragma) without Node.js: the program for this computer from
# the latest release, checked against the release's SHA256SUMS, into
# ~/.local/bin. Run it again to update.
#
#   curl -fsSL https://raw.githubusercontent.com/Utku4836/Paragma/main/install.sh | sh
#
# PARAGMA_VERSION=2.0.0 takes that version, PARAGMA_BIN=<folder> another folder.
set -eu

# in a function, so that a download cut short runs nothing
main() {
  repo=https://github.com/Utku4836/Paragma/releases
  bin=${PARAGMA_BIN:-$HOME/.local/bin}

  case $(uname -s) in
    Linux) os=linux ;;
    Darwin) os=darwin ;;
    *) fail "no pg for $(uname -s) here; on Windows use install.ps1 or npm install -g paragma" ;;
  esac
  case $(uname -m) in
    x86_64 | amd64) arch=x64 ;;
    aarch64 | arm64) arch=arm64 ;;
    *) fail "no pg for $(uname -m)" ;;
  esac
  # a terminal run through Rosetta says x86_64 on an Apple chip
  if [ "$os" = darwin ] && [ "$(sysctl -n hw.optional.arm64 2>/dev/null || echo 0)" = 1 ]; then arch=arm64; fi
  name=pg-$os-$arch
  from=$repo/latest/download
  if [ -n "${PARAGMA_VERSION:-}" ]; then from=$repo/download/v${PARAGMA_VERSION#v}; fi

  mkdir -p "$bin"
  tmp=$(mktemp -d "$bin/.paragma.XXXXXX")
  trap 'rm -rf "$tmp"' EXIT
  trap 'exit 1' INT TERM

  echo "paragma: downloading $name (about 120 MB)..."
  get "$from/SHA256SUMS" "$tmp/sums"
  get "$from/$name.gz" "$tmp/pg.gz"
  gzip -dc "$tmp/pg.gz" > "$tmp/pg"
  want=$(awk -v n="$name" '$2 == n || $2 == "*" n { print $1 }' "$tmp/sums")
  if command -v sha256sum >/dev/null 2>&1; then
    got=$(sha256sum "$tmp/pg" | awk '{ print $1 }')
  else
    got=$(shasum -a 256 "$tmp/pg" | awk '{ print $1 }')
  fi
  if [ -z "$want" ] || [ "$want" != "$got" ]; then fail "the download does not match its checksum; nothing was installed"; fi

  chmod 755 "$tmp/pg"
  version=$("$tmp/pg" --version) || fail "pg does not run on this computer; nothing was installed"
  mv -f "$tmp/pg" "$bin/pg"
  echo "paragma: $version is in $bin/pg"

  found=$(command -v pg || true)
  if [ -z "$found" ]; then
    echo "paragma: $bin is not on your PATH yet. Add it, then open a new terminal:"
    case ${SHELL:-} in
      */fish) echo "  fish_add_path $bin" ;;
      */zsh) echo "  echo 'export PATH=\"$bin:\$PATH\"' >> ~/.zshrc" ;;
      *) echo "  echo 'export PATH=\"$bin:\$PATH\"' >> ~/.bashrc" ;;
    esac
  elif [ "$found" != "$bin/pg" ]; then
    echo "paragma: another pg comes first on your PATH: $found (from npm: npm uninstall -g paragma)"
  fi
  echo "Next: pg setup"
}

get() {
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL --retry 3 -o "$2" "$1" || fail "could not download $1"
  elif command -v wget >/dev/null 2>&1; then
    wget -q -O "$2" "$1" || fail "could not download $1"
  else
    fail "curl or wget is needed"
  fi
}

fail() {
  echo "paragma: $1" >&2
  exit 1
}

main
