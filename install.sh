#!/bin/sh
# OneSVD foreground quickstart for Linux. Keep the entry point last for curl | sh.
set -eu

die() { printf 'OneSVD: %s\n' "$1" >&2; exit 1; }
usage() { printf '%s\n' 'Usage: sh install.sh [--dir PATH | --vault PATH] [--port PORT] [--binary PATH]'; }
digest() {
    sum=$(sha256sum < "$1") || return 1
    printf '%s' "${sum%% *}"
}

main() {
    vault=.
    port=7777
    binary=
    while [ "$#" -gt 0 ]; do
        case "$1" in
            --dir|--vault) vault=${2:?Missing directory} ;;
            --port) port=${2:?Missing port} ;;
            --binary) binary=${2:?Missing binary} ;;
            -h|--help) usage; exit 0 ;;
            *) usage >&2; exit 2 ;;
        esac
        shift 2
    done
    case "$port" in *[!0-9]*|0*|??????*) die 'Expected a port from 1 to 65535.' ;; esac
    [ "$port" -le 65535 ] || die 'Expected a port from 1 to 65535.'
    [ -d "$vault" ] || die "Directory does not exist: $vault"
    root=$(realpath -e -- "$vault")
    [ "$root" != / ] && [ "$root" -ef "$vault" ] || die 'Choose a dedicated directory.'

    app=${XDG_DATA_HOME:-"$HOME/.local/share"}/OneSVD/quickstart
    case "$app" in /*) ;; *) die 'Expected an absolute installation path.' ;; esac
    app=$(realpath -m -- "$app")
    case "$app/" in "$root/"*) die 'Keep the OneSVD installation outside the watched folder.' ;; esac
    case "$root/" in "$app/"*) die 'Choose a folder outside the OneSVD installation.' ;; esac

    # Only a file-based invocation may use a sibling build. When piped to sh,
    # never look for a program to execute in the caller's working directory.
    case "$0" in
        */install.sh|install.sh)
            local_build=$(dirname -- "$(realpath -e -- "$0")")/bin/onesvd-rust
            if [ -z "$binary" ] && [ -f "$local_build" ]; then binary=$local_build; fi ;;
    esac
    if [ -n "$binary" ]; then
        [ -f "$binary" ] || die "Binary does not exist: $binary"
        sha=$(digest "$binary")
    else
        [ "$(uname -sm)" = 'Linux x86_64' ] || die 'Use --binary for this platform.'
        url=https://github.com/OneSVD/onesvd/releases/download/v0.1.6/onesvd-rust-linux-x64
        sha=3d2e2666c0a2494a8e29b5093f0a7ce113a9145430b4aefc97144e664ffce86a
    fi

    old_mask=$(umask)
    umask 077
    exe="$app/$sha/onesvd-rust"
    [ ! -L "$app/$sha" ] && [ ! -L "$exe" ] || die 'Unexpected link in the installation.'
    mkdir -p -- "$app/$sha"
    # Serialize first installs, then release this lock before starting the server.
    exec 8<"$app/$sha"
    flock 8
    if [ ! -f "$exe" ] || [ ! -x "$exe" ] || [ "$(digest "$exe")" != "$sha" ]; then
        tmp=$(mktemp -- "$app/$sha/.install.XXXXXXXX")
        trap 'rm -f -- "$tmp"' EXIT
        if [ -n "$binary" ]; then
            cp -- "$binary" "$tmp"
        else
            curl -q --proto '=https' --tlsv1.2 -fsSL "$url" -o "$tmp"
        fi
        [ "$(digest "$tmp")" = "$sha" ] || die 'Binary checksum mismatch.'
        chmod 700 "$tmp"
        mv -T -- "$tmp" "$exe"
        trap - EXIT
        printf 'Installed %s\n' "$exe"
    fi
    exec 8<&-

    # The server inherits descriptor 9. The kernel releases it even on a crash.
    key=$(printf '%s' "$root" | sha256sum)
    exec 9>>"$app/${key%% *}-$port.lock"
    umask "$old_mask"
    if ! flock -n 9; then
        address="http://127.0.0.1:$port/"
        curl -q --noproxy '*' -fsS --max-time 2 --retry 2 --retry-connrefused "${address}health" -o /dev/null ||
            die 'Another launch is in progress but the server is not ready.'
        printf 'OneSVD already running at %s for %s\n' "$address" "$root"
        exit 0
    fi
    printf 'Watching %s\n' "$root"
    exec "$exe" serve --port "$port" -- "$root"
}

main "$@"
