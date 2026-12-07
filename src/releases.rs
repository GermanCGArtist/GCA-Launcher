use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    process::Command,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};

#[derive(Clone, Deserialize, Serialize)]
pub struct App {
    pub repo: String,
}

impl App {
    pub fn parse(input: &str) -> Result<Self> {
        let slug = input.trim();
        let slug = slug.strip_prefix("https://github.com/").unwrap_or(slug);
        let slug = slug.trim_end_matches('/');
        let slug = slug.strip_suffix(".git").unwrap_or(slug);
        let (owner, name) = slug
            .split_once('/')
            .context("Enter a GitHub owner/repository.")?;
        let valid = |part: &str| {
            !matches!(part, "" | "." | "..")
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        };
        ensure!(
            valid(owner) && valid(name),
            "Enter a GitHub owner/repository."
        );
        Ok(Self {
            repo: slug.to_owned(),
        })
    }

    pub fn name(&self) -> &str {
        match self.repo.to_ascii_lowercase().as_str() {
            "germancgartist/duerer" => "Dürer",
            "germancgartist/stage" => "Stage",
            "germancgartist/modsundbots" => "Mods und Bots",
            _ => self.repo.split_once('/').unwrap().1,
        }
    }

    pub fn url(&self) -> String {
        format!("https://github.com/{}", self.repo)
    }

    fn folder(&self, root: &Path) -> PathBuf {
        root.join("apps")
            .join(hex::encode(self.repo.to_ascii_lowercase()))
    }

    pub fn installed(&self, root: &Path) -> Result<Option<Installed>> {
        read_json(&self.folder(root).join("installed.json"))
    }

    pub fn uninstall(&self, root: &Path) -> Result<()> {
        fs::remove_dir_all(self.folder(root)).context("Could not remove the managed installation")
    }
}

#[derive(Clone, Deserialize)]
pub struct Asset {
    pub name: String,
    browser_download_url: String,
    size: u64,
}

impl Asset {
    fn supported(&self) -> bool {
        let name = self.name.to_ascii_lowercase();
        [".zip", ".tar.gz", ".tgz"]
            .iter()
            .any(|ext| name.ends_with(ext))
    }
}

#[derive(Clone, Deserialize)]
pub struct Release {
    pub tag_name: String,
    assets: Vec<Asset>,
}

impl Release {
    pub fn choices(&self) -> impl Iterator<Item = &Asset> {
        self.assets.iter().filter(|asset| asset.supported())
    }

