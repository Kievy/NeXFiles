use crate::app::App;
use eframe::egui::{self, ColorImage, Rect};
use std::path::Path;

const SIDE: usize = 48;

pub fn supported(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| {
            ["ico", "png", "svg", "jpg", "jpeg", "bmp", "gif"]
                .iter()
                .any(|s| ext.eq_ignore_ascii_case(s))
        })
}

pub fn load(path: &Path) -> Result<String, String> {
    let image = if path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("svg"))
    {
        std::fs::read(path)
            .ok()
            .and_then(|b| crate::icons::render(&b, SIDE as u32))
            .map(|pm| ColorImage::from_rgba_premultiplied([SIDE; 2], pm.data()))
    } else {
        crate::thumbs::wic_image(path, SIDE as u32)
    }
    .ok_or("Não foi possível ler essa imagem.")?;
    Ok(encode(&image))
}

// Keep a small, self-contained thumbnail in pin_icons, independent of the source path.
fn encode(image: &ColorImage) -> String {
    use std::fmt::Write;
    let mut data = format!("rgba:{:02x}{:02x}", image.width(), image.height());
    for pixel in image.pixels() {
        for byte in pixel.to_array() {
            write!(data, "{byte:02x}").unwrap();
        }
    }
    data
}

fn decode(hex: &str) -> Option<ColorImage> {
    if !hex.is_ascii() || hex.len() > SIDE * SIDE * 8 + 4 || hex.len() % 2 != 0 {
        return None;
    }
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
        .collect::<Option<Vec<_>>>()?;
    let [w, h, rgba @ ..] = bytes.as_slice() else {
        return None;
    };
    let (w, h) = (*w as usize, *h as usize);
    (w > 0 && h > 0 && w <= SIDE && h <= SIDE && rgba.len() == w * h * 4)
        .then(|| ColorImage::from_rgba_premultiplied([w, h], rgba))
}

impl App {
    pub fn paint_custom(&self, ui: &egui::Ui, path: &Path, rect: Rect) -> bool {
        let Some(hex) = self
            .settings
            .pin_icons
            .get(&path.display().to_string())
            .and_then(|s| s.strip_prefix("rgba:"))
        else {
            return false;
        };
        let id = egui::Id::unique(("pin-image", hex));
        let tex = ui.ctx().data(|d| d.get_temp::<egui::TextureHandle>(id));
        let tex = if let Some(t) = tex {
            t
        } else {
            let Some(img) = decode(hex) else { return false };
            let t = ui.ctx().load_texture("pin", img, Default::default());
            ui.ctx().data_mut(|d| d.insert_temp(id, t.clone()));
            t
        };
        let size = tex.resolution_vec2();
        let fit = Rect::from_center_size(rect.center(), size * (rect.width() / size.max_elem()));
        ui.painter().image(
            tex.id(),
            fit,
            Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
            egui::Color32::WHITE,
        );
        true
    }
}

#[test]
fn imports_project_icons() {
    crate::shell::com_init();
    for name in [
        "assets/app.ico",
        "assets/app-icon.svg",
        "assets/app-icon-64.png",
    ] {
        let data = load(Path::new(name)).unwrap();
        let icon = decode(data.strip_prefix("rgba:").unwrap()).unwrap();
        assert_eq!(icon.width(), SIDE);
        assert!(icon.pixels().iter().any(|p| p.a() > 0));
    }
}

#[test]
fn thumbnail_roundtrip() {
    let img = ColorImage::from_rgba_unmultiplied([2, 1], &[255, 0, 0, 128, 0, 0, 255, 255]);
    assert_eq!(decode(&encode(&img)[5..]).unwrap().pixels(), img.pixels());
    assert!(decode("ffff00").is_none());
}
