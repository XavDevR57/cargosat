# CargoSat

CargoSat is a Sega Saturn emulator written in Rust, for Windows, Linux and Android.

- Emulation core with no external dependencies (`crates/core`).
- Lightweight, fast frontend (`crates/app`): software rendering, no GPU required.
- License: GPL-3.0-or-later (see `LICENSE`). Part of the logic is ported from
  Mednafen (GPL-2+) and Ymir (GPL-3).

## What you need

- **A Saturn BIOS** (512 KB file, e.g. `sega_101.bin`, `mpr-17933.bin`).
  It is not included: dump it from your own console.
- Your games as `.cue` + `.bin`, `.iso`, or a single `.bin`. Compressed formats
  (CHD, etc.) are not supported yet.

## Building

Recent stable Rust (tested with 1.93):

```
cargo build --release
```

The executable is `target/release/cargosat` (`cargosat.exe` on Windows).

On Linux, first install: `libasound2-dev libudev-dev libgtk-3-dev pkg-config`
(Debian/Ubuntu package names).

### Android

Requirements: Android SDK + NDK, `cargo install cargo-apk`, then:

```
cargo install cargo-apk
rustup target add aarch64-linux-android armv7-linux-androideabi
cargo-apk build --release -p cargosat --lib
```

Copy the BIOS and your games to
`Android/data/org.cargosat.emu/files/` (reachable over USB) or to `/sdcard/Saturn/`.

## Usage

At startup the **main menu** is shown. It can be driven with the mouse (click, wheel,
right-click = back), the keyboard (arrows, Enter, Escape), a gamepad (D-pad, A = confirm,
B = back) or touch (drag to scroll). In game, **Escape** (or Select/Guide on a gamepad,
or the on-screen MENU button) pauses the game and reopens the menu.

- **Start a game**: built-in file browser (folders, CUE/ISO/BIN discs,
  drives on Windows), recent games, the system file dialog, or booting without a disc
  (BIOS menu). Choosing a 512 KB file registers it as the BIOS.
- **Memory manager (saves)**: boots the BIOS with L held, which opens its system
  settings; "Memory Manager" there lists, copies and deletes the saves of the console
  and of the backup cartridge.
- **Configure the controllers**: set the number of players (1 to 12), then for each
  player choose the gamepad that drives it (automatic, a specific connected gamepad, or
  none for keyboard only) and its bindings. Pick which bindings to show (keyboard or
  gamepad) with Left/Right, then a Saturn button, and press the key or gamepad button you
  want (Escape cancels, Delete clears). "Configure all buttons in a row" walks through all
  13 buttons. Pressed buttons are shown in green, for testing.
- **Options**: region, cartridge and backup cartridge capacity, frame skipping, FPS
  display, volume, fullscreen, touch controls, BIOS.