    pub fn suggested(&self) -> Option<String> {
        let archs: &[&str] = match std::env::consts::ARCH {
            "aarch64" => &["aarch64", "arm64"],
            "x86_64" => &["x86_64", "x64", "amd64"],
            _ => return None,
        };
        let systems: &[&str] = match std::env::consts::OS {
            "macos" => &["macos", "darwin", "osx"],
            "linux" => &["linux"],
            "windows" => &["windows", "win64"],
            _ => return None,
        };
        let mut matching = self.choices().filter(|asset| {
            let name = asset.name.to_ascii_lowercase();
            archs.iter().any(|arch| name.contains(arch))
                && systems.iter().any(|os| name.contains(os))
        });
        let first = matching.next()?;
        matching.next().is_none().then(|| first.name.clone())
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Installed {
    pub tag: String,
    pub asset: String,
    directory: String,
    pub targets: Vec<PathBuf>,
}

impl Installed {
    pub fn launch(&self, app: &App, root: &Path, target: &Path) -> Result<()> {
        let directory = app.folder(root).join(&self.directory);
        let executable = directory.join(target);
        if cfg!(target_os = "macos") && extension(target, "app") {
            Command::new("/usr/bin/open").arg(&executable).spawn()?;
        } else {
            Command::new(&executable)
                .current_dir(executable.parent().unwrap_or(&directory))
                .spawn()
                .with_context(|| format!("Could not launch {}", target.display()))?;
        }
        Ok(())
    }
}

pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match File::open(path) {
        Ok(file) => {
            Ok(Some(serde_json::from_reader(file).with_context(|| {
                format!("Could not read {}", path.display())
            })?))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path.parent().context("Missing data directory")?;
    fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(&mut temporary, value)?;
    temporary.flush()?;
    temporary.as_file().sync_all()?;
    temporary.persist(path)?;
    Ok(())
}

pub fn client() -> Result<Client> {
    Ok(Client::builder()
        .user_agent(concat!("GCA-Launcher/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(600))
        .build()?)
}

pub fn latest(client: &Client, app: &App) -> Result<Option<Release>> {
    let response = client
        .get(format!(
            "https://api.github.com/repos/{}/releases/latest",
            app.repo
        ))
        .send()?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    Ok(Some(response.error_for_status()?.json()?))
}

pub fn install(
    client: &Client,
    app: &App,
    root: &Path,
    release: &Release,
    asset_name: &str,
    progress: impl Fn(f32),
) -> Result<Installed> {
    let asset = release
        .choices()
        .find(|asset| asset.name == asset_name)
        .context("Release archive unavailable")?;
    let folder = app.folder(root);
    fs::create_dir_all(&folder)?;
    let staging = tempfile::Builder::new()
        .prefix("release-")
        .tempdir_in(&folder)?;
    download_and_unpack(client, release, asset, staging.path(), false, progress)?;
    let mut targets = Vec::new();
    find_targets(staging.path(), staging.path(), &mut targets)?;
    targets.sort();
    let preferred: &[&str] = match app.repo.to_ascii_lowercase().as_str() {
        "germancgartist/duerer" => &[
            "bin/viewer",
            "bin/viewer.exe",
            "bin/duerer",
            "bin/duerer.exe",
        ],
        "germancgartist/stage" => &["Stage.app", "stage", "stage.exe"],
        "germancgartist/modsundbots" => &["ModsUndBots.app", "modsundbots", "modsundbots.exe"],
        _ => &[],
    };
    if !preferred.is_empty() {
        targets = preferred
            .iter()
            .map(PathBuf::from)
            .filter(|path| targets.contains(path))
            .collect();
        ensure!(
            !targets.is_empty(),
            "This archive did not contain the expected executable for this platform"
        );
    }
    let previous = app.installed(root)?;
    let directory = staging
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let installed = Installed {
        tag: release.tag_name.clone(),
        asset: asset.name.clone(),
        directory,
        targets,
    };
    write_json(&folder.join("installed.json"), &installed)?;
    let _ = staging.keep();
    if let Some(previous) = previous {
        // A running process may still hold files open, especially on Windows.
        let _ = fs::remove_dir_all(folder.join(previous.directory));
    }
    Ok(installed)
}

pub fn download_and_unpack(
    client: &Client,
    release: &Release,
    asset: &Asset,
    destination: &Path,
    require_checksum: bool,
    progress: impl Fn(f32),
) -> Result<()> {
    let mut archive = tempfile::tempfile_in(destination)?;
    let mut response = download(client, asset)?;
    let mut hasher = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buffer = [0; 65536];
    let mut received = 0u64;
    let mut last_percent = 0;
    loop {
        let count = response.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        received += count as u64;
        ensure!(
            received <= asset.size,
            "Release download exceeded its expected size"
        );
        archive.write_all(&buffer[..count])?;
        hasher.update(&buffer[..count]);
        let percent = (received * 100 / asset.size.max(1)).min(100);
        if percent != last_percent {
            progress(percent as f32 / 100.0);
            last_percent = percent;
        }
    }
    ensure!(
        asset.size == received,
        "Release download size did not match GitHub metadata"
    );
    let checksum_name = format!("{}.sha256", asset.name);
    let checksum = release
        .assets
        .iter()
        .find(|other| other.name == checksum_name);
    ensure!(
        !require_checksum || checksum.is_some(),
        "The release has no SHA-256 checksum"
    );
    if let Some(checksum) = checksum {
        let mut text = String::new();
        download(client, checksum)?
            .take(4096)
            .read_to_string(&mut text)?;
        let expected = text.split_whitespace().next().unwrap_or_default();
        ensure!(
            hex::encode(hasher.finish()).eq_ignore_ascii_case(expected),
            "SHA-256 verification failed"
        );
    }

    use std::io::{Seek, SeekFrom};
    archive.seek(SeekFrom::Start(0))?;
    unpack(archive, &asset.name, destination)
}

fn download(client: &Client, asset: &Asset) -> Result<reqwest::blocking::Response> {
    let url = reqwest::Url::parse(&asset.browser_download_url)?;
    ensure!(
        url.scheme() == "https" && url.host_str() == Some("github.com"),
        "Invalid GitHub download URL"
    );
    Ok(client.get(url).send()?.error_for_status()?)
}

fn extension(path: &Path, expected: &str) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case(expected))
}

fn unpack(file: File, name: &str, destination: &Path) -> Result<()> {
    if name.to_ascii_lowercase().ends_with(".zip") {
        let mut archive = zip::ZipArchive::new(file)?;
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index)?;
            let path = entry.enclosed_name().context("Unsafe ZIP path")?;
            ensure!(!entry.is_symlink(), "ZIP symlinks are unsupported");
            let output = destination.join(path);
            if entry.is_dir() {
                fs::create_dir_all(output)?;
            } else {
                fs::create_dir_all(output.parent().unwrap())?;
                io::copy(&mut entry, &mut File::create_new(&output)?)?;
                set_executable(&output, entry.unix_mode().unwrap_or_default())?;
            }
        }
    } else {
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(file));
        for entry in archive.entries()? {
            let mut entry = entry?;
            let path = entry.path()?;
            ensure!(
                path.components()
                    .all(|part| matches!(part, Component::Normal(_) | Component::CurDir)),
                "Unsafe TAR path"
            );
            let output = destination.join(path);
            let kind = entry.header().entry_type();
            if kind.is_dir() {
                fs::create_dir_all(output)?;
            } else if kind.is_file() {
                fs::create_dir_all(output.parent().unwrap())?;
                io::copy(&mut entry, &mut File::create_new(&output)?)?;
                set_executable(&output, entry.header().mode()?)?;
            } else {
                bail!("Unsupported TAR entry type");
            }
        }
    }
    Ok(())
}

