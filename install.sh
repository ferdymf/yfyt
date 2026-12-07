#!/bin/sh
# yfyt universal installer for Linux & macOS
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/ferdymf/yfyt/main/install.sh | sh
#   curl -fsSL https://raw.githubusercontent.com/ferdymf/yfyt/main/install.sh | sh -s -- --version v0.4.1
#   curl -fsSL https://raw.githubusercontent.com/ferdymf/yfyt/main/install.sh | sh -s -- --dir /usr/local/bin
#   curl -fsSL https://raw.githubusercontent.com/ferdymf/yfyt/main/install.sh | sh -s -- --uninstall

set -eu

REPO="ferdymf/yfyt"
BIN_NAME="yfyt"
INSTALL_DIR="${YFYT_INSTALL_DIR:-$HOME/.local/bin}"
VERSION="${YFYT_VERSION:-}"
UNINSTALL=0
TMP_DIR=""
STAGED=""

cleanup() {
    if [ -n "$TMP_DIR" ] && [ -d "$TMP_DIR" ]; then
        rm -rf "$TMP_DIR"
    fi
    if [ -n "$STAGED" ] && [ -e "$STAGED" ]; then
        rm -f "$STAGED"
    fi
}
trap cleanup EXIT INT TERM

# Enable ANSI colors only when stdout is a TTY and NO_COLOR is unset
if [ -t 1 ] && [ -z "${NO_COLOR:-}" ]; then
    C_BOLD="$(printf '\033[1;97m')"
    C_DIM="$(printf '\033[90m')"
    C_GREEN="$(printf '\033[1;32m')"
    C_YELLOW="$(printf '\033[1;33m')"
    C_RED="$(printf '\033[1;31m')"
    C_RESET="$(printf '\033[0m')"
else
    C_BOLD=""
    C_DIM=""
    C_GREEN=""
    C_YELLOW=""
    C_RED=""
    C_RESET=""
fi

info() { printf '  %s›%s  %s\n' "$C_DIM" "$C_RESET" "$1"; }
ok()   { printf '  %s✓%s  %s\n' "$C_GREEN" "$C_RESET" "$1"; }
warn() { printf '  %s⚠%s  %s\n' "$C_YELLOW" "$C_RESET" "$1"; }
err()  { printf '  %s✗%s  %s\n' "$C_RED" "$C_RESET" "$1" >&2; exit 1; }

usage() {
    cat <<EOF

  ${C_BOLD}yfyt installer${C_RESET} — Linux & macOS (x86_64 / arm64)

  Usage:
    install.sh [options]

  Options:
    -v, --version <tag>   Install a specific release tag (e.g. v0.4.1)
    -d, --dir <path>      Install directory (default: ~/.local/bin)
        --uninstall       Remove installed yfyt binary from install directory
    -h, --help            Show this help

  Environment:
    YFYT_VERSION          Same as --version
    YFYT_INSTALL_DIR      Same as --dir

EOF
}

has_cmd() {
    command -v "$1" >/dev/null 2>&1
}

download_file() {
    url="$1"
    dest="$2"
    if has_cmd curl; then
        curl -fsSL --retry 3 --retry-delay 1 -o "$dest" "$url"
    elif has_cmd wget; then
        wget -q --tries=3 -O "$dest" "$url"
    else
        err "Neither curl nor wget was found. Please install curl or wget and retry."
    fi
}

