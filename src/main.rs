#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod branding;
mod releases;
#[allow(dead_code)]
mod theme;
mod updater;

use std::{
    fs::{self, File, OpenOptions, TryLockError},
    path::PathBuf,
    sync::mpsc::{self, Receiver},
};

use anyhow::{Context, Result, bail};
use directories::ProjectDirs;
use eframe::egui::{self, RichText};
use releases::{App, Installed, Release};
use theme::{ButtonTone, Palette, ThemePreset, term_button, term_surface};

const TITLE: &str = "GCA Launcher";

enum Event {
    Checked(usize, Result<Option<Release>>, Option<Installed>),
    Progress(f32),
    Installed(usize, Result<Installed>),
    LauncherChecked(Result<Option<Release>>),
    LauncherUpdated(Result<()>),
}

struct Launcher {
    root: PathBuf,
    apps: Vec<App>,
    installed: Vec<Option<Installed>>,
    releases: Vec<Option<Release>>,
    checked: Vec<bool>,
    selected: usize,
    asset: Option<String>,
    repository: String,
    busy: Option<&'static str>,
    progress: Option<f32>,
    status: Option<(String, bool)>,
    events: Option<Receiver<Event>>,
    confirm_uninstall: bool,
    launcher_update: Option<Release>,
    restart_required: bool,
    _lock: File,
}

impl Launcher {
    fn new() -> Result<Self> {
        let root = ProjectDirs::from("com", "GermanCGArtist", "GCA Launcher")
            .context("Could not locate the user data directory")?
            .data_local_dir()
            .to_owned();
        fs::create_dir_all(&root)?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(root.join("launcher.lock"))?;
        match lock.try_lock() {
            Err(TryLockError::WouldBlock) => bail!("GCA Launcher is already running."),
            result => result.context("Could not lock the app library")?,
        }
        updater::remove_finished_updates();
        releases::remove_stale_releases(&root);
        let trash_root = root.clone();
        std::thread::spawn(move || releases::purge_trash(&trash_root));
        let apps: Vec<App> = match releases::read_json(&root.join("library.json"))? {
            Some(apps) => apps,
            None => ["Duerer", "Stage", "modsundbots"]
                .iter()
                .map(|name| App::parse(&format!("GermanCGArtist/{name}")))
                .collect::<Result<_>>()?,
        };
        let apps: Vec<App> = apps
            .iter()
            .map(|app| App::parse(&app.repo))
            .collect::<Result<_>>()?;
        let mut status = None;
        let installed = apps
            .iter()
            .map(|app| match app.installed(&root) {
                Ok(installation) => installation,
                Err(error) => {
                    status = Some((format!("{error:#}"), true));
                    None
                }
            })
            .collect();
        let count = apps.len();
        Ok(Self {
            root,
            apps,
            installed,
            status,
            releases: vec![None; count],
            checked: vec![false; count],
            selected: 0,
            asset: None,
            repository: String::new(),
            busy: None,
            progress: None,
            events: None,
            confirm_uninstall: false,
            launcher_update: None,
            restart_required: false,
            _lock: lock,
        })
    }

    fn set_status(&mut self, result: Result<()>, success: &str) {
        self.status = Some(match result {
            Ok(()) => (success.to_owned(), false),
            Err(error) => (format!("{error:#}"), true),
        });
    }

    fn add(&mut self) -> Result<()> {
        let app = App::parse(&self.repository)?;
        if let Some(index) = self
            .apps
            .iter()
            .position(|existing| existing.repo.eq_ignore_ascii_case(&app.repo))
        {
            self.select(index);
        } else {
            let installation = app.installed(&self.root)?;
            let mut apps = self.apps.clone();
            apps.push(app);
            releases::write_json(&self.root.join("library.json"), &apps)?;
            self.apps = apps;
            self.installed.push(installation);
            self.releases.push(None);
            self.checked.push(false);
            self.select(self.apps.len() - 1);
        }
        self.repository.clear();
        Ok(())
    }

    fn remove_repository(&mut self, index: usize) -> Result<()> {
        let mut apps = self.apps.clone();
        apps.remove(index);
        releases::write_json(&self.root.join("library.json"), &apps)?;
        self.apps = apps;
        self.installed.remove(index);
        self.releases.remove(index);
        self.checked.remove(index);
        self.asset = None;
        self.selected = index.min(self.apps.len().saturating_sub(1));
        if !self.apps.is_empty() {
            self.select(self.selected);
        }
        Ok(())
    }

