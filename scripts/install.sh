#!/bin/sh
# Install a jux release binary on Linux or macOS.
#
# Environment variables:
#   JUX_VERSION            Release version or "latest" (default: latest).
#   JUX_INSTALL_DIR        Destination directory (default: $HOME/.local/bin).
#   JUX_DOWNLOAD_BASE_URL  Release base URL
#                          (default: https://github.com/MioYiSama/jux/releases).
#
# Versioned releases are downloaded from <base>/download/v<version>; "latest"
# resolves the archive name from SHA256SUMS.txt under <base>/latest/download.
set -eu

fail() {
  printf 'jux-install: %s\n' "$*" >&2
  exit 1
}

validate_asset_name() {
  candidate="$1"
  case "$candidate" in
    ""|*/*|*\\*|*..*|.*|-*)
      fail "invalid archive name in SHA256SUMS.txt: $candidate"
      ;;
  esac
  case "$candidate" in
    *[!0-9A-Za-z._+-]*)
      fail "invalid archive name in SHA256SUMS.txt: $candidate"
      ;;
  esac
  if [ "${candidate##*/}" != "$candidate" ]; then
    fail "invalid archive name in SHA256SUMS.txt: $candidate"
  fi
  suffix="-${target}.tar.gz"
  case "$candidate" in
    jux-*"$suffix") ;;
    *) fail "invalid archive name in SHA256SUMS.txt: $candidate" ;;
  esac
  asset_version="${candidate#jux-}"
  asset_version="${asset_version%$suffix}"
  case "$asset_version" in
    ""|*..*|[!0-9A-Za-z]*|*[!0-9A-Za-z0-9._+-]*)
      fail "invalid archive name in SHA256SUMS.txt: $candidate"
      ;;
  esac
}

if command -v curl >/dev/null 2>&1; then
  downloader=curl
elif command -v wget >/dev/null 2>&1; then
  downloader=wget
else
  fail "curl or wget is required"
fi

download_file() {
  dl_url="$1"
  dl_dest="$2"
  rm -f "$dl_dest"
  if [ "$downloader" = "curl" ]; then
    # Some curl versions return 0 from `--retry -f` on HTTP 404, so verify
    # that a non-empty file was actually written.
    if ! curl -fsSL --retry 3 --retry-delay 1 -o "$dl_dest" "$dl_url"; then
      rm -f "$dl_dest"
      return 1
    fi
  else
    if ! wget -q -O "$dl_dest" "$dl_url"; then
      rm -f "$dl_dest"
      return 1
    fi
  fi
  if [ ! -s "$dl_dest" ]; then
    rm -f "$dl_dest"
    return 1
  fi
}

os="$(uname -s)"
case "$os" in
  Linux) platform=linux ;;
  Darwin) platform=darwin ;;
  *) fail "unsupported operating system: $os (use install.ps1 on Windows)" ;;
esac

machine="$(uname -m)"
case "$machine" in
  x86_64|amd64) arch=x86_64 ;;
  arm64|aarch64) arch=aarch64 ;;
  *) fail "unsupported architecture: $machine" ;;
esac

case "$platform-$arch" in
  linux-x86_64) target=x86_64-unknown-linux-gnu ;;
  linux-aarch64) target=aarch64-unknown-linux-gnu ;;
  darwin-x86_64) target=x86_64-apple-darwin ;;
  darwin-aarch64) target=aarch64-apple-darwin ;;
  *) fail "unsupported platform: $platform-$arch" ;;
esac

if [ -n "${JUX_INSTALL_DIR:-}" ]; then
  install_dir="$JUX_INSTALL_DIR"
else
  if [ -z "${HOME:-}" ]; then
    fail "HOME is not set; set JUX_INSTALL_DIR to choose an install directory"
  fi
  install_dir="$HOME/.local/bin"
fi

mkdir -p "$install_dir" || fail "cannot create install directory: $install_dir"
stage="$(mktemp -d "$install_dir/.jux-install.XXXXXX")" || fail "cannot create temporary directory in $install_dir"
cleanup() {
  if [ -n "${stage:-}" ] && [ -d "$stage" ]; then
    rm -rf "$stage"
  fi
}
trap cleanup 0
trap 'exit 1' HUP INT TERM