fn set_executable(_path: &Path, _mode: u32) -> Result<()> {
    #[cfg(unix)]
    if _mode & 0o111 != 0 {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(_path, fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

fn find_targets(root: &Path, directory: &Path, targets: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            if cfg!(target_os = "macos")
                && extension(&path, "app")
                && path.join("Contents/Info.plist").is_file()
            {
                targets.push(path.strip_prefix(root)?.to_owned());
            } else {
                find_targets(root, &path, targets)?;
            }
        } else if is_executable(&entry)? {
            targets.push(path.strip_prefix(root)?.to_owned());
        }
    }
    Ok(())
}

fn is_executable(entry: &fs::DirEntry) -> Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Ok(entry.metadata()?.permissions().mode() & 0o111 != 0)
    }
    #[cfg(windows)]
    Ok(extension(&entry.path(), "exe"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_zip_paths_outside_the_installation() -> Result<()> {
        let root = tempfile::tempdir()?;
        let destination = root.path().join("install");
        fs::create_dir(&destination)?;
        let mut writer = zip::ZipWriter::new(tempfile::tempfile()?);
        writer.start_file("../outside", zip::write::SimpleFileOptions::default())?;
        writer.write_all(b"outside")?;
        assert!(unpack(writer.finish()?, "release.zip", &destination).is_err());
        assert!(!root.path().join("outside").exists());
        Ok(())
    }

    #[test]
    #[ignore = "downloads the official public GitHub release assets"]
    fn official_release_installations() -> Result<()> {
        let root = tempfile::tempdir()?;
        let client = client()?;
        for repo in ["Duerer", "Stage", "modsundbots"] {
            let app = App::parse(&format!("GermanCGArtist/{repo}"))?;
            let release = latest(&client, &app)?.context("No stable release")?;
            let asset = release
                .suggested()
                .context("No archive for this platform")?;
            let installed = install(&client, &app, root.path(), &release, &asset, |_| {})
                .with_context(|| format!("Installing {repo} from {asset}"))?;
            assert!(!installed.targets.is_empty());
            let saved = app
                .installed(root.path())?
                .context("Missing installed release")?;
            assert_eq!(saved.targets, installed.targets);
            assert_eq!(saved.tag, release.tag_name);
            eprintln!("{repo} {}: {:?}", saved.tag, saved.targets);
            app.uninstall(root.path())?;
            assert!(app.installed(root.path())?.is_none());
        }
        Ok(())
    }
}