resolve_latest_tag() {
    latest_url="https://github.com/${REPO}/releases/latest"
    tag=""

    if has_cmd curl; then
        # Follow redirect without hitting GitHub's unauthenticated JSON API rate limit
        eff_url="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "$latest_url" 2>/dev/null || true)"
        case "$eff_url" in
            */releases/tag/*)
                tag="${eff_url##*/releases/tag/}"
                tag="${tag%%\?*}"
                tag="${tag%%#*}"
                ;;
        esac
    fi

    if [ -z "$tag" ]; then
        api_url="https://api.github.com/repos/${REPO}/releases/latest"
        if has_cmd curl; then
            api_json="$(curl -fsSL "$api_url" 2>/dev/null || true)"
        elif has_cmd wget; then
            api_json="$(wget -qO- "$api_url" 2>/dev/null || true)"
        else
            api_json=""
        fi
        tag="$(printf '%s' "$api_json" | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"
    fi

    if [ -z "$tag" ]; then
        err "Could not determine the latest yfyt release. Check your internet connection or pass --version v0.4.1."
    fi
    printf '%s' "$tag"
}

detect_platform() {
    raw_os="$(uname -s 2>/dev/null || true)"
    case "$raw_os" in
        Linux)  OS="linux" ;;
        Darwin) OS="macos" ;;
        *)
            err "Unsupported OS: ${raw_os:-unknown}. Prebuilt binaries support Linux and macOS (try 'cargo install --git https://github.com/${REPO}.git')."
            ;;
    esac

    raw_arch="$(uname -m 2>/dev/null || true)"
    case "$raw_arch" in
        x86_64 | amd64)
            ARCH="x86_64"
            # On Apple Silicon running under Rosetta 2, prefer native arm64 binary
            if [ "$OS" = "macos" ] && has_cmd sysctl; then
                if [ "$(sysctl -n hw.optional.arm64 2>/dev/null || echo 0)" = "1" ]; then
                    ARCH="arm64"
                fi
            fi
            ;;
        aarch64 | arm64)
            ARCH="arm64"
            ;;
        *)
            err "Unsupported architecture: ${raw_arch:-unknown}. Prebuilt binaries support x86_64 and arm64."
            ;;
    esac

    if [ "$OS" = "linux" ] && has_cmd ldd; then
        if ldd --version 2>&1 | grep -qi 'musl'; then
            warn "Detected musl libc (e.g. Alpine). Prebuilt Linux binaries target glibc."
            warn "If yfyt fails to start, build from source: cargo install --git https://github.com/${REPO}.git"
        fi
    fi

    ASSET="${OS}-${ARCH}"
}

compute_sha256() {
    file="$1"
    if has_cmd sha256sum; then
        sha256sum "$file" | awk '{print $1}'
    elif has_cmd shasum; then
        shasum -a 256 "$file" | awk '{print $1}'
    elif has_cmd openssl; then
        openssl dgst -sha256 "$file" | awk '{print $NF}'
    else
        return 1
    fi
}

verify_checksum() {
    archive_file="$1"
    archive_name="$2"
    sums_file="$3"

    expected="$(awk -v name="$archive_name" '{ f=$2; sub(/^\*/, "", f); if (f == name) { print $1; exit } }' "$sums_file" | tr '[:upper:]' '[:lower:]')"
    if [ -z "$expected" ]; then
        err "Checksum entry for ${archive_name} not found in SHA256SUMS.txt."
    fi

    actual="$(compute_sha256 "$archive_file" | tr '[:upper:]' '[:lower:]')" || err "No SHA-256 tool found (sha256sum, shasum, or openssl required)."
    if [ -z "$actual" ] || [ "$actual" != "$expected" ]; then
        err "SHA-256 checksum mismatch for ${archive_name}! Expected ${expected}, got ${actual}."
    fi
    ok "Verified SHA-256 checksum"
}

