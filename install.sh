#!/bin/sh
set -eu

repo_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
cd "$repo_dir"

cargo build --release

install_dir="/usr/local/bin"
sudo install -m 755 target/release/wayface "$install_dir/wayface"

printf '%s\n' "Installed the current release build at $install_dir/wayface"
