#!/bin/sh
set -eu

case "$(uname -s)" in
    Linux) system=linux ;;
    Darwin) system=macos ;;
    *) printf '%s\n' 'Use install.ps1 on Windows.' >&2; exit 1 ;;
esac
case "$(uname -m)" in
    x86_64|amd64) arch=x64 ;;
    arm64|aarch64) arch=arm64 ;;
    *) printf '%s\n' 'Marteko needs a 64-bit x86 or ARM computer.' >&2; exit 1 ;;
esac

install_dir=${MARTEKO_INSTALL_DIR:-"${XDG_DATA_HOME:-"$HOME/.local/share"}/marteko"}
case "$install_dir" in /*) ;; *) printf '%s\n' 'Use an absolute MARTEKO_INSTALL_DIR.' >&2; exit 1 ;; esac
parent=$(dirname "$install_dir")
mkdir -p "$parent"
stage=$(mktemp -d "$parent/.marteko-install.XXXXXXXX")
trap 'if [ -d "$stage/previous" ] && [ ! -d "$install_dir" ]; then
    printf "Previous installation is saved in %s/previous\n" "$stage" >&2
else
    rm -rf -- "$stage"
fi' EXIT

asset="marteko-$system-$arch.tar.gz"
release=https://github.com/aspirebrian-lab/marteko/releases/latest/download
for file in "$asset" "$asset.sha256"; do
    if [ -n "${MARTEKO_RELEASE_DIR:-}" ]; then
        cp "$MARTEKO_RELEASE_DIR/$file" "$stage/$file"
    else
        curl -fsSL --retry 2 "$release/$file" -o "$stage/$file"
    fi
done
expected=$(cat "$stage/$asset.sha256")
if command -v sha256sum >/dev/null 2>&1; then
    actual=$(sha256sum "$stage/$asset")
else
    actual=$(shasum -a 256 "$stage/$asset")
fi
if [ "${actual%% *}" != "$expected" ]; then
    printf '%s\n' 'The Marteko download failed its SHA-256 check.' >&2
    exit 1
fi
mkdir "$stage/bundle"
tar -xzf "$stage/$asset" -C "$stage/bundle"
test -x "$stage/bundle/bin/marteko"
test -f "$stage/bundle/sdk/marteko/Cargo.toml"
"$stage/bundle/bin/marteko" --version

cargo_bin="${CARGO_HOME:-"$HOME/.cargo"}/bin"
export PATH="$cargo_bin:$PATH"
if ! command -v cargo >/dev/null 2>&1 || ! cargo --version >/dev/null 2>&1; then
    printf '%s\n' 'Installing the Rust toolchain for Marteko...'
    curl -fsSL --retry 2 https://sh.rustup.rs -o "$stage/rustup-init.sh"
    sh "$stage/rustup-init.sh" -y --profile minimal --default-toolchain stable --no-modify-path
fi
if command -v rustup >/dev/null 2>&1; then
    rustup target add wasm32-unknown-unknown
else
    wasm_lib=$(rustc --print target-libdir --target wasm32-unknown-unknown)
    if [ ! -d "$wasm_lib" ]; then
        printf '%s\n' 'Your Rust installation needs the wasm32-unknown-unknown standard library.' >&2
        exit 1
    fi
fi

if [ -e "$install_dir" ] || [ -L "$install_dir" ]; then
    if [ -L "$install_dir" ] || [ ! -x "$install_dir/bin/marteko" ] || [ ! -f "$install_dir/sdk/marteko/Cargo.toml" ]; then
        printf 'The folder %s already exists and is not a Marteko installation.\n' "$install_dir" >&2
        exit 1
    fi
    mv "$install_dir" "$stage/previous"
fi
if ! mv "$stage/bundle" "$install_dir"; then
    if [ -d "$stage/previous" ]; then mv "$stage/previous" "$install_dir"; fi
    exit 1
fi

if [ "${MARTEKO_NO_PATH:-0}" != 1 ]; then
    quote() { printf "'%s'" "$(printf '%s' "$1" | sed "s/'/'\\\\''/g")"; }
    line="export PATH=$(quote "$install_dir/bin"):$(quote "$cargo_bin"):\$PATH"
    add_line() {
        if ! grep -Fxq "$line" "$1" 2>/dev/null; then printf '\n%s\n' "$line" >> "$1"; fi
    }
    case "${SHELL##*/}" in
        fish)
            fish_config="${XDG_CONFIG_HOME:-"$HOME/.config"}/fish/config.fish"
            mkdir -p "$(dirname "$fish_config")"
            line="fish_add_path $(quote "$install_dir/bin") $(quote "$cargo_bin")"
            add_line "$fish_config"
            ;;
        zsh) add_line "${ZDOTDIR:-"$HOME"}/.zshrc" ;;
        bash)
            add_line "$HOME/.bashrc"
            if [ -f "$HOME/.bash_profile" ]; then add_line "$HOME/.bash_profile"
            elif [ -f "$HOME/.bash_login" ]; then add_line "$HOME/.bash_login"
            else add_line "$HOME/.profile"; fi
            ;;
        *) add_line "$HOME/.profile" ;;
    esac
fi
printf '\nInstalled in %s/bin. Open a new terminal and run: marteko new my-app\n' "$install_dir"
