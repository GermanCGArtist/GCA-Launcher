use eframe::egui::{self, ColorImage, IconData, TextureHandle, TextureOptions, Ui};

const LAUNCHER: &[u8] = include_bytes!("../assets/project-icons/gca-launcher.png");

pub fn window_icon() -> IconData {
    eframe::icon_data::from_png_bytes(LAUNCHER).expect("valid launcher logo")
}

pub fn launcher(ui: &mut Ui, size: f32) {
    paint(ui, "launcher-logo", LAUNCHER, size);
}

pub fn app(ui: &mut Ui, repo: &str, size: f32) {
    let (name, png): (&str, &[u8]) = match repo.to_ascii_lowercase().as_str() {
        "germancgartist/duerer" => (
            "duerer-logo",
            include_bytes!("../assets/project-icons/duerer.png"),
        ),
        "germancgartist/gca-launcher" => (
            "gca-launcher-project-logo",
            include_bytes!("../assets/project-icons/gca-launcher.png"),
        ),
        "germancgartist/liskov" => (
            "liskov-logo",
            include_bytes!("../assets/project-icons/liskov.png"),
        ),
        "germancgartist/liskov-extra"
        | "germancgartist/liskov-extras"
        | "germancgartist/liskov_extra" => (
            "liskov-extras-logo",
            include_bytes!("../assets/project-icons/liskov-extras.png"),
        ),
        "germancgartist/manhattan" => (
            "manhattan-logo",
            include_bytes!("../assets/project-icons/manhattan.png"),
        ),
        "germancgartist/manhattan-fleet-server" | "germancgartist/manhattan_fleet_server" => (
            "manhattan-fleet-server-logo",
            include_bytes!("../assets/project-icons/manhattan-fleet-server.png"),
        ),
        "germancgartist/modsundbots" => (
            "modsundbots-logo",
            include_bytes!("../assets/project-icons/modsundbots.png"),
        ),
        "germancgartist/neurath" => (
            "neurat-logo",
            include_bytes!("../assets/project-icons/neurat.png"),
        ),
        "germancgartist/stage" => (
            "stage-logo",
            include_bytes!("../assets/project-icons/stage.png"),
        ),
        "germancgartist/vitruvius" => (
            "vitruvius-logo",
            include_bytes!("../assets/project-icons/vitruvius.png"),
        ),
        _ => return,
    };
    paint(ui, name, png, size);
}

fn paint(ui: &mut Ui, name: &'static str, png: &[u8], size: f32) {
    let id = egui::Id::new(name);
    let existing = ui.ctx().data(|data| data.get_temp::<TextureHandle>(id));
    let texture = existing.unwrap_or_else(|| {
        let icon = eframe::icon_data::from_png_bytes(png).expect("valid application logo");
        let image = ColorImage::from_rgba_unmultiplied(
            [icon.width as usize, icon.height as usize],
            &icon.rgba,
        );
        let texture = ui.ctx().load_texture(name, image, TextureOptions::LINEAR);
        ui.ctx()
            .data_mut(|data| data.insert_temp(id, texture.clone()));
        texture
    });
    ui.image((texture.id(), egui::Vec2::splat(size)));
}
