# Using Rhyven

To install it, see the [README](../README.md#install).

- [Requirements](#requirements)
- [Commands](#commands)
- [Settings](#settings): [default applications](#default-applications),
  [configuration files](#configuration-files)
- [Bar](#the-bar)
- [Launcher](#launcher), [control center](#control-center), [notifications](#notifications),
  [tray and pairing](#tray-and-bluetooth-pairing)
- [Files](#files)
- [Themes](#themes), [wallpaper](#wallpaper), [screenshots](#screenshots)
- [Lock screen](#lock-screen), [power menu](#power-menu),
  [authentication agent](#authentication-agent)
- [Where things are kept](#where-things-are-kept)
- [Troubleshooting](#troubleshooting)

## Requirements

The libraries in the [README](../README.md#install) are needed to run any command. The rest
turns on its own feature, and is not missed by the others:

| Service or program | Used for |
| --- | --- |
| PipeWire, WirePlumber and `pactl` | Volume, devices and sound of each application |
| NetworkManager | Wi-Fi and Ethernet |
| BlueZ | Bluetooth |
| `power-profiles-daemon` | Power profiles |
| logind | Automatic lock, power menu and brightness |
| `grim`, `slurp`, `wl-copy` | Screenshots |
| `gvfs` and `udisks2` | Mounting and ejecting drives |
| `bsdtar` | Archives in the file manager |
| `xdg-open` | Links in notifications |
| AccountsService | Name and portrait of your account |

Text needs any font with letters, such as Noto Sans, and icons need **Symbols Nerd Font**. Emoji
need a color emoji font, such as Noto Color Emoji.
Application and file icons follow your GNOME or GTK icon theme.

## Commands

| Command | Purpose |
| --- | --- |
| `rhyven` | Bar, notifications, wallpaper, tray, pairing and automatic lock |
| `rhyven launcher` | Applications |
| `rhyven files [FOLDER]` | File manager |
| `rhyven files --select FILE...` | The folder of those files, with them picked |
| `rhyven controlcenter [X [Y]] [TAB]` | Control center, on `home`, `ethernet`, `wifi`, `bluetooth`, `microphone`, `sound` or `notifications` |
| `rhyven notifications` | Control center on its Notifications tab |
| `rhyven calendar [X Y]` | Calendar |
| `rhyven settings` | Settings |
| `rhyven wallpaper` | Wallpapers |
| `rhyven theme` | Themes |
| `rhyven theme list` | Print the theme keys |
| `rhyven theme NAME` | Select a theme by its key |
| `rhyven screenshot` | Screenshot options |
| `rhyven powermenu` | Lock, suspend, log out, reboot or power off |
| `rhyven lock` | Lock screen |
| `rhyven polkit` | Authentication agent |

`X` and `Y` say where on the screen to open. Running the command of an open panel again
closes it, and so do Escape and a click outside.

## Settings

`rhyven settings` has the language, the font, the bar, the automatic lock and the default
applications. Changes apply at once.

### Default applications

The Apps tab says what opens web pages, mail links, images, videos, music, PDF documents,
text files and folders, and which terminal is yours. Choosing for images, videos or music
covers every format the application opens.

Your choices are kept in `~/.config/mimeapps.list`, which every desktop shares, and the
terminal in `~/.config/xdg-terminals.list`. If a list of your desktop's own, such as
`~/.config/hyprland-mimeapps.list`, or the `TERMINAL` variable comes before a choice, the top
of the panel says so.

### Configuration files

In `~/.config/rhyven/`. All of them are optional, and changes apply at once.

| File | What it sets |
| --- | --- |
| `bar.toml` | [The bar](#the-bar) |
| `rhyven.toml` | Language, font and automatic lock |
| `themes.json` | [Your own themes](#custom-catalogue) |

`rhyven.toml`:

```toml
[appearance]
language = "en"          # "en" or "es"
font_family = "Inter"    # leave it out for the system's

[session]
idle_lock_minutes = 10   # 0 to 1440; 0 is never
lock_before_suspend = true
```

A setting that is not valid is skipped and written to the [log](#troubleshooting). The two
TOML files can be up to 4 KiB each.

You can make the folder yourself or copy it from your dotfiles. The folder and its files have to
be yours and be real ones: symbolic links, such as those GNU Stow makes, are not followed.

## The bar

### Lanes and modules

Put modules in `left`, `center` or `right`. A named lane replaces its default;
an omitted lane keeps its default. An empty list removes that lane. Leave a
module out of every lane to hide it.

The center lane is centered on the bar itself. In limited space, modules are
dropped or shortened; the last module in each lane is its positional anchor.

### The modules

| Name | Shows | Left click |
| --- | --- | --- |
| `processor` | CPU load | — |
| `ram` | Memory use | — |
| `temperature` | CPU temperature | — |
| `throughput` | Network receive/send rate | — |
| `wifi` | Wi-Fi link and signal | Control center (Wi-Fi tab) |
| `bluetooth` | Radio and connection status | Control center (Bluetooth tab) |
| `sound` | Output volume | Control center (Sound tab) |
| `microphone` | Input volume | Control center (Microphone tab) |
| `backlight` | Screen brightness | Control center (Home tab) |
| `battery` | Charge and charging state | — |
| `clock` | Time | — |
| `date` | Localized date | Calendar |
| `workspaces` | Hyprland workspace pills | Activate the clicked workspace |
| `window-title` | Focused Hyprland window title | — |
| `media` | Active MPRIS player | Control center (Home tab) |
| `notifications` | Notification and do-not-disturb indicator | Control center (Notifications tab) |
| `tray` | Application StatusNotifier icons | Application-defined action/menu |
| `control-center` | Control-center button | Control center (Home tab) |
| `power-profile` | Current power profile | Cycle profile |

### Media

Add **Media** from Settings → Modules → Hidden and click its mode button in the
destination lane to cycle through Compact (cover only), Normal (cover and title,
the default) and Full (cover, title and artist). Alternatively add `"media"` to
an existing lane in `bar.toml` and set the mode in a separate table:

```toml
[bar.media]
mode = "full" # "compact", "normal" or "full"
```

Click opens the control center, right click plays or pauses, and scrolling changes
track.

### Plates and groups

A plate is the background behind one or more modules. A flat lane uses Rhyven's
default grouping: readings share plates, while clock and date open their own.
Use a nested list to explicitly group modules:

```toml
[bar]
right = ["throughput", ["wifi", "bluetooth", "sound"], "battery", "date"]
```

Workspace pills always keep their own plate.

### `bare`: what carries no plate

```toml
[bar]
bare = ["tray", "control-center", "power-profile"]
```

These are the defaults. `bare = []` gives every module a plate.

### Shape: ground, corners, margin, padding

All measurements are logical pixels. These are the complete shape settings:

| Table / key | Default | Accepted value |
| --- | --- | --- |
| `[bar] background` | `false` | `true` or `false` |
| `[bar] rounded` | Capsule (15 on the standard 30-pixel row) | Nonnegative number; drawn radius capped at half the shape's height |
| `[bar.margin] top`, `bottom` | `9`, `3` with floating islands; `6`, `6` with background | Each `0..64` |
| `[bar.margin] left`, `right` | `6`, `6` | Each `0..64` |
| `[bar.padding] top`, `bottom`, `left`, `right` | Each `0` | Each `0..64` |

`background = true` paints one bar behind every plate. Margin is outside the bar and
padding inside it. The height follows from both: 42 pixels by default.

### Spacing

| Key in `[bar.spacing]` | Default | Meaning |
| --- | --- | --- |
| `plate` | `6` | Between plates |
| `module` | `12` | Between modules on a shared plate |
| `reading` | `6` | Between an icon and its text |
| `padding` | `18` | Inside a shared plate |
| `pills` | `4` | Between workspace pills |

Each accepts `0` to `64`.

### What you get with no file

The defaults, written out:

```toml
[bar]
left = ["workspaces", "processor", "ram", "temperature", "tray"]
center = ["control-center", "clock", "power-profile"]
right = ["throughput", "wifi", "bluetooth", "sound", "backlight",
         "battery", "microphone", "notifications", "date"]
bare = ["tray", "control-center", "power-profile"]
background = false
rounded = 15

[bar.margin]
top = 9
bottom = 3
left = 6
right = 6

[bar.padding]
top = 0
bottom = 0
left = 0
right = 0

[bar.spacing]
plate = 6
module = 12
reading = 6
padding = 18
pills = 4
```

### Mouse

Click a module to open its panel. Right click `sound` or `microphone` to mute, `wifi` or
`bluetooth` to switch the radio, and `notifications` for do-not-disturb. Scroll over
`sound`, `microphone` or `backlight` to change the level.

## Launcher

Type to search by name, description or keywords, and press Enter to open. Arrows and Tab
move through the results.

## Control center

| Tab | Controls |
| --- | --- |
| Home | Profile, media player, volume, brightness and a summary of the rest |
| Ethernet | Connection and wired profiles |
| Wi-Fi | Radio, scan, connect and saved networks |
| Bluetooth | Radio, search, pair, connect and remove |
| Microphone | Volume, mute and device |
| Sound | Volume, mute, device, and level of each application |
| Notifications | Do-not-disturb, history, actions and links |

Up, Down and Tab move through the controls, Enter activates, and Left and Right change a
slider or expand a notification. Delete dismisses it.

On Home, click the name of the player to switch between players.

## Tray and Bluetooth pairing

Click a tray icon for its action or its menu. In a menu, arrows move, Enter activates, and
Right and Left go in and out of a submenu.

When a device asks to pair, check that the code is the same on both before accepting.

## Notifications

Low ones stay 5 seconds and normal ones 10, unless the application says otherwise. Critical
ones show even in do-not-disturb and stay until dismissed. Hovering one stops the clock. The
history is kept between sessions.

## Files

`rhyven files` opens an ordinary window, and running it again opens another. Its class
is `rhyven-files`, for window rules.

**Nothing it does overwrites a file, and only emptying the trash deletes one for good.**
Delete moves to the trash, and so does whatever Replace puts something else in the place
of. Where a disk has no trash the operation is refused.

### Keys

| Key | Action |
| --- | --- |
| Letters | Filter this folder, ignoring case and accents; the first match is picked |
| Arrows, Home, End | Move; in a list, Left and Right go out of and into folders |
| Enter, double click | Open the folder, or the file with its default application |
| Space | Preview an image or a text file; again to close |
| Backspace | Up one folder, when the filter is empty |
| Alt+Left, Alt+Right, the side buttons of a mouse | Back and forward |
| Ctrl+L | Type or paste a path: from `/`, from `~` or from this folder. A file is shown in its folder |
| Ctrl or Shift + click, Shift + arrows, Ctrl+A | Pick several; so does dragging a box from empty space |
| Ctrl+C, Ctrl+X, Ctrl+V | Copy, cut and paste, here or with another application |
| F2 | Rename |
| Ctrl+Shift+N | New folder |
| Delete | Move to the trash |
| Ctrl+Z | Undo, up to twenty back, until the window closes. There is no redo |
| Ctrl+H | Show or hide hidden files |
| Right click, Menu, Shift+F10 | Everything else that can be done here |
| Escape | Close the preview, then clear the filter; never the window |

### Copying and moving

Dragging moves within a disk and copies to another; hold Ctrl to copy either way. Drop on a
folder, a place in the sidebar, a step of the path, the trash or another application.

When a name is taken the window asks: replace, keep both or skip. Two folders can also be
merged, asking about each file both have. The status line shows the progress and can stop
it. A copy appears once it is complete, so a cancelled one leaves nothing behind, and
moving to another disk removes the original only after its copy is written.

What a window copied is gone when that window closes, unless a clipboard manager keeps it.
Only files on this computer can be pasted.

### Right-click menu

- **Extract Here** and **Compress** need `bsdtar`, from `libarchive`, which `pacman` already
  depends on. They open zip, 7z, rar and tar, and make zip. Archives with a password are
  refused.
- **Properties** shows kind, dates and size, and lets the owner change permissions.
- **Open Terminal Here** opens [your terminal](#default-applications) in the folder.
- On empty space, it also sorts. The same order again turns it round.

### Trash and drives

**Trash**, in the sidebar, gathers the one at home and the one of each mounted disk. Right
click puts things back where they were. Emptying asks first, and deletes exactly what it
counted.

**Devices** lists every drive. Pressing a dimmed one mounts it, and the button at the end of
a mounted one ejects it once everything is written. This needs `gvfs` and `udisks2`; without
them only what is already mounted is listed. Encrypted drives have to be unlocked elsewhere.

**Places** are the folders in `~/.config/user-dirs.dirs`, which `xdg-user-dirs-update`
writes. One that is missing is left out, never created.

### As your file manager

"Files" is in the launcher, and "Show in folder" in a browser opens here unless another file
manager answers first. To open folders with it, choose it under **Folders** in
[Settings](#default-applications). `rhyven files --select FILE...` opens a folder with those
files picked.

A window opens as a grid or a list, and in the order, the last one was left in. Icons are the
ones of your icon theme. A folder shows at most 50,000 entries, and text previews read the
first 64 KiB.

## Themes

```sh
rhyven theme            # open the chooser
rhyven theme list       # list available keys
rhyven theme rose-pine  # select a key
```

The built-ins are `catppuccin`, `rose-pine`, `ayu-dark`, `aura`, `hack-the-box`,
`aurora-x`, `palenight`, `one-dark`, `kanagawa-wave`, `kanagawa-dragon`,
`catppuccin-latte`, `atom-one-light`, and `kanagawa-lotus`.

Overlays that are already open keep the old colors until you reopen them.

### Custom catalogue

A valid `$XDG_CONFIG_HOME/rhyven/themes.json` **replaces the built-in catalogue**;
it is not merged with it. List every theme you want available in that file.
For example:

```json
{
  "my-dark": {
    "displayName": "My Dark",
    "primary": "#cba6f7",
    "on_primary": "#11111b",
    "secondary": "#f9e2af",
    "tertiary": "#89b4fa",
    "error": "#f38ba8",
    "surface": "#1e1e2e",
    "on_surface": "#cdd6f4",
    "surface_variant": "#313244",
    "on_surface_variant": "#a6adc8",
    "outline": "#45475a",
    "hover": "#a6e3a1",
    "shadow": "#11111b"
  }
}
```

All fields are required except `shadow`, which defaults to `surface`.
`displayName` is the visible label; all color values must be `#rrggbb`. `primary`
and `on_primary` color active controls; `secondary` supplies warning, `tertiary`
information, `error` danger, and `hover` hover/success accents. The surface,
text and outline fields supply the corresponding palette roles; `shadow` is the
background. Remaining roles are derived, not additional settings.

Limits: 256 KiB and 64 themes. Text needs a contrast of 4.5:1 against the background,
and themes below that are left out. `rhyven theme list` shows which ones were accepted.

### Sharing the theme with Hyprland

Selecting a theme writes `~/.config/hypr/rhyven.lua`, which is replaced every time. Read
its colors in `hyprland.lua`:

```lua
local ok, theme = pcall(require, "rhyven")
theme = ok and theme or {}

hl.config({
    general = {
        col = {
            active_border = theme.primary or "rgb(cba6f7)",
            inactive_border = theme.outline or "rgb(45475a)",
        },
    },
    misc = {
        background_color = theme.shadow or "rgb(11111b)",
    },
})
```

## Wallpaper

`rhyven wallpaper` shows the images in `~/Wallpapers`, not in its subfolders. To use another
folder, set `RHYVEN_WALLPAPERS_DIR` to its absolute path.

It takes PNG, JPG, WebP, GIF, SVG and BMP up to 64 MiB, and animated ones stay still. The
image covers every monitor and the lock screen. Keep it where it is: only its path is saved.

## Screenshots

`rhyven screenshot` takes all monitors, one, the active window or an area, with a delay of up
to 15 seconds and with or without the cursor. Choose the delay and the cursor first: clicking
a target takes the picture.

It is saved in `~/Pictures/Screenshots/` and copied to the clipboard.

## Lock screen

`rhyven lock` covers every monitor until you type your account's password. Escape clears what
you typed.

It also locks by itself before suspending and after 10 minutes without activity, unless
something such as a video keeps the screen on. Both are in
[Settings](#configuration-files), and need `rhyven` running.

The password is checked by PAM with `/etc/pam.d/rhyven`, or with your system's `login` rules
if that file is missing.

## Power menu

`rhyven powermenu` asks for confirmation before every action.

## Authentication agent

`rhyven polkit` shows the password prompt when an application needs administrator rights. To
use it, start it with your session in place of any other agent:

```lua
hl.exec_cmd("rhyven polkit")
```

Enter accepts and Escape cancels. The request is also cancelled if the dialog loses focus.

> It has been tried by hand with `pkexec` on Hyprland, with the right password and with a wrong
> one. Other applications have had little use yet: please report what fails.

## Where things are kept

| Location | What it is |
| --- | --- |
| `~/.config/rhyven/` | [Configuration files](#configuration-files), and what you last chose: `theme`, `wallpaper`, `files-view` and `files-order` |
| `~/.config/mimeapps.list`, `~/.config/xdg-terminals.list` | Default applications, shared with every desktop |
| `~/.config/hypr/rhyven.lua` | Theme colors for Hyprland |
| `~/.local/state/rhyven/` | Notification history and log |
| `~/.cache/rhyven/` | Thumbnails, up to 128 MiB. Safe to delete |
| `~/Pictures/Screenshots/` | Screenshots |

The first ones follow `XDG_CONFIG_HOME`, `XDG_STATE_HOME` and `XDG_CACHE_HOME` when they are
set.

`./install.sh` installs these, and deleting them uninstalls Rhyven:

- `/usr/local/bin/rhyven`
- `/etc/pam.d/rhyven`
- `/usr/local/share/applications/rhyven-files.desktop`
- `/usr/local/share/dbus-1/services/rhyven.FileManager1.service`

## Troubleshooting

The log is `~/.local/state/rhyven/rhyven.log`. For more detail, start it with
`RHYVEN_LOG_LEVEL=debug rhyven`.

| Problem | Check |
| --- | --- |
| Does not start | The libraries in the [README](../README.md#install) are installed |
| Icons are missing | Symbols Nerd Font is installed |
| No notifications | `rhyven` is running and no other notification server is; do-not-disturb is off |
| A bar module is missing | Its name in `bar.toml`, and whether the hardware or service is there |
| A setting is ignored | The log says which one and why |
| Every setting is ignored | `~/.config/rhyven` is a real folder and yours, not a symbolic link |
| No sound controls | PipeWire and WirePlumber are running |
| No Wi-Fi or Bluetooth | NetworkManager or BlueZ is running |
| Brightness does not change | logind is running and the screen has a backlight |
| Screenshots fail | The program named in the message is installed |
| It does not lock by itself | `rhyven` is running, and the minutes in Settings are not 0 |
| A drive is missing or does not mount | `gvfs` and `udisks2` are installed; an encrypted one is unlocked elsewhere |
| A chosen application is not used | The notice at the top of Settings |
| The authentication agent does not start | Another one is already running |
| A theme of yours is missing | `rhyven theme list`, and the log |
