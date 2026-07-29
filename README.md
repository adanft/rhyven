# Wayface

Minimal GPU-rendered Wayland launcher written in Rust without third-party Rust crates.

## Current behaviour

- Opens a transparent, full-output `wlr-layer-shell` surface.
- Draws only a `#181825` `488 × 548` panel with a `12px` corner radius and a `2px` `#45475a` border at its center using EGL and OpenGL ES 2.
- Closes when a pointer button is pressed outside that square.

The transparent full-output surface is intentional: a 488×548 surface cannot receive clicks outside its own bounds in Wayland. It lets the application implement reliable outside-click dismissal without global input capture.
The layer surface uses an exclusive zone of `-1`, so the panel is centered against the full physical output and may overlap a top bar.

## Architecture

```text
app       Wayland lifecycle and outside-click policy
platform  Small FFI boundary for libwayland-client and wlr-layer-shell
render    EGL/OpenGL ES 2 surface and drawing
ui        Reusable RoundedRect primitive, panel layout, and hit testing
```

`platform::wayland` is the only module allowed to know Wayland request opcodes and C ABI details. The rendering backend is independent from Wayland event handling, while `ui` owns visual geometry and hit testing. `RoundedRect` supports per-corner radii, RGBA fill, an optional border, and antialias softness; it is suitable for panels, cards, buttons, and inputs.

## Requirements

- Rust toolchain
- A Wayland session with `wlr-layer-shell` (Hyprland provides it)
- System libraries: `wayland-client`, `wayland-egl`, `EGL`, and `GLESv2`

On Arch these are supplied by the `wayland`, `libglvnd`, and Mesa driver packages.

## Run

```sh
cargo run
```

Run it inside an active Wayland session, not from a plain TTY.
