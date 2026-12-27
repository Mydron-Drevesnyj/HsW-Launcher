# HsW Launcher

A native desktop launcher in development for [He's Waiting (HsW)](https://www.curseforge.com/minecraft/mc-mods/hes-waiting), a Fabric mod for Minecraft Java Edition.

The goal is to let players select a profile and click **Update** to prepare a compatible game installation. Players will then be able to open the standard Minecraft main menu and choose singleplayer or multiplayer.

**Development status** — The macOS prototype runs on Apple Silicon. Windows support is planned. This repository contains the Rust core, the native macOS interface and build scripts. No public game-ready build is available yet.

## What works today

- Local player profiles, Russian and English interfaces, and light and dark themes.
- Java selection, memory limits and a preview of JVM arguments.
- Installation, incremental updates, cancellation and recovery tested with local file sets.
- Dependency planning tested with two real HsW releases and simulated CurseForge catalog responses.

## Next steps

The next milestone is to download and verify the components required by HsW, including Minecraft, Fabric Loader, Fabric API and a compatible Java runtime. Game launch and Microsoft sign-in are planned for later milestones.

## CurseForge integration

HsW Launcher is a free, non-commercial project focused on He's Waiting and a curated list of compatible mods. We plan to use the official CurseForge API to find releases, resolve dependencies and download files where authors permit third-party distribution.

## Platforms

| Platform | Native interface | Status |
| --- | --- | --- |
| macOS 15 or later · Apple Silicon | Swift and AppKit | Prototype |
| Windows 10 and 11 · x64 | C++ | Planned |

The shared Rust core handles settings, profiles, dependency selection and file management.

## Build on Apple Silicon

Use macOS 15 or later, Xcode with Swift 6, Python 3 and stable Rust with the `aarch64-apple-darwin` target. Run these commands from the project root.

```sh
cargo fetch --locked --manifest-path core/Cargo.toml
cargo test --manifest-path core/Cargo.toml --release --locked --offline -- --test-threads=1
bash scripts/build-macos.sh
```

Open `build/build-mac/HsW Launcher.app` in Finder. The build script also writes a ZIP under `dist/`. Use `bash scripts/build-macos.sh --test` for the diagnostic build.

**Prototype limitations** — Update uses synthetic files. The prototype stores local data inside the app bundle. Writing data there invalidates its ad hoc signature. Keep a backup before replacing the app. The separate dependency planning examples require local mod JARs and metadata that are not included in this repository.

## License

See [MIT License](LICENSE) for the project materials licensed under MIT. Third-party software, artwork and trademarks remain subject to their respective owners' terms.
