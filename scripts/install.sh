#!/bin/sh
# scripts/install.sh — install `ling` from a lingrep release.
#
#   curl --proto '=https' --proto-redir '=https' --tlsv1.2 -fsSLO https://github.com/borh/lingrep/releases/latest/download/install.sh
#   sh install.sh
#
# Each release publishes this file with its own version filled in (see
# scripts/render-installer.sh), so the copy from a release installs that
# release. The script downloads the archive for this computer, checks it
# against the release's SHA-256 checksum, and installs `ling` with its manual
# pages and shell completions in the XDG Base Directory locations of the
# current user. Requires no administrator rights. When the binary's directory
# is not on PATH, it adds one marked line to the shell's startup file.
#
# Downloads are HTTPS-only, including redirects. The checksum comes from the
# same release as the archive, so it detects a corrupted or truncated download,
# not a tampered release.
#
# Environment:
#   LING_VERSION         release to install, such as 0.3.2 (default: this script's release)
#   LING_DOWNLOAD_BASE   HTTPS URL holding v<version>/ release directories
#                        (default: https://github.com/borh/lingrep/releases/download)
#   LING_INSTALL_DIR     directory for `ling` (default: $XDG_BIN_HOME, else ~/.local/bin)
#   LING_NO_MODIFY_PATH  1 leaves shell startup files unchanged
#   XDG_DATA_HOME        manual pages, completions and notices (default: ~/.local/share)
#   XDG_CONFIG_HOME      fish's PATH file goes under it (default: ~/.config)
#
# As the XDG Base Directory Specification requires, an XDG variable holding a
# relative path is ignored.
#
# The body runs from main on the last line, so a download cut short runs
# nothing.

set -eu

RELEASE_VERSION='@LING_VERSION@'
REPOSITORY=https://github.com/borh/lingrep
MARKER='# Added by the lingrep installer'

say() {
    printf 'lingrep installer: %s\n' "$*"
}

die() {
    printf 'lingrep installer: error: %s\n' "$*" >&2
    exit 1
}

