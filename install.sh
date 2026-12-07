#!/bin/sh
# Install the latest alt release into $ALT_INSTALL_DIR (default ~/.local/bin).
set -eu
repo=ostracn/alt
os=$(uname -s)
arch=$(uname -m)
case "$os-$arch" in
  Linux-x86_64) target=x86_64-unknown-linux-musl; ext=tar.gz ;;
  Darwin-x86_64) target=x86_64-apple-darwin; ext=tar.gz ;;
  Darwin-arm64|Darwin-aarch64) target=aarch64-apple-darwin; ext=tar.gz ;;
  MINGW*-x86_64|MSYS*-x86_64|CYGWIN*-x86_64) target=x86_64-pc-windows-msvc; ext=zip ;;
  *) echo "alt: no prebuilt binary for $os $arch; use: cargo install --git https://github.com/$repo --locked" >&2; exit 1 ;;
esac
dir=${ALT_INSTALL_DIR:-$HOME/.local/bin}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
url="https://github.com/$repo/releases/latest/download/alt-$target.$ext"
echo "downloading $url"
curl -fsSL "$url" -o "$tmp/alt.$ext"
if [ "$ext" = zip ]; then unzip -q "$tmp/alt.$ext" -d "$tmp"; bin=alt.exe; else tar xzf "$tmp/alt.$ext" -C "$tmp"; bin=alt; fi
mkdir -p "$dir"
cp "$tmp/alt-$target/$bin" "$dir/$bin"
chmod +x "$dir/$bin"
echo "installed $dir/$bin"
case ":$PATH:" in *":$dir:"*) ;; *) echo "add $dir to your PATH" ;; esac
echo "next: alt init -g   (every Claude profile: alt init -g --all)"