    fn select(&mut self, index: usize) {
        self.selected = index;
        self.asset = self.suggested(index);
        self.confirm_uninstall = false;
        self.status = None;
    }

    fn suggested(&self, index: usize) -> Option<String> {
        self.releases[index]
            .as_ref()?
            .suggested(self.installed[index].as_ref())
    }

    fn check(&mut self, ctx: &egui::Context) {
        let index = self.selected;
        let app = self.apps[index].clone();
        let root = self.root.clone();
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        self.busy = Some("Checking GitHub…");
        self.status = None;
        self.events = Some(receiver);
        std::thread::spawn(move || {
            let result = releases::client().and_then(|client| releases::latest(&client, &app));
            let installed = app.refresh(&root).ok().flatten();
            let _ = sender.send(Event::Checked(index, result, installed));
            ctx.request_repaint();
        });
    }

    fn install(&mut self, ctx: &egui::Context, release: Release, asset: String) {
        let index = self.selected;
        let app = self.apps[index].clone();
        let root = self.root.clone();
        let ctx = ctx.clone();
        let (sender, receiver) = mpsc::channel();
        self.busy = Some("Downloading and installing…");
        self.progress = Some(0.0);
        self.status = None;
        self.events = Some(receiver);
        std::thread::spawn(move || {
            let result = releases::client().and_then(|client| {
                releases::install(&client, &app, &root, &release, &asset, |progress| {
                    let _ = sender.send(Event::Progress(progress));
                    ctx.request_repaint();
                })
            });
            let _ = sender.send(Event::Installed(index, result));
            ctx.request_repaint();
        });
    }

    fn check_launcher(&mut self, ctx: &egui::Context) {
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        self.busy = Some("Checking for launcher updates…");
        self.status = None;
        self.events = Some(receiver);
        std::thread::spawn(move || {
            let result = releases::client().and_then(|client| updater::check(&client));
            let _ = sender.send(Event::LauncherChecked(result));
            ctx.request_repaint();
        });
    }

    fn update_launcher(&mut self, ctx: &egui::Context, release: Release) {
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        self.busy = Some("Downloading and verifying the launcher update…");
        self.status = None;
        self.progress = Some(0.0);
        self.events = Some(receiver);
        std::thread::spawn(move || {
            let result = releases::client().and_then(|client| {
                updater::install(&client, &release, |progress| {
                    let _ = sender.send(Event::Progress(progress));
                    ctx.request_repaint();
                })
            });
            let _ = sender.send(Event::LauncherUpdated(result));
            ctx.request_repaint();
        });
    }

    fn poll(&mut self) {
        while let Some(receiver) = &self.events {
            match receiver.try_recv() {
                Ok(Event::Progress(progress)) => self.progress = Some(progress),
                Ok(Event::Checked(index, result, installed)) => {
                    if installed.is_some() {
                        self.installed[index] = installed;
                    }
                    match result {
                        Ok(release) => {
                            self.releases[index] = release;
                            self.checked[index] = true;
                            self.asset = self.suggested(index);
                        }
                        Err(error) => self.set_status(Err(error), ""),
                    }
                    self.clear_job();
                }
                Ok(Event::Installed(index, result)) => {
                    match result {
                        Ok(installation) => {
                            self.installed[index] = Some(installation);
                            self.set_status(Ok(()), "Release installed.");
                        }
                        Err(error) => self.set_status(Err(error), ""),
                    }
                    self.clear_job();
                }
                Ok(Event::LauncherChecked(result)) => {
                    match result {
                        Ok(update) => {
                            self.launcher_update = update;
                            let status = if self.launcher_update.is_some() {
                                "A launcher update is available."
                            } else {
                                "GCA Launcher is up to date."
                            };
                            self.set_status(Ok(()), status);
                        }
                        Err(error) => self.set_status(Err(error), ""),
                    }
                    self.clear_job();
                }
                Ok(Event::LauncherUpdated(result)) => {
                    if result.is_ok() {
                        self.restart_required = true;
                        self.launcher_update = None;
                    }
                    self.set_status(result, "Launcher update installed.");
                    self.clear_job();
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.clear_job();
                    self.set_status(
                        Err(anyhow::anyhow!("The background task ended unexpectedly.")),
                        "",
                    );
                }
            }
        }
    }

    fn clear_job(&mut self) {
        self.busy = None;
        self.progress = None;
        self.events = None;
    }