fetch() { # url output
    curl -q --proto '=https' --proto-redir '=https' --tlsv1.2 --fail --silent --location \
        --retry 3 --output "$2" "$1" || {
            status=$?
            location=${1#https://}
            authority=${location%%/*}
            location=${authority##*@}${location#"$authority"}
            location=${location%%[?#]*}
            die "could not download https://$location (curl exit $status)"
        }
}

sha256_of() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{print $1}'
    else
        die "neither sha256sum nor shasum is available to check the download"
    fi
}

check_glibc() {
    if ldd --version 2>&1 | grep -qi musl; then
        die "this Linux uses musl; release builds require glibc 2.35 or newer"
    fi
    glibc=$(getconf GNU_LIBC_VERSION 2>/dev/null | awk '{print $2}') || glibc=
    [ -n "$glibc" ] || return 0
    major=${glibc%%.*}
    minor=${glibc#*.}
    minor=${minor%%.*}
    if [ "$major" -lt 2 ] || { [ "$major" -eq 2 ] && [ "$minor" -lt 35 ]; }; then
        die "glibc $glibc is too old; release builds require glibc 2.35 or newer (Ubuntu 22.04 or newer)"
    fi
}

detect_target() {
    os=$(uname -s)
    arch=$(uname -m)
    case "$os" in
        Darwin)
            # A shell running under Rosetta reports x86_64 on Apple silicon.
            if [ "$arch" = x86_64 ] && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || true)" = 1 ]; then
                arch=arm64
            fi
            case "$arch" in
                arm64 | aarch64) echo aarch64-apple-darwin ;;
                x86_64) echo x86_64-apple-darwin ;;
                *) die "no release build for macOS on $arch" ;;
            esac
            ;;
        Linux)
            check_glibc
            case "$arch" in
                x86_64 | amd64) echo x86_64-unknown-linux-gnu ;;
                aarch64 | arm64) echo aarch64-unknown-linux-gnu ;;
                *) die "no release build for Linux on $arch" ;;
            esac
            ;;
        MINGW* | MSYS* | CYGWIN*)
            die "there is no Windows build; run this installer in Ubuntu on WSL"
            ;;
        *) die "no release build for $os" ;;
    esac
}

xdg_dir() { # value default
    case "$1" in
        /*) echo "$1" ;;
        *) echo "$2" ;;
    esac
}

startup_file() {
    case "$(basename "${SHELL:-sh}")" in
        zsh) echo "${ZDOTDIR:-$HOME}/.zshrc" ;;
        bash)
            if [ "$(uname -s)" = Darwin ]; then
                echo "$HOME/.bash_profile"
            else
                echo "$HOME/.bashrc"
            fi
            ;;
        fish) echo "$(xdg_dir "${XDG_CONFIG_HOME:-}" "$HOME/.config")/fish/conf.d/lingrep.fish" ;;
        *) echo "$HOME/.profile" ;;
    esac
}

add_to_path() { # dir
    case ":${PATH:-}:" in
        *":$1:"*) return 0 ;;
    esac
    case "$1" in
        "$HOME"/*)
            # The startup file keeps $HOME unexpanded, so the line survives a renamed home.
            # shellcheck disable=SC2016
            shown='$HOME'"${1#"$HOME"}"
            ;;
        *) shown=$1 ;;
    esac
    if [ "${LING_NO_MODIFY_PATH:-}" = 1 ]; then
        say "$1 is not on PATH; add it yourself, for example:"
        say "  export PATH=\"$shown:\$PATH\""
        return 0
    fi
    file=$(startup_file)
    case "$file" in
        *.fish) line="fish_add_path -g \"$shown\"" ;;
        *) line="export PATH=\"$shown:\$PATH\"" ;;
    esac
    if [ -f "$file" ] && grep -qF "$MARKER" "$file"; then
        say "$file already has the lingrep PATH line"
    else
        mkdir -p "$(dirname "$file")"
        printf '\n%s\n%s\n' "$MARKER" "$line" >>"$file"
        say "added $1 to PATH in $file"
    fi
    say "open a new terminal, or run this line in the current one:"
    say "  export PATH=\"$1:\$PATH\""
}

install_file() { # source destination mode
    case "$2" in
        *'
'*) die "installation paths cannot contain newlines" ;;
    esac
    mkdir -p "$(dirname "$2")"
    [ ! -d "$2" ] || die "expected a file at $2"
    # Keep each backup on the destination filesystem, even with a separate XDG data mount.
    slot=$(mktemp -d "$(dirname "$2")/.ling-install.XXXXXX")
    pending=$slot
    cp "$1" "$slot/next"
    chmod "$3" "$slot/next"
    if [ -e "$2" ] || [ -L "$2" ]; then
        cp -pP "$2" "$slot/previous"
    fi
    printf '%s\n%s\n' "$slot" "$2" >>"$stage/files"
    pending=
    mv -f "$slot/next" "$2"
}

# Copies the manual pages and completions an archive carries; older archives
# without them install the binary alone.
install_data() { # unpacked archive, data directory
    for page in "$1"/share/man/man1/*.1; do
        [ -f "$page" ] && install_file "$page" "$2/man/man1/${page##*/}" 644
    done
    for file in bash-completion/completions/ling fish/vendor_completions.d/ling.fish zsh/site-functions/_ling; do
        [ -f "$1/share/$file" ] && install_file "$1/share/$file" "$2/$file" 644
    done
    for file in LICENSE THIRD-PARTY-NOTICES.md; do
        [ -f "$1/$file" ] && install_file "$1/$file" "$2/licenses/lingrep/$file" 644
    done
    return 0
}

check_install() {
    receipt="$dir/.ling-install"
    [ -f "$receipt" ] && [ ! -L "$receipt" ] && [ -f "$dir/ling" ] && [ ! -L "$dir/ling" ] &&
        [ "$(sed -n '1p' "$receipt")" = "$(sha256_of "$dir/ling")" ] ||
        die "this binary is not managed by install.sh. Update it through your package manager or rerun the release installer."
    data=$(sed -n '2p' "$receipt")
    case "$data" in
        /*) ;;
        *) die "invalid installation receipt. Rerun the release installer." ;;
    esac
}

upgrade() { # executable current-version check|apply
    dir=$(dirname "$1")
    if [ "$3" = apply ]; then
        [ "$1" = "$dir/ling" ] || die "renamed executable. Use your package manager or the release installer."
        check_install
        original=$(sed -n '1p' "$receipt")
    fi

    # Read only the version assignment. Never run code from the downloaded script.
    fetch "${download_base%/download}/latest/download/install.sh" "$tmp/latest"
    version=$(sed -n "s/^RELEASE_VERSION='\\([0-9][0-9.]*\\)'$/\\1/p" "$tmp/latest")
    if ! printf '%s\n' "$version" | awk -F. '
        NR != 1 || NF != 3 {exit 1}
        {for (i=1; i<=3; i++) if ($i !~ /^(0|[1-9][0-9]*)$/) exit 1}
    '; then
        die "could not determine the latest release version"
    fi
    say "installed $2, latest release $version"
    if ! awk -v current="$2" -v latest="$version" 'BEGIN {
        split(current, a, "[.]"); split(latest, b, "[.]")
        for (i=1; i<=3; i++) {
            if (b[i]+0 > a[i]+0) exit 0
            if (b[i]+0 < a[i]+0) exit 1
        }
        exit 1
    }'; then
        say "no upgrade needed"
        exit 0
    fi
    if [ "$3" = check ]; then
        say "upgrade available"
        exit 0
    fi
}

cleanup_install() {
    # A pending receipt after the binary rename means the upgrade did not commit.
    if [ -f "$stage/previous" ] && [ ! -e "$stage/ling" ] && [ -f "$stage/receipt" ]; then
        mv -f "$stage/previous" "$dir/ling" || die "restore $stage/previous to $dir/ling before retrying"
    fi
    if [ -n "$pending" ]; then rm -rf "$pending"; fi
    if [ -f "$stage/files" ]; then
        while IFS= read -r slot && IFS= read -r destination; do
            if [ -f "$stage/receipt" ] && [ ! -e "$slot/next" ]; then
                if [ -e "$slot/previous" ] || [ -L "$slot/previous" ]; then
                    mv -f "$slot/previous" "$destination" || die "restore $slot/previous to $destination"
                else
                    rm -f "$destination"
                fi
            fi
            rm -rf "$slot"
        done <"$stage/files"
    fi
    rm -rf "$stage" "$tmp"
}

main() {
    [ -n "${HOME:-}" ] || die "HOME is not set"
    command -v curl >/dev/null 2>&1 || die "curl is required"
    command -v tar >/dev/null 2>&1 || die "tar is required"

    download_base=${LING_DOWNLOAD_BASE:-$REPOSITORY/releases/download}
    case "$download_base" in
        https://?*) ;;
        *) die "LING_DOWNLOAD_BASE must be an https:// URL" ;;
    esac
    download_base=${download_base%/}

    tmp=$(mktemp -d "${TMPDIR:-/tmp}/lingrep-install.XXXXXX")
    trap 'rm -rf "$tmp"' EXIT
    trap 'exit 130' INT TERM

    upgrading=false
    if [ "${1:-}" = --self-upgrade ]; then
        upgrading=true
        upgrade "$2" "$3" "$4"
    else
        version=${LING_VERSION:-$RELEASE_VERSION}
        case "$version" in
            *@*) die "this copy was not published with a release; set LING_VERSION, such as LING_VERSION=0.3.2" ;;
        esac
        printf '%s\n' "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$' \
            || die "LING_VERSION must look like 0.3.2, not '$version'"

        dir=${LING_INSTALL_DIR:-$(xdg_dir "${XDG_BIN_HOME:-}" "$HOME/.local/bin")}
        data=$(xdg_dir "${XDG_DATA_HOME:-}" "$HOME/.local/share")
        case "$dir" in
            /*) ;;
            *) die "LING_INSTALL_DIR must be an absolute path" ;;
        esac
        # These characters would break the quoted PATH line written to the startup file.
        # shellcheck disable=SC1003
        case "$dir" in
            *'"'* | *'$'* | *'`'* | *'\'*) die "LING_INSTALL_DIR must not contain quotes, \$, \` or \\" ;;
        esac
    fi

    target=$(detect_target)
    name="ling-$version-$target"
    base="$download_base/v$version"

    say "downloading ling $version for $target"
    fetch "$base/$name.tar.gz" "$tmp/$name.tar.gz"
    fetch "$base/$name.tar.gz.sha256" "$tmp/$name.tar.gz.sha256"

    expected=$(awk 'NR == 1 {print $1}' "$tmp/$name.tar.gz.sha256")
    printf '%s\n' "$expected" | grep -Eq '^[0-9a-f]{64}$' || die "the release checksum file is malformed"
    actual=$(sha256_of "$tmp/$name.tar.gz")
    [ "$actual" = "$expected" ] || die "checksum mismatch for $name.tar.gz (expected $expected, got $actual)"

    if tar -tzf "$tmp/$name.tar.gz" | grep -v "^$name/" | grep -q .; then
        die "$name.tar.gz has entries outside $name/"
    fi
    tar -xzf "$tmp/$name.tar.gz" -C "$tmp"
    [ -f "$tmp/$name/bin/ling" ] || die "$name.tar.gz has no bin/ling"

    mkdir -p "$dir"
    stage="$dir/.ling-upgrade.lock"
    mkdir -m 700 "$stage" || die "cannot lock $dir for installation. Check for another installer or a stale $stage directory."
    pending=
    trap cleanup_install EXIT
    candidate="$stage/ling"
    cp "$tmp/$name/bin/ling" "$candidate"
    chmod 755 "$candidate"
    reported=$("$candidate" --version 2>&1) || die "downloaded ling does not run: $reported"
    [ "$reported" = "ling $version" ] || die "downloaded ling reports '$reported', expected 'ling $version'"
    if "$upgrading"; then
        check_install
        [ "$original" = "$(sed -n '1p' "$receipt")" ] || die "installation changed during download. Retry the upgrade."
        ln "$dir/ling" "$stage/previous"
    fi
    printf '%s\n%s\n' "$(sha256_of "$candidate")" "$data" >"$stage/receipt"
    chmod 644 "$stage/receipt"
    install_data "$tmp/$name" "$data"
    mv -f "$candidate" "$dir/ling"
    mv -f "$stage/receipt" "$dir/.ling-install"
    say "installed $reported to $dir/ling"
    say "installed manual pages, shell completions and notices under $data"
    if "$upgrading"; then return 0; fi

    add_to_path "$dir"
    found=$(command -v ling 2>/dev/null || true)
    if [ -n "$found" ] && [ "$found" != "$dir/ling" ]; then
        say "note: another ling at $found comes first on PATH"
    fi
    say "to analyze Japanese text, install a dictionary: ling dictionary install"
}

main "$@"
