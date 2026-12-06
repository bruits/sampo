#!/usr/bin/env bash
# Place the CI-built Sampo binaries into the per-platform npm carrier packages,
# which commit none, so that Sampo publishes each carrier with its binary.
#
# Usage: assemble-npm-binaries.sh <artifacts-dir>
#   artifacts-dir: directory containing sampo-<rust-target>.tar.gz tarballs
#
# Requires: node in PATH, tar.

set -euo pipefail

if [ $# -ne 1 ]; then
  echo "usage: $0 <artifacts-dir>" >&2
  exit 2
fi

artifacts_dir="$1"
script_dir="$(cd "$(dirname "$0")" && pwd)"
repo_root="$(cd "$script_dir/.." && pwd)"
version="$(node -p "require('$repo_root/packages/sampo/package.json').version")"

mappings=(
  "x86_64-unknown-linux-gnu:sampo-linux-x64"
  "aarch64-unknown-linux-gnu:sampo-linux-arm64"
  "x86_64-apple-darwin:sampo-darwin-x64"
  "aarch64-apple-darwin:sampo-darwin-arm64"
  "x86_64-pc-windows-msvc:sampo-win32-x64"
)

# `bin/sampo.js` refuses to run against a carrier at another version, and Sampo
# only checks the carriers against `cargo/sampo`, so check them against the shim.
for entry in "${mappings[@]}"; do
  IFS=":" read -r _ dir <<<"$entry"
  carrier_version="$(node -p "require('$repo_root/packages/$dir/package.json').version")"
  if [ "$carrier_version" != "$version" ]; then
    echo "error: packages/$dir is at $carrier_version but the shim is at $version" >&2
    exit 1
  fi
done

for entry in "${mappings[@]}"; do
  IFS=":" read -r target dir <<<"$entry"
  pkg_dir="$repo_root/packages/$dir"
  binary_path="$(node -p "require('$pkg_dir/package.json').bin.sampo")"
  archive="${artifacts_dir}/sampo-${target}.tar.gz"

  if [ ! -f "$archive" ]; then
    echo "missing artifact: $archive" >&2
    exit 1
  fi

  mkdir -p "${pkg_dir}/bin"
  tar -xzf "$archive" -C "${pkg_dir}/bin" "${binary_path#bin/}"

  if [ ! -s "${pkg_dir}/${binary_path}" ]; then
    echo "extraction did not produce ${pkg_dir}/${binary_path}" >&2
    exit 1
  fi
  chmod +x "${pkg_dir}/${binary_path}"

  echo "placed ${binary_path} in packages/${dir} (${target})"
done
