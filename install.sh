#!/bin/sh
set -eu

repo_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
cd "$repo_dir"

# Run as the user: what needs root asks for it below. A build once made with `sudo` left files only
# root can build over, so those are handed back first.
if [ "$(id -u)" -ne 0 ] && [ -n "$(find target ! -user "$(id -u)" -print -quit 2>/dev/null)" ]; then
	sudo chown -R "$(id -u):$(id -g)" target
fi

cargo build --release

install_dir="/usr/local/bin"
sudo install -m 755 target/release/rhyven "$install_dir/rhyven"

# The stack the lock screen's checker asks for. Replaced whole rather than merged: it is this
# project's file and carries no user content, so a copy left behind by an older install would be
# the lock authenticating against rules nobody chose.
#
# Owner and mode are stated rather than inherited. `sudo install` would land it root-owned here
# anyway, but a file under /etc/pam.d that the logged-in user can edit is exactly the door a lock
# screen exists to close, and that is not a property to leave to the caller's umask.
pam_dir="/etc/pam.d"
sudo install -m 644 -o root -g root pam/rhyven "$pam_dir/rhyven"

# What tells the desktop there is a file manager here: an entry for launchers and for whoever picks
# what folders open with, and a service the bus starts when a program wants a file shown in its
# folder. Neither makes it the default. That is the user's to choose.
share_dir="/usr/local/share"
sudo install -D -m 644 desktop/rhyven-files.desktop "$share_dir/applications/rhyven-files.desktop"
sudo install -D -m 644 desktop/rhyven.FileManager1.service \
	"$share_dir/dbus-1/services/rhyven.FileManager1.service"
# Both are read from a list made beforehand. Without these the next login picks them up.
if command -v update-desktop-database >/dev/null; then
	sudo update-desktop-database -q "$share_dir/applications" || true
fi
if command -v busctl >/dev/null; then
	busctl --user --quiet call org.freedesktop.DBus /org/freedesktop/DBus \
		org.freedesktop.DBus ReloadConfig || true
fi

printf '%s\n' "Installed the current release build at $install_dir/rhyven"
printf '%s\n' "Installed the PAM stack at $pam_dir/rhyven"
printf '%s\n' "Installed the file manager's desktop entry and D-Bus service in $share_dir"
