#!/usr/bin/env bash
set -euo pipefail

# Keep the portable Node distribution and any missing Rune CLI local to this
# checkout. The Rust toolchain is selected by rust-toolchain.toml.
mode="${1:-}"
case "$mode" in
  dev|smoke|build) ;;
  *) echo "Usage: $0 dev|smoke|build" >&2; exit 2 ;;
esac
cd "$(dirname "$0")/.."
if [[ "$(uname -s)" != Darwin ]] || ! xcode-select -p >/dev/null 2>&1; then
  echo "Install the macOS developer tools with xcode-select --install." >&2
  exit 1
fi
if ! command -v rustup >/dev/null || ! command -v cargo >/dev/null; then
  echo "Install Rust with rustup and add Cargo to PATH first." >&2
  exit 1
fi

if [[ "$mode" == dev ]]; then
  exec cargo run --locked --bin a0-launcher
fi

tools_dir="$PWD/target/bootstrap"
mkdir -p "$tools_dir"
case "$(uname -m)" in
  arm64) arch=arm64; checksum=a729e07b7a04780eaf657544ab0a6d6c25a64a06f835cbc4caf50d9fe4126e14 ;;
  x86_64) arch=x64; checksum=584e8ea7a28ae61bd74d550c23883026b6febf7c0def35588a0ff62128875272 ;;
  *) echo "Unsupported macOS architecture." >&2; exit 1 ;;
esac
version=v24.24.0
dist="node-$version-darwin-$arch"
export PATH="$tools_dir/$dist/bin:$tools_dir/bin:$PATH"

check_node_distribution() {
  node -e '
    if (process.arch !== process.argv[1]) throw new Error("Expected Node.js for " + process.argv[1]);
    if (Number(process.versions.node.split(".")[0]) < 24) throw new Error("Node.js 24+ is required for build scripts.");
  ' "$arch" && npm --version >/dev/null
}

if ! check_node_distribution >/dev/null 2>&1; then
  (
    cd "$tools_dir"
    curl --fail --silent --show-error --location --retry 3 \
      "https://nodejs.org/dist/$version/$dist.tar.gz" -o "$dist.tar.gz"
    printf '%s  %s\n' "$checksum" "$dist.tar.gz" | shasum -a 256 -c -
    tar -xzf "$dist.tar.gz"
    rm -f "$dist.tar.gz"
  )
  hash -r
  check_node_distribution
fi

case "$mode" in
  smoke) npm run test:smoke ;;
  build)
    revision="$(node -p "require('./.rune-pin.json').rev")"
    if [[ "$(rune --version 2>/dev/null || true)" != *"${revision:0:12}"* ]]; then
      cargo install --root "$tools_dir" --locked --git https://github.com/anomalyco/rune --rev "$revision" rune-cli
      hash -r
    fi
    SKIP_SIGNING=1 npm run desktop:dist:mac
    ;;
esac
