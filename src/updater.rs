use std::{fs, path::Path};

use anyhow::{Context, Result, bail, ensure};
use reqwest::blocking::Client;

use crate::releases::{self, App, Release};

const WORK_PREFIX: &str = ".gca-update-";

fn version(tag: &str) -> Option<(u64, u64, u64)> {
    let mut parts = tag.strip_prefix('v').unwrap_or(tag).split('.');
    let result = (
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    );
    parts.next().is_none().then_some(result)
}

fn archive_name() -> String {
    format!(
        "GCA-Launcher-{}-{}.zip",
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

pub fn check(client: &Client) -> Result<Option<Release>> {
    let app = App::parse("GermanCGArtist/GCA-Launcher")?;
    let release = releases::latest(client, &app)?.context("No launcher release found on GitHub")?;
    let latest =
        version(&release.tag_name).context("The launcher release has an invalid version")?;
    let current = version(env!("CARGO_PKG_VERSION")).expect("stable launcher package version");
    if latest <= current {
        return Ok(None);
    }
    ensure!(
        release.choices().any(|asset| asset.name == archive_name()),
        "The latest launcher release has no package for this platform"
    );
    Ok(Some(release))
}

pub fn install(client: &Client, release: &Release, progress: impl Fn(f32)) -> Result<()> {
    ensure!(
        !cfg!(debug_assertions),
        "Install the packaged launcher from GitHub to use in-app updates"
    );
    let executable = std::env::current_exe().context("Could not locate the running launcher")?;
    install_at(client, release, progress, &executable)
}

fn installation(executable: &Path) -> Result<&Path> {
    if cfg!(target_os = "macos") {
        executable
            .ancestors()
            .find(|path| path.extension().is_some_and(|ext| ext == "app"))
            .context("Open the launcher from its extracted macOS app bundle to update it")
    } else {
        Ok(executable)
    }
}

/// Removes the previous launcher, which Windows keeps locked until it closes.
pub fn remove_finished_updates() {
    if let Ok(executable) = std::env::current_exe()
        && let Ok(installed) = installation(&executable)
        && let Some(parent) = installed.parent()
    {
        remove_work_directories(parent);
    }
}

fn remove_work_directories(parent: &Path) {
    for entry in fs::read_dir(parent).into_iter().flatten().flatten() {
        let path = entry.path();
        let ours = entry.file_name().to_string_lossy().starts_with(WORK_PREFIX)
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
            && fs::read_dir(&path).is_ok_and(|mut entries| {
                entries.all(|entry| {
                    entry.is_ok_and(|entry| {
                        ["incoming", "previous"]
                            .iter()
                            .any(|name| entry.file_name() == *name)
                    })
                })
            });
        if ours {
            let _ = fs::remove_dir_all(path);
        }
    }
}

fn install_at(
    client: &Client,
    release: &Release,
    progress: impl Fn(f32),
    executable: &Path,
) -> Result<()> {
    let asset = release
        .choices()
        .find(|asset| asset.name == archive_name())
        .context("The launcher update archive is missing")?;

    let installed = installation(executable)?;
    let packaged = if cfg!(target_os = "macos") {
        "GCA Launcher.app"
    } else if cfg!(target_os = "windows") {
        "gca-launcher.exe"
    } else {
        "gca-launcher"
    };

    let parent = installed
        .parent()
        .context("Missing launcher install directory")?;
    let work = tempfile::Builder::new()
        .prefix(WORK_PREFIX)
        .tempdir_in(parent)
        .context("The launcher directory must be writable. Move the app to a writable folder.")?;
    let incoming = work.path().join("incoming");
    fs::create_dir(&incoming)?;
    releases::download_and_unpack(client, release, asset, &incoming, progress)?;
    let next = incoming.join(packaged);
    if cfg!(target_os = "macos") {
        ensure!(
            next.join("Contents/MacOS/gca-launcher").is_file(),
            "Invalid macOS launcher bundle"
        );
        let status = std::process::Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict"])
            .arg(&next)
            .status()?;
        ensure!(
            status.success(),
            "The downloaded launcher failed code signature verification"
        );
    } else {
        ensure!(next.is_file(), "The archive does not contain the launcher");
    }

    let previous = work.path().join("previous");
    if let Err(error) = replace(installed, &next, &previous) {
        if previous.exists() {
            let kept = work.keep();
            bail!(
                "{error:#}. The previous launcher is in {}",
                kept.join("previous").display()
            );
        }
        return Err(error);
    }
    Ok(())
}

fn replace(installed: &Path, next: &Path, previous: &Path) -> Result<()> {
    fs::rename(installed, previous).context("Could not move the existing launcher")?;
    if let Err(error) = fs::rename(next, installed) {
        fs::rename(previous, installed).context("Could not restore the previous launcher")?;
        return Err(error).context("Could not install the new launcher");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_release_components_numerically() {
        assert!(version("v0.10.0") > version("0.9.9"));
        assert_eq!(version("v0.10.0-beta.1"), None);
    }

    #[test]
    #[ignore = "downloads the public GitHub launcher release"]
    fn installs_the_official_release_into_a_temporary_installation() -> Result<()> {
        let root = tempfile::tempdir()?;
        let installed = if cfg!(target_os = "macos") {
            root.path()
                .join("GCA Launcher.app/Contents/MacOS/gca-launcher")
        } else if cfg!(target_os = "windows") {
            root.path().join("gca-launcher.exe")
        } else {
            root.path().join("gca-launcher")
        };
        fs::create_dir_all(installed.parent().unwrap())?;
        fs::write(&installed, b"old version")?;
        let client = releases::client()?;
        let app = App::parse("GermanCGArtist/GCA-Launcher")?;
        let release = releases::latest(&client, &app)?.context("No launcher release")?;
        install_at(&client, &release, |_| {}, &installed)?;
        assert!(fs::metadata(installed)?.len() > 1024);
        Ok(())
    }

    #[test]
    fn removes_only_its_own_work_directories() -> Result<()> {
        let root = tempfile::tempdir()?;
        let finished = root.path().join(".gca-update-a");
        let foreign = root.path().join(".gca-update-b");
        fs::create_dir_all(finished.join("incoming"))?;
        fs::write(finished.join("previous"), b"old version")?;
        fs::create_dir(&foreign)?;
        fs::write(foreign.join("notes.txt"), b"keep")?;
        fs::write(root.path().join("launcher"), b"current")?;
        remove_work_directories(root.path());
        assert!(!finished.exists());
        assert!(foreign.join("notes.txt").exists());
        assert!(root.path().join("launcher").exists());
        Ok(())
    }

    #[test]
    fn restores_launcher_after_failed_swap() -> Result<()> {
        let root = tempfile::tempdir()?;
        let installed = root.path().join("launcher");
        let next = root.path().join("next");
        let previous = root.path().join("previous");
        fs::write(&installed, b"old version")?;
        assert!(replace(&installed, &next, &previous).is_err());
        assert_eq!(fs::read(&installed)?, b"old version");
        assert!(!previous.exists());
        fs::write(&next, b"new version")?;
        replace(&installed, &next, &previous)?;
        assert_eq!(fs::read(&installed)?, b"new version");
        assert_eq!(fs::read(previous)?, b"old version");
        Ok(())
    }
}
