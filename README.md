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

Requirements: Android SDK + NDK, then:

```
cargo install cargo-apk
rustup target add aarch64-linux-android armv7-linux-androideabi
cargo-apk build --release -p cargosat --lib
```

Copy the BIOS and your games to
`Android/data/org.cargosat.emu/files/` (reachable over USB) or to `/sdcard/Saturn/`.

## User guide

### First start

1. Start `cargosat`. The **main menu** appears.
2. If the menu says "BIOS not found", open **Start a game**, browse to your BIOS file
   (512 KB) and select it, or drag and drop it onto the window. It is remembered.
   The BIOS is also found automatically when it sits next to the executable, in the
   current folder or in the configuration folder, or with `--bios path/bios.bin`.
3. Open **Start a game** and choose a game (`.cue`, `.iso` or `.bin`). The console
   region is picked automatically from the disc.

You can also start a game directly with `cargosat game.cue`, or drag and drop a game
onto the window.

### The menus

The menus work with the mouse (click, wheel, right-click = back), the keyboard (arrows,
Enter, Escape), a gamepad (D-pad, A = confirm, B = back) or touch (drag to scroll).
Settings shown as `< value >` change with Left/Right or Enter.

- **Start a game**: built-in file browser (folders, CUE/ISO/BIN discs, drives on
  Windows), recent games, the system file dialog, or booting without a disc (BIOS
  menu: CD player, settings). Choosing a 512 KB file registers it as the BIOS.
- **System settings (saves)**: boots the BIOS with L held, which opens its "System
  Settings" screen. Choose **Memory Manager** there to list, copy or delete the saves
  of the console and of the backup cartridge (see [Saves](#saves)).
- **Configure the controllers**: number of players, gamepads and bindings (see
  [Controllers](#controllers)).
- **Options**: console region, cartridges, frame skipping, FPS display, interlaced
  modes, volume, fullscreen, touch controls, BIOS.
- **Resume game** / **Reset the console**: shown while a game is running.

### Playing

- **Escape** (or Select/Guide on a gamepad, or the on-screen MENU button) pauses the
  game and opens the menu; Escape again resumes it.
- Moving the mouse (or touching the top-right corner) shows translucent buttons in the
  top-right corner: volume down, mute, volume up and fullscreen. The mouse wheel over
  them changes the volume. They fade out after a few seconds.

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

The Saturn pad keys above are player 1's defaults; they can be changed in the menu.

### Controllers

Gamepads (XInput, DirectInput, evdev) are detected automatically. In **Configure the
controllers**:

1. Set the **number of players** (1 to 12).
2. Choose a **player**, then the **gamepad** that drives it: automatic, a specific
   connected gamepad, or none (keyboard only). Each gamepad drives a single player;
   players set to automatic take the remaining gamepads in connection order.
3. **Bindings shown** switches between the keyboard and gamepad bindings of that player.
   It follows the player's controller automatically (gamepad when one is assigned and
   connected, keyboard otherwise) and can still be changed by hand.
4. Select a Saturn button and press the key or gamepad button you want (Escape
   cancels, Delete clears). "Configure all buttons in a row" walks through all 13
   buttons. Pressed buttons are shown in green, for testing.

Players 1 and 2 are plugged into the console ports. With 3 to 7 players, a 6Player
multitap is plugged into port 2 (players 2 to 7); with 8 to 12 players, one multitap on
each port (players 1 to 6, then 7 to 12). Only games that support the multitap (for
example Saturn Bomberman, or Guardian Heroes in versus mode) see the extra players.

`cargosat --list-gamepads` prints the detected gamepads and the buttons being pressed
(diagnostics). On Android, touch controls are drawn over the game and drive player 1.

### Saves

Games save to the Saturn's backup memory, exactly as on the real console:

- **Internal memory** (32 KB) is always present.
- A **backup cartridge** adds 4, 8, 16 or 32 Mbit (512 KB to 4 MB). Games and the BIOS
  memory manager show it as "Cartridge Memory".

The console has a single cartridge slot, shared with the extended RAM cartridges some
games need. Two settings in **Options** decide what goes in the slot when a game starts:

| Expansion cartridge | Backup cartridge | Slot contents |
|---|---|---|
| Automatic (default) | 32 Mbit (default) or another capacity | RAM for the games that need it (X-Men vs. Street Fighter, King of Fighters '96, Metal Slug...), the backup cartridge for all the others |
| Automatic | None | RAM for the games that need it, empty otherwise |
| None | a capacity | Always the backup cartridge |
| None | None | Empty: internal memory only |
| 4 MB RAM or 1 MB RAM | unavailable ("Internal memory only") | Always that RAM cartridge |

Settings take effect the next time a game is started.

**Changing cartridges never deletes saves.** Each capacity is a separate cartridge with
its own file; choosing another capacity, None, or a RAM cartridge only takes it out of
the slot, and its saves come back when it is inserted again. The line under the setting
says whether the chosen cartridge already holds saves or is new and empty.

To move saves between the internal memory and the cartridge, or delete them, use
**System settings (saves)** in the main menu, then **Memory Manager**.

**Where the files are**: in the configuration folder.

| System | Folder |
|---|---|
| Windows | `%APPDATA%\cargosat` (`C:\Users\<name>\AppData\Roaming\cargosat`) |
| Linux | `~/.config/cargosat` (or `$XDG_CONFIG_HOME/cargosat`) |
| Android | the application's internal data folder |

| File | Contents |
|---|---|
| `backup_ram.bin` | Internal memory |
| `backup_cart_<N>mbit.bin` | Backup cartridge of N Mbit, created at its first save |
| `config.txt` | Settings |

Saves are written to disk at most 3 seconds after the game saves, and when changing
games or quitting. To back up your saves, copy these files while CargoSat is closed.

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
| `cart.rs` | Cartridge slot: extended RAM, backup memory |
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