validate_tag() {
    tag_val="$1"
    case "$tag_val" in
        "" | .* | -* | */* | *..* | *[!A-Za-z0-9._+-]*)
            err "Invalid release tag '${tag_val}' (expected format like v0.4.1)."
            ;;
    esac
}

check_path_hint() {
    case ":${PATH:-}:" in
        *":${INSTALL_DIR}:"*) return 0 ;;
    esac

    printf '\n'
    warn "${INSTALL_DIR} is not currently in your PATH."
    shell_name="$(basename "${SHELL:-sh}")"
    case "$shell_name" in
        zsh)
            info "Add to ~/.zshrc:   export PATH=\"${INSTALL_DIR}:\$PATH\""
            ;;
        bash)
            info "Add to ~/.bashrc:  export PATH=\"${INSTALL_DIR}:\$PATH\""
            ;;
        fish)
            info "Run in fish:       fish_add_path ${INSTALL_DIR}"
            ;;
        *)
            info "Add to your shell profile: export PATH=\"${INSTALL_DIR}:\$PATH\""
            ;;
    esac
}

check_runtime_deps() {
    missing_req=""
    for dep in yt-dlp mpv; do
        if ! has_cmd "$dep"; then
            missing_req="${missing_req:+${missing_req}, }${dep}"
        fi
    done

    missing_opt=""
    if ! has_cmd deno && ! has_cmd node && ! has_cmd qjs && ! has_cmd bun; then
        missing_opt="deno"
    fi
    if ! has_cmd ffmpeg; then
        missing_opt="${missing_opt:+${missing_opt}, }ffmpeg"
    fi

    if [ -n "$missing_req" ] || [ -n "$missing_opt" ]; then
        printf '\n'
    fi
    if [ -n "$missing_req" ]; then
        warn "Missing required dependencies: ${missing_req}"
    fi
    if [ -n "$missing_opt" ]; then
        info "Recommended optional tools: ${missing_opt}"
    fi
    if [ -n "$missing_req" ] || [ -n "$missing_opt" ]; then
        if [ "$OS" = "macos" ]; then
            info "Install with Homebrew: brew install yt-dlp mpv ffmpeg deno"
        elif has_cmd pacman; then
            info "Install on Arch:       sudo pacman -S yt-dlp mpv ffmpeg deno wl-clipboard"
        elif has_cmd dnf; then
            info "Install on Fedora:     sudo dnf install yt-dlp mpv ffmpeg wl-clipboard"
        elif has_cmd apt-get; then
            info "Install on Debian/Ubuntu: sudo apt install mpv ffmpeg wl-clipboard (plus latest yt-dlp)"
        fi
    fi
}

do_uninstall() {
    target="${INSTALL_DIR}/${BIN_NAME}"
    printf '\n'
    if [ ! -e "$target" ] && [ ! -L "$target" ]; then
        info "No ${BIN_NAME} binary found at ${target}"
        exit 0
    fi
    if [ ! -w "$INSTALL_DIR" ]; then
        err "Cannot remove ${target} (permission denied). Re-run with sudo or specify --dir."
    fi
    rm -f "$target"
    ok "Removed ${target}"
    info "Config and history files (if any) were preserved."
    printf '\n'
}

parse_args() {
    while [ "$#" -gt 0 ]; do
        case "$1" in
            -v | --version)
                [ "$#" -ge 2 ] || err "$1 requires a release tag (e.g. v0.4.1)"
                VERSION="$2"
                shift 2
                ;;
            --version=*)
                VERSION="${1#--version=}"
                [ -n "$VERSION" ] || err "--version requires a release tag (e.g. v0.4.1)"
                shift
                ;;
            -d | --dir)
                [ "$#" -ge 2 ] || err "$1 requires a directory path"
                INSTALL_DIR="$2"
                shift 2
                ;;
            --dir=*)
                INSTALL_DIR="${1#--dir=}"
                [ -n "$INSTALL_DIR" ] || err "--dir requires a directory path"
                shift
                ;;
            --uninstall)
                UNINSTALL=1
                shift
                ;;
            -h | --help)
                usage
                exit 0
                ;;
            *)
                err "Unknown option: $1 (run with --help for usage)"
                ;;
        esac
    done
}

main() {
    parse_args "$@"

    # Expand leading ~/ and normalize trailing slashes (except root "/")
    case "$INSTALL_DIR" in
        \~)   INSTALL_DIR="$HOME" ;;
        \~/*) INSTALL_DIR="${HOME}/${INSTALL_DIR#\~/}" ;;
    esac
    while [ "$INSTALL_DIR" != "/" ] && [ "${INSTALL_DIR%/}" != "$INSTALL_DIR" ]; do
        INSTALL_DIR="${INSTALL_DIR%/}"
    done

    if [ "$UNINSTALL" -eq 1 ]; then
        do_uninstall
        return
    fi

    has_cmd tar || err "tar is required to extract release archives."

    printf '\n'
    printf '  %s▶  Installing %s%s\n\n' "$C_BOLD" "$BIN_NAME" "$C_RESET"

    detect_platform

    if [ -z "$VERSION" ]; then
        info "Checking latest release..."
        TAG="$(resolve_latest_tag)"
    else
        case "$VERSION" in
            v*) TAG="$VERSION" ;;
            *)  TAG="v${VERSION}" ;;
        esac
    fi
    validate_tag "$TAG"

    PKG="${BIN_NAME}-${TAG}-${ASSET}"
    ARCHIVE="${PKG}.tar.gz"
    BASE_URL="https://github.com/${REPO}/releases/download/${TAG}"

    info "Target: ${ASSET} (${TAG})"

    tmp_base="${TMPDIR:-/tmp}"
    tmp_base="${tmp_base%/}"
    TMP_DIR="$(mktemp -d "${tmp_base}/yfyt-install.XXXXXX")"

    info "Downloading ${ARCHIVE}..."
    download_file "${BASE_URL}/${ARCHIVE}" "${TMP_DIR}/${ARCHIVE}" \
        || err "Failed to download ${BASE_URL}/${ARCHIVE}. Verify that release ${TAG} exists."

    download_file "${BASE_URL}/SHA256SUMS.txt" "${TMP_DIR}/SHA256SUMS.txt" \
        || err "Failed to download SHA256SUMS.txt for ${TAG}."

    verify_checksum "${TMP_DIR}/${ARCHIVE}" "$ARCHIVE" "${TMP_DIR}/SHA256SUMS.txt"

    tar -xzf "${TMP_DIR}/${ARCHIVE}" -C "$TMP_DIR"
    SRC_BIN="${TMP_DIR}/${PKG}/${BIN_NAME}"
    [ -f "$SRC_BIN" ] || err "Expected binary not found in archive: ${PKG}/${BIN_NAME}"

    if [ ! -d "$INSTALL_DIR" ]; then
        mkdir -p "$INSTALL_DIR" 2>/dev/null \
            || err "Cannot create ${INSTALL_DIR} (permission denied). Re-run with sudo or use --dir ~/.local/bin."
    fi
    if [ ! -w "$INSTALL_DIR" ]; then
        err "Cannot write to ${INSTALL_DIR} (permission denied). Re-run with sudo or use --dir ~/.local/bin."
    fi

    # Atomic replace via mktemp (O_CREAT|O_EXCL, immune to symlink clobber and ETXTBSY)
    STAGED="$(mktemp "${INSTALL_DIR}/.${BIN_NAME}.tmp.XXXXXX")" \
        || err "Cannot create temporary file in ${INSTALL_DIR} (permission denied)."
    cp "$SRC_BIN" "$STAGED"
    chmod 0755 "$STAGED"
    mv -f "$STAGED" "${INSTALL_DIR}/${BIN_NAME}"
    STAGED=""

    INSTALLED_VER="$("${INSTALL_DIR}/${BIN_NAME}" --version 2>/dev/null || echo "${BIN_NAME} ${TAG}")"
    ok "Installed ${INSTALLED_VER} → ${INSTALL_DIR}/${BIN_NAME}"

    check_path_hint
    check_runtime_deps

    printf '\n'
    info "Run '${BIN_NAME}' to start, or '${BIN_NAME} --init-config' to create a config.toml."
    printf '\n'
}

main "$@"