The console has a single cartridge slot. By default it holds a 32 Mbit backup memory
cartridge for saves, except for the games that need extended RAM (X-Men vs. Street
Fighter, King of Fighters '96, Metal Slug...), which get the 1 or 4 MB RAM cartridge
instead ("Expansion cartridge: Automatic"). The backup cartridge capacity (none, 4, 8, 16
or 32 Mbit) is set in the options; it is unavailable when a RAM cartridge is forced.
Changing cartridges never deletes saves: each capacity has its own file.

You can also run `cargosat game.cue` directly, or drag and drop a game or a BIOS onto
the window. The BIOS is also searched for automatically (executable folder, current
folder, configuration folder) or can be passed with `--bios path/bios.bin`.
The console region is picked automatically from the disc.

During play, moving the mouse (or touching the top-right corner) shows translucent
buttons in the top-right corner: volume down, mute, volume up and fullscreen. The mouse
wheel over them changes the volume. They fade out after a few seconds.

Default controls (player 1, can be changed in the menu):

| Key | Action |
|---|---|
| Arrows | D-pad |
| Enter / Space | Start |
| Z X C | A B C |
| A S D | X Y Z |
| Q / E | L / R |
| Escape | Menu |
| F1 | Start a game |
| F2 | Restart the console |
| F3 | Pause |
| Tab (hold) | Fast forward |
| F10 | Show FPS |
| F11 or Alt+Enter | Fullscreen |

Gamepads (XInput, DirectInput, evdev) are detected automatically. Each gamepad drives one
player: players set to "automatic" take the connected gamepads in connection order, after
the gamepads explicitly chosen for other players. `cargosat --list-gamepads` prints the
detected gamepads and the buttons being pressed (diagnostics). On Android, touch controls
are drawn over the game and drive player 1.

Players 1 and 2 are plugged into the console ports. With 3 to 7 players, a 6Player
multitap is plugged into port 2 (players 2 to 7); with 8 to 12 players, one multitap on
each port (players 1 to 6, then 7 to 12). Only games that support the multitap (for
example Saturn Bomberman, or Guardian Heroes in versus mode) see the extra players.

Saves are written to the configuration folder, `%APPDATA%\cargosat` (Windows) or
`~/.config/cargosat` (Linux): `backup_ram.bin` for the console's internal memory and
`backup_cart_<N>mbit.bin` for the backup cartridge (one file per capacity).

### Configuration (`config.txt`)

Everything can be set from the menu; the file stays readable and can be edited by hand:

```
region = auto        # auto, jp, us, eu
cartridge = auto     # extended RAM: auto (when the game needs it), ram4, ram1, none
backup_cart_mbit = 32  # backup cartridge capacity: none, 4, 8, 16 or 32
frameskip = true     # skip drawing frames when the machine is too slow
volume = 100
players = 4          # 1 to 12 (multitaps beyond 2)
p2_gamepad = auto    # gamepad of player 2: auto, none, or its name ("Name #2" for a 2nd identical one)
p1_key_a = KeyZ                   # keyboard: winit key names (KeyZ, ArrowUp, Enter...)
p1_key_start = Enter,Space        # several inputs separated by commas
p1_pad_up = DPadUp,LeftStickY+    # gamepad: buttons and stick directions
```

## Architecture

| Module | Role |
|---|---|
| `sh2.rs` | 2 × SH-2 (interpreter, DIVU, FRT, WDT, DMAC) |
| `scu.rs` | SCU: interrupts, timers, DMA, DSP |
| `smpc.rs` | SMPC: commands, INTBACK, clock, gamepads |
| `vdp1.rs` | VDP1: sprites, polygons, lines, double framebuffer |
| `vdp2.rs` | VDP2: NBG0-3, RBG0 (rotation), windows, priorities, transparency |
| `cdblock.rs`, `disc.rs` | CD drive (CD block HLE), CUE/ISO/BIN images, CD audio |
| `m68k.rs`, `scsp.rs` | 68EC000 + SCSP (32 voices, FM, envelopes, LFO, timers, DMA) |
| `bus.rs`, `saturn.rs` | Memory map, SCU DMA, per-line scheduler |

Scheduling: both SH-2s advance in 64-cycle slices. The SCSP and the 68k advance one
sample (44.1 kHz) at a time, and the VDP2 is rendered line by line. VDP1 commands are
drawn immediately, with a simulated delay before the end-of-drawing interrupt.

## Known limitations

- The SCSP DSP (reverb and effects) is not emulated: the sound is "dry".
- No emulation of the SH-2 caches (only the cache-as-RAM area is handled) nor of exact
  bus access timings. Very timing-sensitive games may fail.
- ROM cartridges (KOF95, Ultraman) and the modem/Netlink are not supported.
- No compatibility is guaranteed: the emulator has not yet been tested against a real
  game library.

## Tests

```
cargo test --release -p cargosat-core
cargo test --release -p cargosat-core -- --ignored --nocapture   # speed measurement
```
