#!/usr/bin/env bash
# Per-user installation only. Run with Bash as the owner of the vault.
set +x
set -euo pipefail
umask 077
token=${ONESVD_TOKEN-}
digest=${ONESVD_TOKEN_SHA256-}
unset ONESVD_TOKEN ONESVD_TOKEN_SHA256
die() { printf '%s\n' "$1" >&2; exit 1; }
(( EUID != 0 )) || die 'Run as the account that owns the vault, without sudo.'
here=$(cd -- "$(dirname -- "$0")" && pwd -P)
binary="$here/../target/release/onesvd-rust"
config="$HOME/.config/onesvd"
app="$HOME/.local/lib/onesvd"
units="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
host=127.0.0.1
port=7777
jobs=4
allow=''
vault=''
start=0
prompt=0
reuse=0
while (( $# )); do
    case "$1" in
        --binary) binary=${2:?Missing executable}; shift 2 ;;
        --vault) vault=${2:?Missing vault}; shift 2 ;;
        --host) host=${2:?Missing host}; shift 2 ;;
        --port) port=${2:?Missing port}; shift 2 ;;
        --allow) allow=${2:?Missing subnet}; shift 2 ;;
        --jobs) jobs=${2:?Missing jobs}; shift 2 ;;
        --start) start=1; shift ;;
        --prompt-token) prompt=1; shift ;;
        --reuse-config) reuse=1; shift ;;
        *) die "Usage: bash install-linux.sh --vault PATH [--binary PATH] [--host IP --allow CIDR] [--port PORT] [--jobs N] [--prompt-token | --reuse-config] [--start]" ;;
    esac
done
[[ -x $binary && -f $binary ]] || die 'Provide the executable with --binary.'
[[ -n $vault && -d $vault && $vault != *$'\n'* && $vault != *$'\r'* ]] || die 'Provide an existing vault directory.'
vault=$(realpath -e -- "$vault")
[[ $vault != / ]] || die 'Use a dedicated directory.'
[[ $port =~ ^[1-9][0-9]{0,4}$ && $port -le 65535 ]] || die 'Invalid port.'
[[ $jobs =~ ^[1-9][0-9]?$ && $jobs -le 64 ]] || die 'Invalid jobs count.'
ipv4() {
    [[ $1 =~ ^([0-9]{1,3}\.){3}[0-9]{1,3}$ ]] || return 1
    local part
    for part in ${1//./ }; do
        [[ $part == 0 || $part != 0* ]] && (( 10#$part < 256 )) || return 1
    done
}
ipv4 "$host" && (( ${host%%.*} > 0 && ${host%%.*} < 224 )) || die 'Choose one local IPv4 address.'
if [[ $host == 127.* && -z $allow ]]; then allow=127.0.0.0/8; fi
ipv4 "${allow%/*}" && [[ $allow =~ /([1-9]|[12][0-9]|3[0-2])$ ]] || die 'Specify a single IPv4 CIDR network with --allow.'
cache=${ONESVD_CACHE_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/OneSVD/cache}
[[ $cache == /* && $cache != *$'\n'* && $cache != *$'\r'* ]] || die 'Invalid absolute cache path.'
cache=$(realpath -m -- "$cache")
for dir in "$config" "$app" "$units" "$cache"; do
    resolved=$(realpath -m -- "$dir")
    [[ $resolved/ != "$vault/"* && $vault/ != "$resolved/"* ]] || die 'Keep service files and cache separate from the vault.'
done
[[ ! -e $units/onesvd.service && ! -L $units/onesvd.service ]] || die 'OneSVD unit already exists. See SERVICE.md for upgrades.'
[[ ! -L $config && ! -L $app && ! -L $config/service.env && ! -L $config/listener.env ]] || die 'Unexpected service symlink.'
if (( reuse )); then
    [[ -f $config/service.env && $prompt == 0 ]] || die 'Expected a private service.env and no --prompt-token.'
    if [[ $host != 127.* ]]; then
        grep -Eq '^ONESVD_TOKEN_SHA256=[0-9a-fA-F]{64}$' "$config/service.env" || die 'Missing LAN token verifier in service.env.'
    fi
else
    [[ ! -e $config/service.env ]] || die 'Existing service.env found. Use --reuse-config to keep it.'
    if (( prompt )); then
        read -rs -p 'OneSVD access token: ' token
        printf '\n'
        [[ -n $token ]] || die 'Empty token.'
        digest=''
    fi
    if [[ -n $token ]]; then
        [[ -z $digest && $token =~ [^[:space:]] ]] || die 'Use a single nonblank token or SHA-256 verifier.'
        digest=$(printf '%s' "$token" | sha256sum)
        digest=${digest%% *}
    fi
    [[ -z $digest || $digest =~ ^[0-9a-fA-F]{64}$ ]] || die 'Invalid token verifier.'
    [[ $host == 127.* || -n $digest ]] || die 'LAN access requires ONESVD_TOKEN or --prompt-token.'
    [[ -z ${ONESVD_UPLOAD_LOCK-} || $ONESVD_UPLOAD_LOCK =~ ^[0-9a-fA-F]{64}$ ]] || die 'Invalid upload lock digest.'
    settings=(ONESVD_VERIFY_INTERVAL_SECS ONESVD_UPLOAD_TTL_SECS ONESVD_MIN_FREE_BYTES ONESVD_QUOTA_BYTES)
    for key in "${settings[@]}"; do
        [[ -z ${!key-} || ${!key} =~ ^[0-9]+$ ]] || die "Expected an integer for $key."
    done
fi
unset token
install -d -m 0700 "$config" "$app"
mkdir -p "$units"
if (( !reuse )); then
    {
        printf 'ONESVD_CACHE_DIR=%s\n' "$cache"
        if [[ -n $digest ]]; then printf 'ONESVD_TOKEN_SHA256=%s\n' "$digest"; fi
        for key in ONESVD_UPLOAD_LOCK "${settings[@]}"; do
            if [[ -n ${!key-} ]]; then printf '%s=%s\n' "$key" "${!key}"; fi
        done
    } > "$config/service.env"
fi
chmod 0600 "$config/service.env"
# systemd EnvironmentFile accepts double-quoted strings with escaped quotes and backslashes.
escaped=${vault//\\/\\\\}
escaped=${escaped//\"/\\\"}
{
    printf 'ONESVD_ROOT="%s"\n' "$escaped"
    printf 'ONESVD_HOST=%s\nONESVD_ALLOW=%s\nONESVD_PORT=%s\nONESVD_JOBS=%s\n' "$host" "$allow" "$port" "$jobs"
} > "$config/listener.env"
install -m 0700 "$binary" "$app/onesvd-rust"
install -m 0600 "$here/onesvd.service" "$units/onesvd.service"
systemctl --user daemon-reload
systemctl --user enable onesvd.service
if (( start )); then systemctl --user start onesvd.service; fi
printf 'Installed for this account. Check with systemctl --user status onesvd.service\n'