    fn launcher_controls(&mut self, ui: &mut egui::Ui, palette: &Palette, ctx: &egui::Context) {
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("{TITLE} v{}", env!("CARGO_PKG_VERSION")));
            ui.add_enabled_ui(self.busy.is_none(), |ui| {
                if self.restart_required {
                    ui.colored_label(
                        palette.player,
                        "Close and reopen the launcher to finish updating.",
                    );
                } else if let Some(update) = self.launcher_update.clone() {
                    let label = format!("Install launcher {}", update.tag_name);
                    if term_button(ui, palette, &label, ButtonTone::Focus).clicked() {
                        self.update_launcher(ctx, update);
                    }
                } else if term_button(ui, palette, "Check launcher updates", ButtonTone::Secondary)
                    .clicked()
                {
                    self.check_launcher(ctx);
                }
            });
        });
    }

    fn detail(&mut self, ui: &mut egui::Ui, palette: &Palette, ctx: &egui::Context) {
        let index = self.selected;
        let Some(app) = self.apps.get(index).cloned() else {
            ui.label("Add a GitHub repository to get started.");
            return;
        };
        let installation = self.installed[index].clone();
        let release = self.releases[index].clone();
        ui.heading(RichText::new(app.name()).monospace().size(30.0));
        ui.horizontal_wrapped(|ui| {
            ui.hyperlink_to(&app.repo, app.url());
        });
        if installation.is_none()
            && term_button(ui, palette, "Remove from library", ButtonTone::Subtle).clicked()
        {
            let result = self.remove_repository(index);
            self.set_status(result, "Repository removed.");
            return;
        }
        ui.add_space(14.0);
        term_surface(ui, palette, |ui| {
            ui.set_min_width(ui.available_width());
            theme::section_header(ui, palette, "Installed", palette.focus);
            if let Some(installed) = &installation {
                ui.label(format!("{}  ·  {}", installed.tag, installed.asset));
                if installed.self_updated {
                    ui.label(
                        "The app has updated itself since then. Its current version is unknown.",
                    );
                }
                if installed.targets.is_empty() {
                    ui.label("This archive has no launchable executable for this platform.");
                }
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    for target in &installed.targets {
                        let label = target.file_stem().unwrap_or_default().to_string_lossy();
                        if term_button(ui, palette, &format!("Launch {label}"), ButtonTone::Cta)
                            .clicked()
                        {
                            self.set_status(
                                installed.launch(&app, &self.root, target),
                                "Launch requested.",
                            );
                        }
                    }
                    if term_button(ui, palette, "Uninstall…", ButtonTone::Danger).clicked() {
                        self.confirm_uninstall = true;
                    }
                });
            } else {
                ui.label("No release installed");
            }
        });
        ui.add_space(10.0);
        term_surface(ui, palette, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                theme::section_header(ui, palette, "GitHub release", palette.player);
                if term_button(ui, palette, "Check latest", ButtonTone::Secondary).clicked() {
                    self.check(ctx);
                }
            });
            if let Some(release) = release {
                ui.label(&release.tag_name);
                if release.choices().next().is_none() {
                    ui.label("This release has no ZIP or TAR.GZ downloads.");
                    return;
                }
                ui.horizontal_wrapped(|ui| {
                    let selected = release
                        .choices()
                        .find(|asset| Some(&asset.name) == self.asset.as_ref())
                        .map_or("Choose release archive".to_owned(), |asset| asset.label());
                    egui::ComboBox::from_id_salt(("archive", index))
                        .selected_text(selected)
                        .show_ui(ui, |ui| {
                            for asset in release.choices() {
                                ui.selectable_value(
                                    &mut self.asset,
                                    Some(asset.name.clone()),
                                    asset.label(),
                                );
                            }
                        });
                    if let Some(asset) = self.asset.clone() {
                        let label = match &installation {
                            Some(installed) if installed.self_updated => "Install this version",
                            Some(installed)
                                if installed.tag == release.tag_name
                                    && installed.asset == asset =>
                            {
                                "Reinstall"
                            }
                            Some(_) => "Update",
                            None => "Install",
                        };
                        if term_button(ui, palette, label, ButtonTone::Cta).clicked() {
                            self.install(ctx, release, asset);
                        }
                    }
                });
            } else if self.checked[index] {
                ui.label("No published stable release found.");
            }
        });
        if self.confirm_uninstall {
            ui.add_space(10.0);
            term_surface(ui, palette, |ui| {
                ui.label(format!(
                    "Remove the managed installation of {}?",
                    app.name()
                ));
                ui.horizontal(|ui| {
                    if term_button(ui, palette, "Cancel", ButtonTone::Secondary).clicked() {
                        self.confirm_uninstall = false;
                    }
                    if term_button(ui, palette, "Uninstall", ButtonTone::Danger).clicked() {
                        let result = app.uninstall(&self.root);
                        if result.is_ok() {
                            self.installed[index] = None;
                        }
                        self.set_status(result, "Release uninstalled.");
                        self.confirm_uninstall = false;
                    }
                });
            });
        }
    }
}

