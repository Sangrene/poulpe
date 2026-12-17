#!/bin/sh
# Install or update `poulpe` from GitHub Releases (no Rust toolchain required).
#
#   ./install.sh                                # latest release from main, into ~/.local/bin
#   POULPE_VERSION=0.1.0 ./install.sh           # specific version tag (v0.1.0)
#   POULPE_BIN_DIR=/usr/local/bin ./install.sh  # custom install directory
#   POULPE_REPO=owner/poulpe ./install.sh       # custom fork
#
# Uses `curl` for public repos, or falls back to `gh` (required for private repos).
set -eu

REPO="${POULPE_REPO:-Sangrene/poulpe}"
BIN_DIR="${POULPE_BIN_DIR:-$HOME/.local/bin}"

fail() { echo "install.sh: $*" >&2; exit 1; }

case "$(uname -s)-$(uname -m)" in
  Darwin-arm64)          asset=poulpe-darwin-arm64 ;;
  Darwin-x86_64)         asset=poulpe-darwin-x86_64 ;;
  Linux-x86_64)          asset=poulpe-linux-x86_64 ;;
  Linux-aarch64|Linux-arm64) asset=poulpe-linux-arm64 ;;
  *) fail "no prebuilt poulpe for $(uname -s) $(uname -m): build it with \`cargo install --path .\`" ;;
esac

if [ -n "${POULPE_VERSION:-}" ]; then
  tag="v${POULPE_VERSION#v}"
else
  tag="latest"
fi

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

download_with_curl() {
  if [ "$tag" = "latest" ]; then
    base="https://github.com/$REPO/releases/latest/download"
  else
    base="https://github.com/$REPO/releases/download/$tag"
  fi
  curl -fsSL "$base/$asset.tar.gz" -o "$tmp/$asset.tar.gz" &&
  curl -fsSL "$base/$asset.tar.gz.sha256" -o "$tmp/$asset.tar.gz.sha256"
}

download_with_gh() {
  gh release download "$tag" --repo "$REPO" --dir "$tmp" \
    --pattern "$asset.tar.gz" --pattern "$asset.tar.gz.sha256"
}

echo "downloading $asset from $REPO ($tag)"
if command -v curl >/dev/null 2>&1 && download_with_curl 2>/dev/null; then
  :
elif command -v gh >/dev/null 2>&1; then
  gh auth status >/dev/null 2>&1 || fail "gh is not logged in: run \`gh auth login\`"
  download_with_gh
else
  fail "could not download release (if $REPO is private, install gh and run \`gh auth login\`)"
fi

if command -v sha256sum >/dev/null 2>&1; then
  (cd "$tmp" && sha256sum -c "$asset.tar.gz.sha256" >/dev/null) || fail "checksum mismatch for $asset"
elif command -v shasum >/dev/null 2>&1; then
  (cd "$tmp" && shasum -a 256 -c "$asset.tar.gz.sha256" >/dev/null) || fail "checksum mismatch for $asset"
else
  echo "warning: neither sha256sum nor shasum found, skipping checksum verification" >&2
fi

tar -xzf "$tmp/$asset.tar.gz" -C "$tmp"

mkdir -p "$BIN_DIR"
install -m 0755 "$tmp/poulpe" "$BIN_DIR/poulpe"
if [ "$(uname -s)" = Darwin ]; then
  xattr -d com.apple.quarantine "$BIN_DIR/poulpe" 2>/dev/null || true
fi

echo "installed $("$BIN_DIR/poulpe" --version) to $BIN_DIR/poulpe"
case ":$PATH:" in
  *":$BIN_DIR:"*) ;;
  *) echo "note: $BIN_DIR is not on your PATH; add it to your shell profile" ;;
esac
for dep in tmux git; do
  command -v "$dep" >/dev/null 2>&1 || echo "note: poulpe also needs $dep"
done
