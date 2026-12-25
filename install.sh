#!/bin/sh
set -eu

REPO="${HIBANA_REPO:-mikan-919/hibana}"
BRANCH="main"
BIN_NAME="hibana"
INSTALL_DIR="${HIBANA_INSTALL_DIR:-$HOME/.local/bin}"
VERSION="${HIBANA_VERSION:-}"
FROM_SOURCE=0

usage() {
  cat <<'EOF'
Install hibana (zero-dependency pure-Rust statically typed language & 4-target compiler).

Usage:
  install.sh [OPTIONS]

Options:
  --dir <DIR>         Install directory (default: ~/.local/bin, env: HIBANA_INSTALL_DIR)
  --version <TAG>     Release tag to install, e.g. v0.4.1 (default: latest, env: HIBANA_VERSION)
  --from-source       Skip GitHub Releases and build from source
  -h, --help          Show this help
EOF
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --dir)
      if [ "$#" -lt 2 ]; then
        echo "error: --dir requires a value" >&2
        exit 2
      fi
      INSTALL_DIR="$2"
      shift 2
      ;;
    --version)
      if [ "$#" -lt 2 ]; then
        echo "error: --version requires a value" >&2
        exit 2
      fi
      VERSION="$2"
      shift 2
      ;;
    --from-source)
      FROM_SOURCE=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "error: unknown option: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

need_cmd() {
  command -v "$1" >/dev/null 2>&1
}

detect_target() {
  os="$(uname -s)"
  arch="$(uname -m)"
  case "$os" in
    Linux)  os_part="unknown-linux-gnu" ;;
    Darwin) os_part="apple-darwin" ;;
    *)      return 1 ;;
  esac
  case "$arch" in
    x86_64|amd64)  arch_part="x86_64" ;;
    aarch64|arm64) arch_part="aarch64" ;;
    *)             return 1 ;;
  esac
  echo "${arch_part}-${os_part}"
}

compute_sha256() {
  file="$1"
  if need_cmd sha256sum; then
    sha256sum "$file" | awk '{ print $1 }'
  elif need_cmd shasum; then
    shasum -a 256 "$file" | awk '{ print $1 }'
  elif need_cmd openssl; then
    openssl dgst -sha256 "$file" | awk '{ print $NF }'
  else
    echo "error: sha256sum, shasum, or openssl is required to verify download integrity" >&2
    return 1
  fi
}

normalize_version() {
  v="$1"
  case "$v" in
    ""|latest) echo "" ;;
    v*)        echo "$v" ;;
    *)         echo "v$v" ;;
  esac
}

VERSION="$(normalize_version "$VERSION")"

TMP_DIR="$(mktemp -d)"
cleanup() {
  rm -rf "$TMP_DIR"
}
trap cleanup EXIT INT TERM

mkdir -p "$INSTALL_DIR"
DEST="$INSTALL_DIR/$BIN_NAME"
STAGE_DEST="$INSTALL_DIR/.${BIN_NAME}.tmp.$$"

install_binary() {
  src_bin="$1"
  cp "$src_bin" "$STAGE_DEST"
  chmod 755 "$STAGE_DEST"
  mv -f "$STAGE_DEST" "$DEST"
}

installed=0

# 1. Try prebuilt release tarball + SHA-256 checksum verification
if [ "$FROM_SOURCE" -eq 0 ] && need_cmd curl && need_cmd tar; then
  if target="$(detect_target 2>/dev/null)"; then
    archive="${BIN_NAME}-${target}.tar.gz"
    if [ -n "$VERSION" ]; then
      base_url="https://github.com/${REPO}/releases/download/${VERSION}"
    else
      base_url="https://github.com/${REPO}/releases/latest/download"
    fi
    archive_path="$TMP_DIR/$archive"
    sums_path="$TMP_DIR/SHA256SUMS.txt"

    if curl -fsSL "${base_url}/${archive}" -o "$archive_path" 2>/dev/null \
      && curl -fsSL "${base_url}/SHA256SUMS.txt" -o "$sums_path" 2>/dev/null; then
      expected_sha="$(awk -v f="$archive" '$2 == f || $2 == "*" f { print $1; exit }' "$sums_path")"
      if [ -z "$expected_sha" ]; then
        echo "error: checksum entry for ${archive} not found in SHA256SUMS.txt" >&2
        exit 1
      fi
      actual_sha="$(compute_sha256 "$archive_path")"
      if [ "$actual_sha" != "$expected_sha" ]; then
        echo "error: SHA-256 checksum mismatch for ${archive}" >&2
        echo "  expected: $expected_sha" >&2
        echo "  actual:   $actual_sha" >&2
        exit 1
      fi
      tar -xzf "$archive_path" -C "$TMP_DIR"
      if [ ! -f "$TMP_DIR/$BIN_NAME" ]; then
        echo "error: ${BIN_NAME} binary missing inside ${archive}" >&2
        exit 1
      fi
      install_binary "$TMP_DIR/$BIN_NAME"
      installed=1
      echo "Verified SHA-256 (${actual_sha}) and installed prebuilt ${BIN_NAME} to $DEST"
    elif [ -n "$VERSION" ]; then
      echo "error: failed to download release ${VERSION} (${archive} / SHA256SUMS.txt) from ${base_url}" >&2
      exit 1
    fi
  elif [ -n "$VERSION" ]; then
    echo "error: unsupported OS/architecture ($(uname -s) $(uname -m)) for prebuilt release ${VERSION}" >&2
    exit 1
  fi
fi

# 2. Build from source (Cargo preferred, Nix fallback)
if [ "$installed" -eq 0 ]; then
  ref="$BRANCH"
  if [ -n "$VERSION" ]; then
    ref="$VERSION"
  fi
  if need_cmd cargo; then
    echo "Building $BIN_NAME from source with cargo..."
    src_dir="$TMP_DIR/src"
    if need_cmd git; then
      git clone --depth 1 --branch "$ref" "https://github.com/${REPO}.git" "$src_dir"
    elif need_cmd curl && need_cmd tar; then
      mkdir -p "$src_dir"
      curl -fsSL "https://github.com/${REPO}/archive/${ref}.tar.gz" \
        | tar -xz -C "$src_dir" --strip-components=1
    else
      echo "error: git or curl+tar is required to fetch source" >&2
      exit 1
    fi

    cargo build --release --locked -p "$BIN_NAME" --manifest-path "$src_dir/Cargo.toml"
    install_binary "$src_dir/target/release/$BIN_NAME"
    installed=1
    echo "Installed $BIN_NAME to $DEST"
  elif need_cmd nix; then
    echo "Building $BIN_NAME from source with nix..."
    out_path="$(nix build "github:${REPO}/${ref}" --no-link --print-out-paths)"
    install_binary "$out_path/bin/$BIN_NAME"
    installed=1
    echo "Installed $BIN_NAME to $DEST"
  else
    echo "error: failed to download prebuilt release and neither cargo nor nix was found in PATH." >&2
    echo "Install Rust (https://rustup.rs) or Nix, then re-run this installer." >&2
    exit 1
  fi
fi

case ":${PATH:-}:" in
  *":$INSTALL_DIR:"*) ;;
  *)
    echo ""
    echo "Add $INSTALL_DIR to your PATH if needed:"
    echo "  export PATH=\"$INSTALL_DIR:\$PATH\""
    ;;
esac

echo ""
echo "Done! Run:"
echo "  $BIN_NAME --version"
echo "  $BIN_NAME instruction"
