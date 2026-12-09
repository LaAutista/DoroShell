#!/usr/bin/env bash
# Build the same Rust updater on a clean desktop and on existing RC2 installs.
set -euo pipefail
if [[ $# == 1 && ( $1 == --help || $1 == -h ) ]]; then
    echo 'Usage: bootstrap.sh [--apply|--plan|--recover|--prerequisites] [--remove] [--channel stable|development] [--ref REV] [--home PATH] [--no-packages] [--panel panelN] [--modules NAME...] [--with NAME]'
    exit 0
fi
# Desktop entry files and installed receipts store paths as UTF-8.
if ! printf '%s\0' "${HOME:-}" "$@" | /usr/bin/iconv -f UTF-8 -t UTF-8 >/dev/null 2>&1; then
    echo 'DoroShell requires UTF-8 paths for the home and installer arguments.' >&2
    exit 1
fi
d=$(mktemp -d)
trap 'rm -rf -- "$d"' EXIT
checkout=$(cd -- "$(dirname -- "$0")" && pwd -P)
raw=https://raw.githubusercontent.com/LaAutista/DoroShell/main
cat >"$d/inputs" <<'INPUTS'
c7ad7ad310a0b5c08829a8d49bc980005c3deaec7cfa478ec8893f8b94ab1557  rust/doroshell-maintenance/bootstrap/Cargo.toml
78ef083c9836661233f19e6e5ca91c52cde4c5577f745c72bd4ec0e453093466  rust/doroshell-maintenance/bootstrap/Cargo.lock
97c63e4f1f1e600515eec7adecdd1d7c5d23242adee8369faca698bbcf421dd1  rust/doroshell-maintenance/src/main.rs
6b6aeabd483bea201835c5e2aba197ec742a8a6562e994dcb37c910e9ce5fe7b  rust/doroshell-maintenance/src/io.rs
c0bc13a142d454fe5ae1a58ae4d0294219bfe2305dff48865d2c045a48cda74a  rust/doroshell-maintenance/src/bundle.rs
4214f3219a93e41768713c525ba84aa1ef80e3ef7a6714f55f9cbfec374eff11  rust/doroshell-maintenance/src/cli.rs
d740a0b8254769184a9c619879b33093122c2b2361c838ba0a7be8c1ff862c03  rust/doroshell-maintenance/src/gamer.rs
9794f266cc43a40c569cac9242b44c08a4f859010cd04ab3fec7b08aebe1ea5f  rust/doroshell-maintenance/src/transaction.rs
79c0047780f45d5a6912f3edb2f68765dddca2a445b63e9d3d81db42065f31a2  rust/doroshell-check/src/packages.rs
INPUTS
while read -r hash file; do
    mkdir -p -- "$d/$(dirname -- "$file")"
    if [[ -f "$checkout/$file" && -O "$checkout/$file" ]]; then
        cp -- "$checkout/$file" "$d/$file"
    else
        curl --fail --location --silent --show-error --proto '=https' "$raw/$file" -o "$d/$file"
    fi
done < "$d/inputs"
(cd "$d" && sha256sum --check --status inputs) || {
    echo 'The Rust bootstrap failed verification. Download the current bootstrap again.' >&2
    exit 1
}

working_rust() { cargo --version >/dev/null 2>&1 && rustc --version >/dev/null 2>&1; }
if ! working_rust && command -v rustup >/dev/null && rustup run stable cargo --version >/dev/null 2>&1; then
    export RUSTUP_TOOLCHAIN=stable
fi
if ! working_rust; then
    # Package changes require an actual install request, including on a Rust-free desktop.
    mode=plan; mode_set=0; removing=0; allow_packages=1; selected_home=$HOME
    channel=''; ref=''; pinned=''; panel=''; scoped=0
    args=("$@")
    invalid() { echo "Invalid bootstrap arguments: $*" >&2; exit 2; }
    module() {
        case "$1" in
            single-desktop|clipboard|wallpaper-glass|start-shortcut|taskbar-size|taskbar|taskbar-drag|dolphin|kate|kate-dark|dolphin-dark|wallpaper|display|input-settings) ;;
            core|menu|native-panel|theme|cursor|snapping|screenshots|maintenance) [[ "$2" == base ]] || invalid "$1 requires --modules" ;;
            *) invalid "unknown module $1" ;;
        esac
    }
    while (($#)); do
        case "$1" in
            --help|-h) echo 'DoroShell bootstrap [--apply|--plan|--recover|--prerequisites] [--remove] [--channel stable|development] [--ref REV] [--home PATH] [--no-packages] [--panel panelN] [--modules NAME...] [--with NAME]'; exit 0 ;;
            --plan|--apply|--recover|--prerequisites) (( mode_set == 0 )) || invalid 'conflicting actions'; mode_set=1; mode=${1#--} ;;
            --remove) removing=1 ;;
            --no-packages) allow_packages=0 ;;
            --modules)
                shift; [[ -n ${1:-} && $1 != -* ]] || invalid 'missing module'
                while (($#)) && [[ $1 != -* ]]; do module "$1" base; shift; done
                scoped=1; continue ;;
            --channel|--ref|--rc2-revision|--home|--with|--panel)
                [[ -n ${2:-} && $2 != -* ]] || invalid "missing value for $1"
                case "$1" in
                    --channel) [[ -z $channel && $2 =~ ^(development|stable)$ ]] || invalid "$1"; channel=$2 ;;
                    --ref) [[ -z $ref && $2 =~ ^[[:alnum:]][[:alnum:]._/-]{0,199}$ && $2 != *..* && $2 != *//* && $2 != */ ]] || invalid "$1"; ref=$2 ;;
                    --rc2-revision) [[ -z $pinned && $2 =~ ^[0-9a-f]{40}$ ]] || invalid "$1"; pinned=$2 ;;
                    --home) selected_home=$2 ;;
                    --panel) [[ $2 =~ ^panel[1-9][0-9]*$ ]] || invalid "$1"; panel=$2 ;;
                    --with) module "$2" with; scoped=1 ;;
                esac
                shift ;;
            *) invalid "$1" ;;
        esac
        shift
    done
    [[ -z $pinned || -z $ref || $pinned == "$ref" ]] || invalid 'conflicting revision'
    [[ $ref != "$pinned" ]] || ref=''
    [[ $channel != stable || -z $ref ]] || invalid 'stable channel and --ref'
    [[ -d $selected_home && -O $selected_home && $(realpath -e -- "$selected_home") == "$selected_home" ]] || invalid 'invalid home directory'
    (( EUID != 0 )) || invalid 'run as the desktop user'
    if (( removing )) || [[ $mode == recover ]]; then
        old="$selected_home/.local/share/doroshell/native/current"
        for part in .local .local/share .local/share/doroshell .local/share/doroshell/native .local/share/doroshell/native/current .local/share/doroshell/native/current/bin; do
            dir=$selected_home/$part
            if [[ -e $dir || -L $dir ]]; then [[ -d $dir && ! -L $dir && -O $dir ]] || invalid 'unexpected installed directory'; fi
        done
        for file in "$old/.doroshell-release" "$old/bin/doroshell-maintenance"; do
            if [[ -e $file || -L $file ]]; then [[ -f $file && ! -L $file && -O $file ]] || invalid 'unexpected installed file'; fi
        done
        if [[ -f "$old/.doroshell-release" && -x "$old/bin/doroshell-maintenance" ]]; then
            "$old/bin/doroshell-maintenance" bootstrap "${args[@]}"; exit
        fi
        [[ $mode == plan && $removing == 1 ]] && { echo 'No native installation selected.'; exit 0; }
        invalid 'no installed native updater'
    fi
    [[ $mode == apply || $mode == plan || ( -z $panel && $scoped == 0 ) ]] || invalid 'options require --apply or --plan'
    if [[ $mode != prerequisites && ! -f $selected_home/.local/state/doroshell-native/core.json && ! -f $selected_home/.local/state/doroshell-native/migration.json ]]; then
        # Same installation boundary as the Rust helper, before asking pacman for the compiler.
        . /etc/os-release
        [[ ${ID:-} == arch || " ${ID_LIKE:-} " == *' arch '* ]] || invalid 'Arch-based distribution required'
        desktop=${XDG_CURRENT_DESKTOP:-}
        [[ :${desktop,,}: == *:lxqt:* ]] || invalid 'log in to LXQt before installing'
        session=${XDG_SESSION_TYPE:-}
        if [[ -z $session && -z ${WAYLAND_DISPLAY:-} && -n ${DISPLAY:-} ]]; then session=x11; fi
        [[ $session == x11 ]] || invalid 'select the LXQt X11 session'
        [[ ${XDG_CONFIG_HOME:-$selected_home/.config} == "$selected_home/.config" && ${XDG_DATA_HOME:-$selected_home/.local/share} == "$selected_home/.local/share" && ${XDG_STATE_HOME:-$selected_home/.local/state} == "$selected_home/.local/state" ]] || invalid 'relocated XDG directories'
    fi
    # Read only package literals from the checksum-verified inventory. The compiled updater checks them again.
    mapfile -t packages < <(sed -nE 's/^[[:space:]]*\("([a-z0-9.+_-]+)",[[:space:]]*[A-Za-z]+\).*/\1/p' "$d/rust/doroshell-check/src/packages.rs")
    (("${#packages[@]}" > 0)) || invalid 'empty prerequisite inventory'
    command -v pacman >/dev/null || invalid 'pacman is unavailable'
    if [[ $mode != apply || $allow_packages == 0 ]]; then
        echo 'A working Rust compiler and Cargo are required. The install command can install the missing prerequisites.'
        pacman -T "${packages[@]}" || { rc=$?; [[ $rc == 127 ]] || exit "$rc"; }
        [[ $mode != apply ]]; exit
    fi
    if command -v rustup >/dev/null; then
        export RUSTUP_TOOLCHAIN=stable
        rustup toolchain install stable --profile minimal
    else
        # Ask only for what pacman -T reports missing: a name already provided by
        # another package (zlib by zlib-ng-compat) would otherwise conflict.
        mapfile -t missing < <(pacman -T rust "${packages[@]}")
        ((${#missing[@]} == 0)) || sudo pacman -Syu --needed "${missing[@]}"
    fi
    working_rust || { echo 'Cargo or rustc is unavailable after toolchain setup.' >&2; exit 1; }
    set -- "${args[@]}"
fi
cargo build --quiet --release --locked --jobs 2 --manifest-path "$d/rust/doroshell-maintenance/bootstrap/Cargo.toml" --target-dir "$d/target"
"$d/target/release/doroshell-maintenance" bootstrap "$@"