impl eframe::App for Launcher {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.poll();
        if self.busy.is_some() && ctx.input(|input| input.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        let palette = Palette::for_preset(ThemePreset::SynthTerminal);
        theme::paint_dot_grid_backdrop(ctx, &palette);
        egui::SidePanel::left("library")
            .exact_width(212.0)
            .resizable(false)
            .frame(egui::Frame::new().fill(palette.panel).inner_margin(14))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    branding::launcher(ui, 32.0);
                    ui.heading(RichText::new(TITLE).monospace().strong());
                });
                ui.add_space(16.0);
                theme::section_header(ui, &palette, "App library", palette.focus);
                ui.add_enabled_ui(self.busy.is_none(), |ui| {
                    egui::ScrollArea::vertical()
                        .max_height((ui.available_height() - 90.0).max(80.0))
                        .show(ui, |ui| {
                            for index in 0..self.apps.len() {
                                let name = self.apps[index].name();
                                let label = if self.installed[index].is_some() {
                                    format!("{name}  ●")
                                } else {
                                    name.to_owned()
                                };
                                let tone = if index == self.selected {
                                    ButtonTone::Focus
                                } else {
                                    ButtonTone::Secondary
                                };
                                let selected = ui
                                    .horizontal(|ui| {
                                        branding::app(ui, &self.apps[index].repo, 26.0);
                                        term_button(ui, &palette, &label, tone).clicked()
                                    })
                                    .inner;
                                if selected {
                                    self.select(index);
                                    if !self.checked[index] {
                                        self.check(ctx);
                                    }
                                }
                            }
                        });
                    ui.add_space(12.0);
                    theme::term_divider(ui, &palette);
                    let input = ui.add(
                        egui::TextEdit::singleline(&mut self.repository)
                            .hint_text("owner/repository"),
                    );
                    let submitted =
                        input.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                    if term_button(ui, &palette, "Add repository", ButtonTone::Secondary).clicked()
                        || submitted
                    {
                        match self.add() {
                            Ok(()) => self.check(ctx),
                            Err(error) => self.set_status(Err(error), ""),
                        }
                    }
                });
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::new().inner_margin(20))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    self.launcher_controls(ui, &palette, ctx);
                    theme::term_divider(ui, &palette);
                    ui.add_space(8.0);
                    ui.add_enabled_ui(self.busy.is_none(), |ui| self.detail(ui, &palette, ctx));
                    ui.add_space(10.0);
                    if let Some(message) = self.busy {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(message);
                        });
                    }
                    if let Some(progress) = self.progress {
                        theme::term_progress_bar(ui, &palette, progress, ui.available_width());
                    }
                    if let Some((message, error)) = &self.status {
                        ui.colored_label(
                            if *error {
                                palette.danger
                            } else {
                                palette.player
                            },
                            message,
                        );
                    }
                });
            });
    }
}

/// Shown instead of the library when it cannot be opened. Release builds have no console on Windows.
struct StartupError(String);

impl eframe::App for StartupError {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        let palette = Palette::for_preset(ThemePreset::SynthTerminal);
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(palette.panel).inner_margin(20))
            .show(ctx, |ui| {
                ui.heading("GCA Launcher could not start");
                ui.add_space(10.0);
                ui.colored_label(palette.danger, &self.0);
                ui.add_space(14.0);
                if term_button(ui, &palette, "Close", ButtonTone::Secondary).clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
    }
}

fn main() -> eframe::Result<()> {
    eframe::run_native(
        TITLE,
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_icon(branding::window_icon())
                .with_inner_size([900.0, 550.0])
                .with_min_inner_size([670.0, 420.0]),
            ..Default::default()
        },
        Box::new(|cc| {
            theme::apply_theme(&cc.egui_ctx, ThemePreset::SynthTerminal);
            let mut launcher = match Launcher::new() {
                Ok(launcher) => launcher,
                Err(error) => return Ok(Box::new(StartupError(format!("{error:#}")))),
            };
            if !launcher.apps.is_empty() && launcher.status.is_none() {
                launcher.check(&cc.egui_ctx);
            }
            Ok(Box::new(launcher))
        }),
    )
}
