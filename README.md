# godepot

Build **custom, stripped Godot export templates** from a TOML config.

Stock templates ship the whole engine. This tool keeps only what your game needs.

## Install

Rust 1.85+. Then:

```bash
cargo install --path .
```

## Quick start

1. Copy `configs/example.toml` next to your `project.godot` as `godepot.toml`
2. Edit `name`, `godot`, `platforms`, features and modules
3. From the game directory:

```bash
godepot doctor
godepot build --platforms windows
```

Templates land in `export_templates/`. Point Godot at them under **Project → Export → Custom Template** (editor version must match).

## Commands

| Command | Purpose |
|---------|---------|
| `list` | Show local / workspace configs |
| `doctor` | Check git, compiler, SCons |
| `plan` | Resolve version + print profile (no compile) |
| `profile` | Write `custom.py` and stop |
| `build` | Check out the engine and compile |

```bash
godepot build --platforms windows,linux -j 16
godepot build --platforms windows,linux --via-wsl   # Linux templates via WSL on Windows
godepot build --release-only --dry-run
```

Config arg is optional: walks up for `godepot.toml`, or takes a path / workspace name.

## Config

```toml
name = "my_game"
godot = "4.7.1-stable"           # or "4.7" or "latest"
platforms = ["windows", "linux"]
arch = "x86_64"

[build]
optimize = "size_extra"
lto = "full"
targets = ["release", "debug"]

[features]
disable_3d = true
vulkan = false

[modules]
# Allowlist — everything else is disabled
enabled = ["gdscript", "godot_physics_2d", "text_server_fb", "freetype", "svg"]
```

Always keep a text server (`text_server_fb` or `text_server_adv`), `freetype`, and `svg` if you use the default theme. See `configs/example.toml` for more.

## Prerequisites

**Windows:** VS 2022 (C++ desktop workload), Python + SCons, Git. Optional: WSL for Linux templates.

**Linux:** build-essential/scons/pkg-config plus X11, GL, Wayland, ALSA/Pulse, yasm, git.

First build clones Godot into a shared cache (`%LOCALAPPDATA%/godepot` or `~/.cache/godepot`) and can take a while.

## Workspace mode

Multiple games in one checkout: put configs in `configs/*.toml`, outputs go to `out/<name>/`.

```bash
godepot list
godepot build my_game --platforms windows
```
