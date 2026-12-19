OP AutoClicker

A fast, lightweight and good-looking autoclicker for Windows, written in Rust.

OP AutoClicker

Features
1 to 2000 clicks per second, adjustable with a slider or by typing the value
Left or right mouse button
Global hotkey (default F6) that works even inside games, and you can rebind it to almost any key
Live click counter and clicks/s readout
Modern "glass" interface built with egui
Low CPU usage: no busy-waiting, clicks are sent in batches with Win32 SendInput
Your settings (speed, button, hotkey) are saved between launches
Single .exe, no installer, no dependencies
Download

Grab the latest .exe from the Releases page and run it.

Windows SmartScreen or your antivirus may warn about the file, because it is an unsigned program that simulates mouse clicks. You can build it yourself from source if you prefer.

Usage
Choose the click speed and the mouse button.
Press the hotkey (F6 by default) or the START button.
Press the hotkey again to stop.

To change the hotkey, click Change and press the new key (Esc cancels).

Build from source

You need Rust and the Visual Studio Build Tools (Windows SDK).

git clone https://github.com/YOUR_USERNAME/op-autoclicker.git
cd op-autoclicker
cargo build --release

The executable is created in target/release/.

Disclaimer

This tool is meant for legitimate uses (testing, accessibility, single-player games, idle games...). Many online games forbid autoclickers and may ban you for using one. You use it at your own risk.
