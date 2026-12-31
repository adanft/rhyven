#!/bin/sh
set -eu

repo_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
cd "$repo_dir"

# What the build needs, checked first: a missing library otherwise shows up as a linker error at the
# end. Nothing is installed from here; the command to do it is printed instead.
missing=""
need() { # PACKAGE, then the command that says whether it is there
	package=$1
	shift
	"$@" >/dev/null 2>&1 && return
	case " $missing " in
	*" $package "*) ;;
	*) missing="${missing:+$missing }$package" ;;
	esac
}
need rust command -v cargo
need gcc command -v "${CC:-cc}"
need binutils command -v "${AR:-ar}"
need pkgconf command -v pkg-config
if command -v pkg-config >/dev/null; then
	need wayland pkg-config --exists wayland-client wayland-egl
	need libglvnd pkg-config --exists egl glesv2
	need pango pkg-config --exists pango pangocairo
	need cairo pkg-config --exists cairo
	need libxkbcommon pkg-config --exists xkbcommon
	need glib2 pkg-config --exists glib-2.0 gio-2.0 gobject-2.0
	need librsvg pkg-config --exists librsvg-2.0
	need libpng pkg-config --exists libpng
	need libjpeg-turbo pkg-config --exists libturbojpeg
	need libwebp pkg-config --exists libwebp
	need libwireplumber pkg-config --exists wireplumber-0.5
	need pam pkg-config --exists pam
	need polkit pkg-config --exists polkit-agent-1 polkit-gobject-1
fi
if [ -n "$missing" ]; then
	printf '%s\n' "Rhyven cannot be built yet. Install what is missing and run this again:" \
		"  sudo pacman -S $missing" >&2
	exit 1
fi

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

# What Rhyven runs without, each with the package that brings it. Only said, never installed.
has_text_font() { [ -n "$(fc-list :lang=en family)" ]; }
has_symbols() { [ -n "$(fc-list 'Symbols Nerd Font' family)" ]; }
has_emoji() { [ -n "$(fc-list :lang=und-zsye family)" ]; }
has_icon_theme() {
	for theme in /usr/share/icons/*/index.theme "$HOME"/.local/share/icons/*/index.theme \
		"$HOME"/.icons/*/index.theme; do
		case "$theme" in */hicolor/index.theme) continue ;; esac
		grep -qs '^Directories=' "$theme" && return
	done
	return 1
}
absent=""
want() { # PACKAGE, what it is for, then the command that says whether it is there
	package=$1
	use=$2
	shift 2
	"$@" >/dev/null 2>&1 || absent="$absent$(printf '  %-24s %s' "$package" "$use")
"
}
bus="/usr/share/dbus-1"
want noto-fonts "text" has_text_font
want ttf-nerd-fonts-symbols "the shell's own icons" has_symbols
want noto-fonts-emoji "emoji" has_emoji
want adwaita-icon-theme "application and file icons" has_icon_theme
want xdg-utils "links in notifications" command -v xdg-open
want libarchive "archives in the file manager" command -v bsdtar
want pipewire-pulse "sound" command -v pipewire-pulse
want wireplumber "sound" command -v wireplumber
want networkmanager "Wi-Fi and Ethernet" command -v nmcli
want bluez "Bluetooth" test -e "$bus/system-services/org.bluez.service"
want power-profiles-daemon "power profiles" \
	test -e "$bus/system-services/net.hadess.PowerProfiles.service"
want grim "screenshots" command -v grim
want slurp "screenshots" command -v slurp
want wl-clipboard "screenshots" command -v wl-copy
want gvfs "mounting drives" test -e "$bus/services/org.gtk.vfs.Daemon.service"
want udisks2 "mounting drives" test -e "$bus/system-services/org.freedesktop.UDisks2.service"
want accountsservice "your name and portrait" \
	test -e "$bus/system-services/org.freedesktop.Accounts.service"
if [ -n "$absent" ]; then
	printf '\n%s\n%s' "Not installed, and what each one is for:" "$absent"
fi

if pgrep -u "$(id -u)" -x rhyven >/dev/null 2>&1; then
	printf '\n%s\n' "Rhyven is still running the previous version. Log out and back in to use this one."
fi