base_url="${JUX_DOWNLOAD_BASE_URL:-https://github.com/MioYiSama/jux/releases}"
while [ "${base_url%/}" != "$base_url" ]; do
  base_url="${base_url%/}"
done

requested_version="${JUX_VERSION:-latest}"
version=""
if [ "$requested_version" = "latest" ]; then
  release_url="$base_url/latest/download"
else
  version="${requested_version#v}"
  case "$version" in
    ""|*..*|.*|-*|[!0-9A-Za-z]*|*[!0-9A-Za-z._+-]*) fail "invalid JUX_VERSION: $requested_version" ;;
  esac
  release_url="$base_url/download/v$version"
  asset="jux-${version}-${target}.tar.gz"
fi

if [ -z "$version" ]; then
  sums_path="$stage/SHA256SUMS.txt"
  if ! download_file "$release_url/SHA256SUMS.txt" "$sums_path"; then
    if [ "$requested_version" = "latest" ]; then
      fail "failed to download $release_url/SHA256SUMS.txt (no stable GitHub release found; set JUX_VERSION to install a pre-release)"
    fi
    fail "failed to download $release_url/SHA256SUMS.txt"
  fi
  asset="$(awk -v target="$target" '
    NF >= 2 {
      name = $2
      sub(/^\*/, "", name)
      if (name ~ ("^jux-.*-" target "\\.tar\\.gz$")) {
        print name
      }
    }
  ' "$sums_path" | tail -n 1)"
  if [ -z "$asset" ]; then
    fail "no jux archive for $target found in SHA256SUMS.txt"
  fi
fi

validate_asset_name "$asset"

archive_path="$stage/$asset"
checksum_path="$stage/${asset}.sha256"
if ! download_file "$release_url/$asset" "$archive_path"; then
  fail "failed to download $release_url/$asset"
fi
if ! download_file "$release_url/${asset}.sha256" "$checksum_path"; then
  fail "failed to download $release_url/${asset}.sha256"
fi

expected="$(awk 'NF { print $1; exit }' "$checksum_path" | tr 'A-F' 'a-f')"
case "$expected" in
  ""|*[!0-9a-f]*) fail "invalid checksum file for $asset" ;;
esac
if [ "${#expected}" -ne 64 ]; then
  fail "invalid checksum file for $asset"
fi

if command -v sha256sum >/dev/null 2>&1; then
  actual="$(sha256sum "$archive_path" | awk '{print $1}')"
elif command -v shasum >/dev/null 2>&1; then
  actual="$(shasum -a 256 "$archive_path" | awk '{print $1}')"
elif command -v openssl >/dev/null 2>&1; then
  actual="$(openssl dgst -sha256 "$archive_path" | awk '{print $NF}')"
else
  fail "sha256sum, shasum, or openssl is required"
fi
actual="$(printf '%s' "$actual" | tr 'A-F' 'a-f')"

if [ "$actual" != "$expected" ]; then
  printf 'jux-install: checksum mismatch for %s\n' "$asset" >&2
  printf '  expected: %s\n  actual:   %s\n' "$expected" "$actual" >&2
  exit 1
fi

extract_dir="$stage/extract"
mkdir -p "$extract_dir"
if ! tar -xzf "$archive_path" -C "$extract_dir"; then
  fail "failed to extract $asset"
fi
if [ ! -f "$extract_dir/jux" ] || [ -L "$extract_dir/jux" ]; then
  fail "archive $asset does not contain a regular jux binary"
fi
chmod 755 "$extract_dir/jux"

if [ -z "$version" ]; then
  version="${asset#jux-}"
  version="${version%-${target}.tar.gz}"
fi
mv -f "$extract_dir/jux" "$install_dir/jux"

printf 'Installed jux %s to %s/jux\n' "$version" "$install_dir"
case ":${PATH:-}:" in
  *":$install_dir:"*)
    printf '%s is already on your PATH.\n' "$install_dir"
    ;;
  *)
    printf 'Add %s to your PATH, for example:\n' "$install_dir"
    printf '  export PATH="%s:$PATH"\n' "$install_dir"
    ;;
esac
printf 'Optional: run "jux jdk setup-proxies" to configure JDK proxy integration.\n'
