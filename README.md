# ch57x-keyboard-tool Macro Keyboard Configuration Utility

![GitHub last commit (branch)](https://img.shields.io/github/last-commit/attowDev/ch57x-keyboard-tool-with-gui/master)

<!-- Download buttons -->
## Download

<p align="center">
  <a href="../../releases/latest/download/ch57x-keyboard-tool-1.8.0-windows-x86_64.zip"><img alt="Download for Windows" src="https://img.shields.io/badge/Download-Windows-0078D6?style=for-the-badge&logo=windows&logoColor=white"></a>
  <a href="../../releases/latest/download/ch57x-keyboard-tool-1.8.0-linux-x86_64.tar.gz"><img alt="Download for Linux" src="https://img.shields.io/badge/Download-Linux-FCC624?style=for-the-badge&logo=linux&logoColor=black"></a>
  <br>
  <a href="../../releases/latest"><img alt="All downloads" src="https://img.shields.io/badge/All%20downloads-latest%20release-555555?style=for-the-badge&logo=github"></a>
</p>

Each download contains the graphical configurator (`ch57x-keyboard-gui`), the
command-line tool (`ch57x-keyboard-tool`) and an example mapping.

**Windows**
1. Click **Download for Windows**, then right-click the downloaded `.zip` → **Extract All…**.
2. Install [UsbDk](https://github.com/daynix/UsbDk/releases) once (the `x64` `.msi` file) and
   replug the keyboard with its USB cable.
3. Open the extracted folder and double-click `ch57x-keyboard-gui.exe`.
   If Windows shows "Windows protected your PC", click **More info → Run anyway**
   (the program isn't code-signed).

**Linux**
1. Click **Download for Linux**, then extract it:
   `tar -xzf ch57x-keyboard-tool-*.tar.gz`
2. Start the GUI: `./ch57x-keyboard-gui`. If uploading says "Access denied", start it
   with `sudo -E ./ch57x-keyboard-gui`.

## Table of Contents <!-- omit in toc -->

* [Download](#download)
* [What is this?](#what-is-this)
    * [Supported keyboards](#supported-keyboards)
* [Installation](#installation)
    * [Prebuilt release](#prebuilt-release)
    * [Build it yourself](#build-it-yourself)
* [Graphical configurator (Linux & Windows)](#graphical-configurator-linux--windows)
* [Usage](#usage)
    * [Commands and options](#commands-and-options)
    * [Validate the config file](#validate-the-config-file)
    * [Upload the config to the keyboard](#upload-the-config-to-the-keyboard)
    * [Change LED configuration](#change-led-configuration)
    * [Windows / PowerShell](#windows--powershell)
* [FAQ](#faq)
    * [How to do … on key press?](#how-to-do--on-key-press)
    * [Can you implement … feature?](#can-you-implement--feature)
* [Notes](#notes)
    * [Number of layers](#number-of-layers)
    * [Custom keyboard layouts](#custom-keyboard-layouts)
    * [3x1 keys + 1 knob keyboard limitations](#3x1-keys--1-knob-keyboard-limitations)
    * [Key name aliases](#key-name-aliases)
* [Diagnostics](#diagnostics)
    * [How to find and list connected USB devices](#how-to-find-and-list-connected-usb-devices)
        * [Linux](#linux)
        * [Windows](#windows)
    * [Monitoring generated keyboard and mouse events](#monitoring-generated-keyboard-and-mouse-events)
* [Supported macro keyboards](#supported-macro-keyboards)
    * [Photos of supported keyboards](#photos-of-supported-keyboards)

## What is this?

This keyboard configuration utility is for programming small keyboards, such as the one shown below:

![Picture of keyboard-12-2](doc/keyboard-12-2.png)

Such macro keyboards are popular on AliExpress, and sellers often include software for programming, but:
* It requires Windows
* It is very ugly and inconvenient
* It can only program one key at a time
* It does not expose all keyboard features

There are several modifications of such keyboards with different numbers of buttons and knobs (see the [photos of supported keyboards](#photos-of-supported-keyboards)) and with/without Bluetooth.

Both wired and wireless keyboards are supported.
⚠️ However, the keyboard must be connected to the computer with a USB cable when programming.

### Supported keyboards

This utility has been reported to work with:
* 3×4 with 2 knobs (Bluetooth version)
* 3×3 with 2 knobs
* 3x2 with 1 knob
* 3x1 with 1 knob with [limitations](#3x1-keys--1-knob-keyboard-limitations)
* 4x1 without knobs

Keyboard with following vendor/product IDs are supported: `1189:8890`, `1189:8840`, `1189:8842` (hexadecimal).

For more details, refer to the [Supported Macro Keyboards](#supported-macro-keyboards) section.

## Installation

There are two ways to download the keyboard utility: getting a prebuilt release or building it yourself.

### Prebuilt release

Simply download the [latest release from GitHub](https://github.com/kriomant/ch57x-keyboard-tool/releases).

### Or build it yourself

1. Install the *cargo* utility using [rustup](https://rustup.rs/):
    * Linux: `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh`
    * Windows: Download and run [rustup-init.exe](https://win.rustup.rs/)
2. Execute `cargo install ch57x-keyboard-tool`.

### If you are on Windows

Install [USBDK](https://github.com/daynix/UsbDk/releases).

## Graphical configurator (Linux & Windows)

Besides the command-line tool there is a GUI, `ch57x-keyboard-gui`, built with
[egui](https://github.com/emilk/egui). It uses the same YAML format, parser and
USB code, so files are interchangeable between the two.

* Pick a layout preset or open an existing `.yaml` mapping.
* See the keyboard as it lies on your desk (orientation aware) and click a key
  or a knob action to edit it.
* Type an action directly, or build it with the modifier / key / media / mouse
  helpers. Invalid actions are outlined in red as you type.
* Add, duplicate and remove layers.
* Validate and **upload** to the keyboard, set LED modes, scan for connected
  keyboards, and override USB IDs if needed.
* Save back to YAML (also usable with `ch57x-keyboard-tool upload`).
* **Read from keyboard**: loads what is currently programmed into the editor
  (ch57x-1 keyboards, USB `1189:8840` / `8842` family). Save it to keep a backup.
* **Test keys**: press a key or turn a knob on the pad and the matching key
  lights up on screen (switching to its layer if needed).
* **Debug window**:
  * *Input monitor* lists every event with time, decoded action and matched key.
    Source *This window* needs no setup; it sees regular keys, and on Windows also
    the keyboard's media keys (via Raw Input); source
    *USB raw HID* reads reports straight from the keyboard (raw bytes, media
    keys, mouse actions, knobs). While it runs the keyboard does not type into
    the OS.
  * *Packets* shows the exact bytes an upload would send, per binding, without
    touching the device, and the raw answers of the last read from the keyboard.

### Getting the GUI

#### Prebuilt release

Download the archive for your platform from this repository's
[releases page](../../releases) and unpack it. It contains both `ch57x-keyboard-gui`
and the command-line `ch57x-keyboard-tool`. The Linux build is made on the current
Ubuntu LTS and needs a similarly recent distribution; on older systems build it
from source.

#### Building from source

You need Rust **1.88 or newer**, installed with [rustup](https://rustup.rs). Distribution
packages of Rust are often too old for this project (it uses the 2024 edition):

```sh
rustup update stable
cargo --version        # must print 1.88 or newer
```

Install the build dependencies:

```sh
# Debian / Ubuntu
sudo apt-get install build-essential pkg-config libusb-1.0-0-dev libudev-dev libxkbcommon-dev \
  libwayland-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libgl1-mesa-dev

# Fedora
sudo dnf install gcc pkgconf-pkg-config libusb1-devel systemd-devel libxkbcommon-devel \
  wayland-devel libxcb-devel mesa-libGL-devel

# Arch and derivatives
sudo pacman -S --needed base-devel libusb libxkbcommon wayland libxcb mesa
```

On **Windows**, install the Visual Studio Build Tools with the
"Desktop development with C++" workload (rustup offers to do this); nothing else is needed.

Then clone this repository and build:

```sh
git clone <URL of this repository>
cd ch57x-keyboard-tool
cargo build --release
```

This builds both programs into `target/release/`:
`ch57x-keyboard-gui` and `ch57x-keyboard-tool` (`.exe` on Windows).
To build only the command-line tool, without any GUI dependencies, use
`cargo build --release --no-default-features`.

#### Cross-compiling the Windows version on Linux

```sh
rustup target add x86_64-pc-windows-gnu
sudo apt-get install gcc-mingw-w64-x86-64     # Arch: mingw-w64-gcc, Fedora: mingw64-gcc
RUSTFLAGS="-C target-feature=+crt-static" \
  cargo build --release --target x86_64-pc-windows-gnu
```

The `.exe` files appear in `target/x86_64-pc-windows-gnu/release/`. Thanks to
`+crt-static` they don't need any extra DLLs; copy `ch57x-keyboard-gui.exe` (and
`ch57x-keyboard-tool.exe` if you want the CLI) to the Windows machine.

### Running the GUI

The keyboard must be connected **with a USB cable** to be programmed or read, even if
it also works over Bluetooth.

**Linux**

```sh
./target/release/ch57x-keyboard-gui                 # start with an empty mapping
./target/release/ch57x-keyboard-gui my-mapping.yaml # open a mapping file
```

If uploading or reading fails with "Access denied (insufficient permissions)", your
user may not access the USB device directly. Start the GUI with `sudo -E`
(`-E` keeps your desktop session's environment so the window can open, also on Wayland):

```sh
sudo -E ./target/release/ch57x-keyboard-gui
```

**Windows**

1. Install [UsbDk](https://github.com/daynix/UsbDk/releases) once (pick the `x64` `.msi`)
   and replug the keyboard. Without it the keyboard is not found.
2. Double-click `ch57x-keyboard-gui.exe`, or drag a `.yaml` mapping file onto it to
   open that file.

The window needs OpenGL 2.0 or newer, which every normal graphics driver provides
(virtual machines without 3D acceleration may fail to open it).

**First steps**

1. **File → New** and pick your layout, or **⬇ Read from keyboard** to load what is
   programmed now (ch57x-1 keyboards), or **File → Open…** for an existing mapping.
2. Choose the **Model** in the left panel (use **🔍 Scan devices** if unsure).
3. Click keys and knob actions and edit them on the right.
4. **✔ Validate**, then **⬆ Upload to keyboard**, and **File → Save** to keep the mapping.

### Troubleshooting

| Problem | Fix |
|---|---|
| "CH57x keyboard device not found" | Connect the keyboard by cable. On Windows install UsbDk and replug. Check **🔍 Scan devices**. |
| "Access denied" on Linux | Run with `sudo -E` (see above). |
| "Several different models …" | Select the model in the left panel instead of *Auto-detect*. |
| Key test shows nothing for media keys on Linux | Desktops keep media keys and some shortcuts for themselves; use **🐞 Debug → Input monitor → USB raw HID**. |
| Need details for a bug report | Start from a terminal with `RUST_LOG=debug` (Linux) and copy the **Log** panel and **🐞 Debug** lists. |

## Usage

1. Connect the keyboard to the computer with a USB cable.
2. Study [available actions](doc/actions.md).
2. Create a configuration file based on the provided [example-mapping.yaml](example-mapping.yaml).
3. Validate the configuration file.
4. Upload the configuration to the keyboard.
5. Done! 🎉

### Create configuration file

Edit existing `example-mapping.yaml` or (better) save modified copy under different name.

Example config file has extensive documentation inside.

You may also get list of supported key names using:

```sh
./ch57x-keyboard-tool show-keys
```

### Read the current mapping from the keyboard

Keyboards of the `ch57x-1` model (USB `1189:8840` / `8842` family) can report
what is programmed into them:

```sh
./ch57x-keyboard-tool read > current.yaml
./ch57x-keyboard-tool read --layout 3x4 > current.yaml   # if the guessed layout is wrong
```

The keyboard only reports the number of keys, so rows/columns are guessed
(6 → 2×3, 9 → 3×3, 12 → 3×4, 15 → 3×5). The `ch57x-2` (`1189:8890`) model doesn't
support reading; use the GUI key tester to find out what each key does instead.
The read protocol was reverse-engineered by
[kamaaina/macropad_tool](https://github.com/kamaaina/macropad_tool).

### Validate the config file

```sh
./ch57x-keyboard-tool validate your-config.yaml
```

### Upload the config to the keyboard

```sh
./ch57x-keyboard-tool upload your-config.yaml
```

### Permissions on Linux

Use 'sudo' if you get 'Access denied (insufficient permissions)':

```sh
sudo ./ch57x-keyboard-tool upload your-config.yaml
```

Alternatively, you may configure *udev* to give all users permission to program keyboard:

Create file */etc/udev/rules.d/50-usb-macrokeyboard.rules* with content:
```
SUBSYSTEM=="usb", ATTR{idVendor}=="1189", ATTR{idProduct}=="8890", TAG+="uaccess"
```

Reload udev configuration
```sh
sudo udevadm control --reload
sudo udevadm trigger
```

### Change LED configuration

If your keyboard supports it, you can change the LED configuration.

**Note:** LED command arguments are model-specific. Different keyboard models have different LED capabilities.

#### 0x8840 and 0x8842

Syntax: `./ch57x-keyboard-tool led <layer> <mode>...`

Modes:
- *off* - LEDs off
- *backlight <color>* - backlight always on with color
- *shock <color>* - no backlight, shock effect with color when key pressed
- *shock2 <color>* - no backlight, shock2 effect with color when key pressed
- *press <color>* - no backlight, light up key with color when pressed

Supported key colors: *red*, *orange*, *yellow*, *green*, *cyan*, *blue*, *purple*.
Backlight additionally supports *white*.

#### 0x8890

Set the LED to the first mode (likely "Steady on")

```sh
./ch57x-keyboard-tool led 1
```

## FAQ

### How to do ... on key press?

A common question/request is about automation, such as "How to run a script?", "emulate several keys", or "how to trigger an action with a key press?"

This tool does just one job: **writes your key bindings into the keyboard** and then exits.
It does not listen for key presses.
Automation based on key presses is not within the scope of this utility tool.

If you seek any automation, use third-party automation tools like [BetterTouchTool](https://folivora.ai/).

1. Choose a chord you do not usually use (like `alt-ctrl-shift-1`).
2. Assign the chord to a key.
3. Use a third-party automation tool to listen for this chord and have it perform the desired action.
4. Done! 🎉

### Can you implement ... feature?

I don't have detailed datasheet for these keyboards. So I can say whether something can implemented until you show me any software that can do it. Then it is teoretically possible to replicate behavior.

However, doing it requires either exact keyboard model in my hands or you to performa reverse engeneering.

## Notes

### Number of layers

All keyboards I have seen have three layers (three key configurations which may be switched).
However, if your keyboard does not support layer switching, just keep a single layer in the configuration file.

### Custom keyboard layouts

Note that you specify key to emulate press for, not character which is produced by pressing it.
So if you use a custom keyboard layout, like [Dvorak](https://en.wikipedia.org/wiki/Dvorak_keyboard_layout), you have to see how required key is labelled in QWERTY layout.

### 3x1 keys + 1 knob keyboard limitations

This modification does support key modifiers (like `ctrl-`, `alt-`, and `cmd-`) for the first key in sequence only.

So, you can use: `ctrl-alt-del,1,2`, but not `ctrl-alt-del,alt-1,2`.

### Key name aliases

Some keys have two names; you may use them interchangeably.

| Key       | Name  | Alias |
| --------- | ----- | ----- |
| Windows   | `win` | `cmd` |
| Alt       | `alt` | `opt` |

### Commands and options

```sh
ch57x-keyboard-tool [OPTIONS] <COMMAND>
```

Commands and their descriptions:

| Command                | Description                                               |
| ---------------------- | --------------------------------------------------------- |
| `show-keys`            | Display a list of all supported keys and modifiers        |
| `validate`             | Validate key mappings config from stdin                   |
| `upload`               | Upload key mappings from stdin to the device              |
| `led`                  | Configure LED backlight (model-specific arguments)        |
| `help`, `-h`, `--help` | Print this message or the help of the given subcommand(s) |

Advanced options, you don't have to use this normally:

| Option                      | Description                 | Notes            |
| --------------------------- | --------------------------- | ---------------- |
| `--vendor-id <VENDOR_ID>`   | Vendor ID of the keyboard   | Default: `4489`  |
| `--product-id <PRODUCT_ID>` | Product ID of the keyboard  | Default: `34960` |
| `--address <ADDRESS>`       | Address of the keyboard     |                  |

**⚠️ The ability to override the vendor/product ID does not mean that you can use this utility to program arbitrary keyboards!**

## Diagnostics

When reporting an issue, please include diagnostics such as the list of attached USB devices and the output of the `keyboard` and `mouse` monitoring tools.

### How to find and list connected USB devices

#### Linux

```sh
lsusb -v
```

#### Windows

```powershell
Get-PnpDevice | Where-Object { $_.Class -eq 'USB' } | Format-Table Name, DeviceID, Manufacturer, Status, Description -AutoSize
```

### Monitoring generated keyboard and mouse events

The simplest and cross-platform way to monitor keyboard and mouse events is using the `keyboard` and `mouse` Python modules.

Monitoring keyboard:

```sh
pip3 install keyboard
sudo python3 -m keyboard
```

Monitoring mouse:

```sh
git clone https://github.com/boppreh/mouse
cd mouse
python3 -m mouse
```

## Supported macro keyboards

* Product ID: 0x8890, 0x8840
    * Vendor ID: 0x1189  (Trisat Industrial Co., Ltd.)
    * [amazon.co.jp/dp/B0CF5L8HP3](https://www.amazon.co.jp/dp/B0CF5L8HP3)

### Photos of supported keyboards

| Kind              | Photo
|-------------------|----------------------------------------
| 3x2 with 1 knob   | ![keyboard-6-1](doc/keyboard-6-1.png)
| 3x2 with 1 knob   | ![keyboard-6-1](doc/keyboard-6-1a.png)
| 3x1 with 1 knob   | ![keyboard-3-1](doc/keyboard-3-1.jpg)
| 3×3 with 2 knobs  | ![keyboard-12-2](doc/keyboard-12-2.png)
| 4x3 with 3 knobs  | ![keyboard-4-3](doc/keyboard-4-3.png)
| 4×1 without knobs | ![keyboard-4-1](doc/keyboard-4-1.png)
| 5×3 with 3 knobs  | ![keyboard-15-3](doc/keyboard-15-3.png)
