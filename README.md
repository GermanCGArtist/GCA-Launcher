# GCA Launcher

<img src="assets/gca-launcher.png" width="112" alt="GCA Launcher logo">

A native desktop launcher for GermanCGArtist’s GitHub apps. The library starts with **Dürer**, **Stage**, and **Mods und Bots**. The Rust interface uses the same eframe/egui theme and terminal controls as [Mods und Bots](https://github.com/GermanCGArtist/modsundbots).

## Run

Download a prebuilt archive from [GitHub Releases](https://github.com/GermanCGArtist/GCA-Launcher/releases). Extract it and open the executable or macOS app bundle.

To build from source, install [Rust](https://rustup.rs/) and run this from the checkout:

```sh
cargo run --locked
```

The launcher targets macOS, Windows, and Linux. Linux builds may require the development packages for your window system and graphics stack.

## Project icons

The launcher matches project logos by GitHub repository name for Dürer, GCA Launcher, Liskov, Liskov Extras, Manhattan, Manhattan Fleet Server, Mods und Bots, Neurath, Stage, and Vitruvius. Original PNG and Blender icon resources are kept in [`icons/`](icons/).

## Launcher updates

Select **Check launcher updates**, then **Install launcher** when a newer stable release is available. The launcher downloads the ZIP for your current platform directly from GitHub and verifies its SHA-256 checksum. Close and reopen the launcher after installation. Keep the launcher in a writable folder so it can replace its own executable or app bundle.

Release archives include the launcher’s application code and Rust dependencies. They require the host operating system’s desktop and graphics runtime. The Windows build links the C runtime statically. Linux builds target the Ubuntu 24.04 system ABI and use the desktop’s X11 or Wayland and OpenGL libraries.

## Manage apps

1. Select an app or add a public repository by entering its GitHub URL or `owner/repository`.
2. Check the latest stable release. The launcher suggests the standard archive for your OS and CPU and keeps the variant you installed, such as Stage with NVIDIA OptiX. You can also choose an archive yourself.
3. Install or update with the selected archive, then use its **Launch** button. Dürer exposes both the viewer and the command-line executable.
4. Close the app, then use **Uninstall** to remove a managed installation. Once uninstalled, you can remove the repository from the library too.

The launcher supports ZIP, TAR.GZ, and TGZ release assets. Archives need regular files and directories, with executable permissions for Unix binaries. Native macOS app bundles and Windows executables are recognized automatically. Private repositories, source-only releases, and platform-specific installers are outside the current scope.

Downloads and library metadata are stored in the user's local application data directory. Updates extract into a new directory before switching the installed version. The launcher verifies every download against the SHA-256 digest from GitHub, or against a matching `.sha256` asset, and refuses releases that have neither.

## License

[MIT](LICENSE). The theme is reused from Mods und Bots under the same license.
