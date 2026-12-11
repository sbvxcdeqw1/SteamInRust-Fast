# SteamInRust Fast

[Русская версия](README.ru.md)

SteamInRust Fast is a Rust desktop client for browsing your Steam library, the store and the Community Market. Fast is a fork of [SteamInRust](https://github.com/madonchik123/SteamInRust) based on version 0.18.0. Valve does not maintain or endorse it.

## Download for Windows

Get the installer or the portable ZIP from [Fast releases](https://github.com/sbvxcdeqw1/SteamInRust-Fast/releases/latest). For the portable build, extract the entire ZIP into one folder and open `steam-rs.exe`.

The installer creates a Start menu shortcut. The desktop shortcut is selected by default. To uninstall, use Windows **Settings → Apps → Installed apps** and look for **SteamInRust**.

## Features in Fast

- Hover over a price in the store or Community Market for an approximate RUB and USD conversion.
- Hover over a game in the store for its review breakdown.
- Click the mouse wheel to start vertical auto-scroll. On Windows it continues while the cursor is outside the window. Press Esc or click the wheel again to stop.

## Run from source

On Windows, install Rust, MinGW-w64 and CMake. Then run the following from the repository root to open the demo with sample data.

```sh
cargo run --locked -p steam-rs -- --demo
```

The upstream copyright notice and MIT license are in [LICENSE](LICENSE).
