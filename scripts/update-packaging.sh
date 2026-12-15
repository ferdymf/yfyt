#!/bin/sh
# Deterministically update Formula/yfyt.rb, packaging/aur/PKGBUILD, and packaging/aur/.SRCINFO
# from a release tag (e.g. v0.5.0 or 0.5.0) and its SHA256SUMS.txt file.
set -eu

if [ "$#" -ne 2 ]; then
  echo "Usage: $0 <version-or-tag> <path/to/SHA256SUMS.txt>" >&2
  exit 1
fi

RAW_VER="$1"
SUMS_FILE="$2"
VER="${RAW_VER#v}"

case "$VER" in
  "" | *[!0-9A-Za-z._-]* | .* | -*)
    echo "Invalid version: $RAW_VER" >&2
    exit 1
    ;;
esac

if ! printf '%s\n' "$VER" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+([.-][0-9A-Za-z.]+)?$'; then
  echo "Version '$VER' does not match SemVer X.Y.Z" >&2
  exit 1
fi

if [ ! -f "$SUMS_FILE" ]; then
  echo "SHA256SUMS file not found: $SUMS_FILE" >&2
  exit 1
fi

extract_sha() {
  target_file="$1"
  hash=$(awk -v f="$target_file" '
    {
      name = $2
      sub(/^\*/, "", name)
      if (name == f) {
        print tolower($1)
        exit
      }
    }
  ' "$SUMS_FILE")
  if ! printf '%s\n' "$hash" | grep -Eq '^[0-9a-f]{64}$'; then
    echo "Missing or invalid SHA-256 for $target_file in $SUMS_FILE" >&2
    exit 1
  fi
  printf '%s' "$hash"
}

SHA_LINUX_ARM64=$(extract_sha "yfyt-v${VER}-linux-arm64.tar.gz")
SHA_LINUX_X86_64=$(extract_sha "yfyt-v${VER}-linux-x86_64.tar.gz")
SHA_MACOS_ARM64=$(extract_sha "yfyt-v${VER}-macos-arm64.tar.gz")
SHA_MACOS_X86_64=$(extract_sha "yfyt-v${VER}-macos-x86_64.tar.gz")

cat > Formula/yfyt.rb <<EOF
class Yfyt < Formula
  desc "Minimalist, fast YouTube TUI & CLI written in Rust"
  homepage "https://github.com/ferdymf/yfyt"
  version "${VER}"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/ferdymf/yfyt/releases/download/v#{version}/yfyt-v#{version}-macos-arm64.tar.gz"
      sha256 "${SHA_MACOS_ARM64}"
    end

    on_intel do
      url "https://github.com/ferdymf/yfyt/releases/download/v#{version}/yfyt-v#{version}-macos-x86_64.tar.gz"
      sha256 "${SHA_MACOS_X86_64}"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/ferdymf/yfyt/releases/download/v#{version}/yfyt-v#{version}-linux-arm64.tar.gz"
      sha256 "${SHA_LINUX_ARM64}"
    end

    on_intel do
      url "https://github.com/ferdymf/yfyt/releases/download/v#{version}/yfyt-v#{version}-linux-x86_64.tar.gz"
      sha256 "${SHA_LINUX_X86_64}"
    end
  end

  depends_on "deno"
  depends_on "ffmpeg"
  depends_on "mpv"
  depends_on "yt-dlp"

  def install
    bin.install "yfyt"
    doc.install "README.md", "CHANGELOG.md"
  end

  test do
    assert_match "yfyt #{version}", shell_output("#{bin}/yfyt --version")
  end
end
EOF

cat > packaging/aur/PKGBUILD <<EOF
# Maintainer: ferdymf <https://github.com/ferdymf>
pkgname=yfyt-bin
pkgver=${VER}
pkgrel=1
pkgdesc="Minimalist, fast YouTube TUI & CLI written in Rust"
arch=('x86_64' 'aarch64')
url="https://github.com/ferdymf/yfyt"
license=('MIT')
depends=('glibc' 'gcc-libs' 'yt-dlp' 'mpv')
optdepends=(
  'deno: JavaScript runtime for full yt-dlp YouTube formats (recommended)'
  'ffmpeg: video+audio merging (Ctrl+D) and audio conversion (Ctrl+A)'
  'wl-clipboard: Wayland clipboard support (Ctrl+Y)'
  'xclip: X11 clipboard support (Ctrl+Y)'
)
provides=('yfyt')
conflicts=('yfyt')
options=('!strip')

source_x86_64=("\${pkgname}-\${pkgver}-x86_64.tar.gz::\${url}/releases/download/v\${pkgver}/yfyt-v\${pkgver}-linux-x86_64.tar.gz")
source_aarch64=("\${pkgname}-\${pkgver}-aarch64.tar.gz::\${url}/releases/download/v\${pkgver}/yfyt-v\${pkgver}-linux-arm64.tar.gz")

sha256sums_x86_64=('${SHA_LINUX_X86_64}')
sha256sums_aarch64=('${SHA_LINUX_ARM64}')

package() {
  local _arch_dir
  case "\$CARCH" in
    x86_64)  _arch_dir="linux-x86_64" ;;
    aarch64) _arch_dir="linux-arm64" ;;
    *)       return 1 ;;
  esac

  cd "\${srcdir}/yfyt-v\${pkgver}-\${_arch_dir}"
  install -Dm755 yfyt "\${pkgdir}/usr/bin/yfyt"
  install -Dm644 LICENSE "\${pkgdir}/usr/share/licenses/\${pkgname}/LICENSE"
  install -Dm644 README.md "\${pkgdir}/usr/share/doc/\${pkgname}/README.md"
  install -Dm644 CHANGELOG.md "\${pkgdir}/usr/share/doc/\${pkgname}/CHANGELOG.md"
}
EOF

tab=$(printf '\t')
cat > packaging/aur/.SRCINFO <<EOF
pkgbase = yfyt-bin
${tab}pkgdesc = Minimalist, fast YouTube TUI & CLI written in Rust
${tab}pkgver = ${VER}
${tab}pkgrel = 1
${tab}url = https://github.com/ferdymf/yfyt
${tab}arch = x86_64
${tab}arch = aarch64
${tab}license = MIT
${tab}depends = glibc
${tab}depends = gcc-libs
${tab}depends = yt-dlp
${tab}depends = mpv
${tab}optdepends = deno: JavaScript runtime for full yt-dlp YouTube formats (recommended)
${tab}optdepends = ffmpeg: video+audio merging (Ctrl+D) and audio conversion (Ctrl+A)
${tab}optdepends = wl-clipboard: Wayland clipboard support (Ctrl+Y)
${tab}optdepends = xclip: X11 clipboard support (Ctrl+Y)
${tab}provides = yfyt
${tab}conflicts = yfyt
${tab}options = !strip
${tab}source_x86_64 = yfyt-bin-${VER}-x86_64.tar.gz::https://github.com/ferdymf/yfyt/releases/download/v${VER}/yfyt-v${VER}-linux-x86_64.tar.gz
${tab}sha256sums_x86_64 = ${SHA_LINUX_X86_64}
${tab}source_aarch64 = yfyt-bin-${VER}-aarch64.tar.gz::https://github.com/ferdymf/yfyt/releases/download/v${VER}/yfyt-v${VER}-linux-arm64.tar.gz
${tab}sha256sums_aarch64 = ${SHA_LINUX_ARM64}

pkgname = yfyt-bin
EOF

if command -v bash >/dev/null 2>&1; then
  bash -n packaging/aur/PKGBUILD
fi
if command -v ruby >/dev/null 2>&1; then
  ruby -c Formula/yfyt.rb >/dev/null
fi
