//! Local conversions. Only publish completed files, never replace a sibling.
use crate::{
    fsmodel::Kind,
    jobs::Job,
    theme::{Palette, Type},
    util, widgets,
};
use eframe::egui::{self, RichText};
use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};
#[path = "convert_docs.rs"]
mod docs;
#[path = "transcode.rs"]
mod transcode;

pub fn targets(kind: Kind, ext: &str) -> &'static [&'static str] {
    match kind {
        Kind::Image => &["webp", "avif", "png", "jpeg", "ico"],
        Kind::Video => &["webm", "mp4", "mkv", "mov", "gif", "mp3"],
        Kind::Audio if !matches!(ext, "mid" | "midi") => &["mp3", "wav", "ogg", "m4a"],
        Kind::Pdf => &["docx"],
        Kind::Document if ext == "docx" => &["pdf"],
        Kind::Document if matches!(ext, "rtf" | "doc" | "odt") => &["pdf", "docx"],
        Kind::Text => &["pdf", "docx"],
        _ => &[],
    }
}

fn formats(kind: Kind, ext: &str) -> impl Iterator<Item = &'static str> {
    let current = match ext {
        "jpg" | "jfif" => "jpeg",
        _ => ext,
    };
    targets(kind, ext)
        .iter()
        .copied()
        .filter(move |&fmt| fmt != current)
}

pub fn submenu(
    ui: &mut egui::Ui,
    pal: &Palette,
    ty: Type,
    path: &Path,
    kind: Kind,
    ext: &str,
) -> Option<Conversion> {
    if targets(kind, ext).is_empty() {
        return None;
    }
    let trigger = widgets::submenu_trigger(
        ui,
        pal,
        ty,
        crate::icons::Icon::PartConvert,
        "Converter para",
    );
    let config = egui::menu::MenuConfig::find(ui)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    egui::menu::SubMenu::new()
        .config(config)
        .show(ui, &trigger, |ui| {
            let download = matches!(kind, Kind::Video | Kind::Audio) && !transcode::installed();
            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
            let control = formats(kind, ext).find_map(|f| match f {
                "webp" => Some(("nx-webp-quality", "Qualidade WebP")),
                "webm" => Some(("nx-webm-quality", "Qualidade WebM")),
                _ => None,
            });
            ui.set_width(if download || control.is_some() {
                widgets::MENU_W
            } else {
                192.0
            });
            if download {
                ui.label(
                    RichText::new(
                        "Ao escolher um formato, o NeXFiles baixa o FFmpeg uma vez (119 MB).",
                    )
                    .font(ty.small())
                    .color(pal.text_2),
                );
                widgets::menu_separator(ui, pal);
            }
            let mut quality = 100u8;
            if let Some((key, title)) = control {
                let id = egui::Id::unique(key);
                quality = ui.data(|d| d.get_temp(id)).unwrap_or(100);
                widgets::menu_header(ui, pal, ty, title);
                for row in [100, 95, 90, 85, 80, 75, 50].chunks(4) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        for &pct in row {
                            let (rect, response) =
                                ui.allocate_exact_size(egui::vec2(48., 24.), egui::Sense::click());
                            if response.clicked() {
                                quality = pct;
                                ui.data_mut(|d| d.insert_temp(id, quality));
                            }
                            let active = quality == pct;
                            let fill = if active {
                                pal.accent_soft
                            } else if response.hovered() {
                                pal.hover
                            } else {
                                pal.input_bg
                            };
                            ui.painter().rect_filled(rect, widgets::cr(8), fill);
                            ui.painter().text(
                                rect.center(),
                                egui::Align2::CENTER_CENTER,
                                format!("{pct}%"),
                                ty.small(),
                                if active { pal.accent } else { pal.text },
                            );
                        }
                    });
                    ui.add_space(8.);
                }
            }
            let mut selection = None;
            for target in formats(kind, ext) {
                let label = match target {
                    "webp" => "WebP".to_owned(),
                    "webm" => "WebM".to_owned(),
                    _ => target.to_uppercase(),
                };
                let hint = match (kind, target) {
                    (Kind::Image, "webp") if quality == 100 => "Sem perdas",
                    (Kind::Image, "webp") => "Converter",
                    (Kind::Video, "webm") if quality == 100 => "VP9 sem perdas",
                    (Kind::Video, "webm") => "Converter",
                    (Kind::Video, "mp3") => "Extrair áudio",
                    (Kind::Video, "gif") => "Sem áudio",
                    (Kind::Image, "ico") => "Até 256 px",
                    (Kind::Pdf, _) => "Sem OCR",
                    (Kind::Document, _) if ext != "docx" => "Só texto",
                    _ => "",
                };
                let mut row = widgets::menu_item(ui, pal, ty, None, &label, hint, false);
                let note = match (kind, target) {
                    (Kind::Video, "webm") => "A qualidade se aplica ao vídeo VP9. Em 100%, o arquivo pode ficar bem maior. O áudio usa Opus.",
                    (Kind::Video, "gif") => "Até 720 px de largura e 15 quadros por segundo.",
                    (Kind::Image, "jpeg") => "Áreas transparentes ficarão brancas.",
                    (Kind::Pdf, _) => "O layout pode mudar. Páginas digitalizadas não recebem OCR.",
                    (Kind::Document, _) if ext == "docx" => {
                        "A formatação pode variar conforme as fontes disponíveis."
                    }
                    (Kind::Image, _) if crate::artwork::handles(path) => {
                        "A arte será rasterizada com até 2048 px por lado."
                    }
                    _ => "Salva uma cópia na mesma pasta e mantém o original.",
                };
                row = row.on_hover_text(note);
                if row.clicked() {
                    selection = Some(Conversion {
                        path: path.to_owned(),
                        kind,
                        target,
                        download,
                        quality,
                    });
                }
                if matches!(target, "webp" | "webm") {
                    widgets::menu_separator(ui, pal);
                }
            }
            selection
        })?
        .inner
}

#[derive(Clone)]
pub struct Conversion {
    pub path: PathBuf,
    kind: Kind,
    pub target: &'static str,
    download: bool,
    quality: u8,
}

impl Conversion {
    pub fn run(&self, job: &Job) -> Result<PathBuf, String> {
        let dir = self.path.parent().ok_or("Pasta inválida")?;
        let tmp = Temporary::new(dir, self.target)?;
        check(job)?;
        match self.kind {
            Kind::Video | Kind::Audio => transcode::run(
                &self.path,
                &tmp.0,
                self.target,
                self.quality,
                self.download,
                job,
            )?,
            Kind::Image => picture(&self.path, &tmp.0, self.target, self.quality, job)?,
            _ => docs::run(&self.path, &tmp.0, self.kind, self.target, job)?,
        }
        check(job)?;
        if fs::metadata(&tmp.0).map_err(error)?.len() == 0 {
            return Err("O conversor não gerou conteúdo.".into());
        }
        let path = self.path.with_extension(self.target);
        for _ in 0..16 {
            let dest = crate::archive::unique(&path);
            match tmp.publish(&dest) {
                Ok(()) => return Ok(dest),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(error(e)),
            }
        }
        Err("Não foi possível reservar o nome do arquivo.".into())
    }
}
fn check(job: &Job) -> Result<(), String> {
    if job.cancelled() {
        Err("Cancelado".into())
    } else {
        Ok(())
    }
}
fn error(e: io::Error) -> String {
    crate::fsmodel::io_message(&e)
}
struct Temporary(PathBuf);
impl Temporary {
    fn new(dir: &Path, ext: &str) -> Result<Self, String> {
        let p = dir.join(format!(
            ".nexfiles-{}-{}.{ext}",
            std::process::id(),
            util::now_nanos()
        ));
        File::create_new(&p).map_err(error)?;
        Ok(Self(p))
    }
    fn publish(&self, dest: &Path) -> io::Result<()> {
        use crate::shell::wide;
        use windows::{Win32::Storage::FileSystem::MoveFileW, core::PCWSTR};
        unsafe {
            MoveFileW(PCWSTR(wide(&self.0).as_ptr()), PCWSTR(wide(dest).as_ptr()))
                .map_err(|e| io::Error::from_raw_os_error(e.code().0 & 0xffff))
        }
    }
}
impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn picture(src: &Path, dest: &Path, fmt: &str, quality: u8, job: &Job) -> Result<(), String> {
    use image::ImageDecoder;
    use image::{DynamicImage, ImageFormat, RgbaImage, imageops::FilterType};
    let decode = || -> image::ImageResult<DynamicImage> {
        let mut decoder = image::ImageReader::open(src)?
            .with_guessed_format()?
            .into_decoder()?;
        let orientation = decoder
            .orientation()
            .unwrap_or(image::metadata::Orientation::NoTransforms);
        let mut image = DynamicImage::from_decoder(decoder)?;
        image.apply_orientation(orientation);
        Ok(image)
    };
    let mut img = if let Ok(i) = decode() {
        i
    } else {
        crate::shell::com_init();
        let pixels = if crate::artwork::handles(src) {
            crate::artwork::thumbnail(src, 2048)
        } else {
            crate::thumbs::wic_image(src, 16384)
        }
        .ok_or("Não foi possível decodificar esta imagem.")?;
        let rgba = pixels
            .pixels()
            .iter()
            .flat_map(|p| p.to_srgba_unmultiplied())
            .collect();
        DynamicImage::ImageRgba8(
            RgbaImage::from_raw(pixels.width() as u32, pixels.height() as u32, rgba)
                .ok_or("Imagem inválida")?,
        )
    };
    check(job)?;
    job.set(1, 3);
    let format = match fmt {
        "ico" => {
            if img.width().max(img.height()) > 256 {
                img = img.resize(256, 256, FilterType::Lanczos3);
            }
            img = DynamicImage::ImageRgba8(img.into_rgba8());
            ImageFormat::Ico
        }
        "jpeg" => {
            let rgb = if img.color().has_alpha() {
                let rgba = img.into_rgba8();
                image::RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
                    let p = rgba.get_pixel(x, y);
                    let a = p[3] as u16;
                    image::Rgb(std::array::from_fn(|i| {
                        ((p[i] as u16 * a + 255 * (255 - a) + 127) / 255) as u8
                    }))
                })
            } else {
                img.into_rgb8()
            };
            img = DynamicImage::ImageRgb8(rgb);
            ImageFormat::Jpeg
        }
        "png" => ImageFormat::Png,
        "webp" => {
            let rgba = img.into_rgba8();
            if quality < 100 {
                let encoder = webp::Encoder::from_rgba(&rgba, rgba.width(), rgba.height());
                let data = encoder
                    .encode_simple(false, quality as f32)
                    .map_err(|e| format!("Falha ao converter para WebP: {e:?}"))?;
                check(job)?;
                return fs::write(dest, &*data).map_err(error);
            }
            img = DynamicImage::ImageRgba8(rgba);
            ImageFormat::WebP
        }
        "avif" => ImageFormat::Avif,
        _ => return Err("Formato inválido".into()),
    };
    let mut out = io::BufWriter::new(File::create(dest).map_err(error)?);
    let result = match format {
        ImageFormat::Jpeg => {
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 92).encode_image(&img)
        }
        ImageFormat::Avif => img.write_with_encoder(
            image::codecs::avif::AvifEncoder::new_with_speed_quality(&mut out, 7, 85),
        ),
        _ => img.write_to(&mut out, format),
    };
    result.map_err(|e| format!("Falha ao converter imagem: {e}"))?;
    out.flush().map_err(error)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request(path: PathBuf, kind: Kind, target: &'static str) -> Conversion {
        Conversion {
            path,
            kind,
            target,
            download: false,
            quality: 100,
        }
    }
    struct Sandbox(PathBuf);
    impl Sandbox {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("nx-convert-{}", util::now_nanos()));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn format_click_starts_conversion_from_context_menu() {
        check_menu(Kind::Image, "png", "WebP");
        check_menu(Kind::Video, "mp4", "WebM");
    }
    fn check_menu(kind: Kind, ext: &str, label: &str) {
        use egui::{Event, Modifiers, PointerButton, pos2, vec2};
        let ctx = egui::Context::default();
        let pal = Palette::from_settings(&Default::default());
        let ty = Type { base: 14.0 };
        let mut selected = Vec::new();
        let mut frame = |events| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    let (_, resp) = ui.allocate_exact_size(vec2(300., 200.), egui::Sense::click());
                    resp.context_menu(|ui| {
                        widgets::prepare_menu(ui);
                        if let Some(c) =
                            submenu(ui, &pal, ty, Path::new(&format!("sample.{ext}")), kind, ext)
                        {
                            selected.push((c.target, c.quality));
                        }
                    });
                },
            );
            out.textures_delta.clear();
            out.shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => {
                        Some((t.galley.text().to_string(), t.pos + t.galley.size() * 0.5))
                    }
                    _ => None,
                })
                .collect::<std::collections::HashMap<_, _>>()
        };
        let click = |pos, button, pressed| Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let origin = pos2(80., 60.);
        frame(vec![Event::PointerMoved(origin)]);
        frame(vec![click(origin, PointerButton::Secondary, true)]);
        frame(vec![click(origin, PointerButton::Secondary, false)]);
        let menu = frame(vec![]);
        let trigger = menu["Converter para"];
        frame(vec![Event::PointerMoved(trigger)]);
        frame(vec![]);
        let options = frame(vec![]);
        assert!(!options.contains_key(&ext.to_uppercase()));
        assert!(options.contains_key(&format!("Qualidade {label}")));
        let target = options[label];
        let next = if kind == Kind::Video { "MKV" } else { "AVIF" };
        assert!(options["50%"].y < target.y && target.y < options[next].y);
        for label in ["100%", "95%", "90%", "85%", "80%", "75%", "50%"] {
            assert!(options.contains_key(label));
        }
        let preset = options["85%"];
        frame(vec![Event::PointerMoved(preset)]);
        frame(vec![click(preset, PointerButton::Primary, true)]);
        frame(vec![click(preset, PointerButton::Primary, false)]);
        assert!(frame(vec![]).contains_key(label));
        frame(vec![Event::PointerMoved(target)]);
        frame(vec![click(target, PointerButton::Primary, true)]);
        frame(vec![click(target, PointerButton::Primary, false)]);
        assert!(!frame(vec![]).contains_key("Converter para"));
        assert!(
            matches!(selected.as_slice(), [(fmt, 85)] if fmt.eq_ignore_ascii_case(label)),
            "{selected:?}"
        );
    }

    #[test]
    fn webp_quality_changes_compression_and_preserves_alpha() {
        let dir = Sandbox::new();
        let src = dir.0.join("color.png");
        let original = image::RgbaImage::from_fn(128, 128, |x, y| {
            image::Rgba([(x * y) as u8, (x * 17) as u8, (y * 29) as u8, 128])
        });
        original.save(&src).unwrap();
        let sizes = [50, 90, 100].map(|quality| {
            let mut conversion = request(src.clone(), Kind::Image, "webp");
            conversion.quality = quality;
            let dest = conversion.run(&Job::new(String::new())).unwrap();
            let decoded = image::open(&dest).unwrap().into_rgba8();
            assert!(decoded.pixels().all(|p| p[3] == 128));
            if quality == 100 {
                assert_eq!(decoded, original);
            }
            fs::metadata(dest).unwrap().len()
        });
        assert!(sizes[0] < sizes[1]);
    }

    #[test]
    fn images_and_collisions() {
        let dir = Sandbox::new();
        let src = dir.0.join("teste á.bmp");
        image::RgbImage::from_pixel(300, 100, image::Rgb([255, 0, 20]))
            .save(&src)
            .unwrap();
        let original = fs::read(&src).unwrap();
        let existing = src.with_extension("png");
        fs::write(&existing, b"existing").unwrap();
        for target in formats(Kind::Image, "bmp") {
            let conversion = request(src.clone(), Kind::Image, target);
            let result = conversion.run(&Job::new(String::new())).unwrap();
            assert_eq!(result.extension().unwrap(), target);
            let bytes = fs::read(&result).unwrap();
            if target == "avif" {
                assert_eq!(&bytes[4..12], b"ftypavif");
            } else {
                let out = image::open(&result).unwrap();
                assert_eq!(out.width(), if target == "ico" { 256 } else { 300 });
            }
        }
        assert_eq!(fs::read(&existing).unwrap(), b"existing");
        assert_eq!(fs::read(src).unwrap(), original);
    }
    #[test]
    fn documents() {
        let dir = Sandbox::new();
        let src = dir.0.join("teste.txt");
        fs::write(&src, "NeXFiles teste 123\nInformações & <texto>").unwrap();
        let conversion = request(src, Kind::Text, "docx");
        let docx = conversion.run(&Job::new(String::new())).unwrap();
        let pdf = request(docx, Kind::Document, "pdf")
            .run(&Job::new(String::new()))
            .unwrap();
        assert!(fs::read(&pdf).unwrap().starts_with(b"%PDF"));
        let round = request(pdf, Kind::Pdf, "docx")
            .run(&Job::new(String::new()))
            .unwrap();
        let mut archive = zip::ZipArchive::new(File::open(round).unwrap()).unwrap();
        let xml = std::io::read_to_string(archive.by_name("word/document.xml").unwrap()).unwrap();
        assert!(xml.contains("NeXFiles"), "{xml}");
    }
    #[test]
    fn rich_text_and_odt() {
        let dir = Sandbox::new();
        let rtf = dir.0.join("a.rtf");
        fs::write(&rtf, br"{\rtf1\ansi NeXFiles\par Teste}").unwrap();
        let odt = dir.0.join("b.odt");
        let mut zip = zip::ZipWriter::new(File::create(&odt).unwrap());
        zip.start_file("content.xml", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(br#"<text:p xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"><text:span>NeXFiles</text:span></text:p>"#).unwrap();
        zip.finish().unwrap();
        for (path, ext) in [(rtf, "rtf"), (odt, "odt")] {
            assert!(formats(Kind::Document, ext).any(|f| f == "docx"));
            let conversion = request(path, Kind::Document, "docx");
            let docx = conversion.run(&Job::new(String::new())).unwrap();
            let mut zip = zip::ZipArchive::new(File::open(docx).unwrap()).unwrap();
            assert!(
                std::io::read_to_string(zip.by_name("word/document.xml").unwrap())
                    .unwrap()
                    .contains("NeXFiles")
            );
        }
    }
    #[test]
    fn cancelled_and_invalid() {
        let dir = Sandbox::new();
        let src = dir.0.join("bad.png");
        fs::write(&src, b"broken").unwrap();
        let conversion = request(src, Kind::Image, "webp");
        assert!(!formats(Kind::Image, "png").any(|f| f == "png"));
        let job = Job::new(String::new());
        job.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(conversion.run(&job).unwrap_err(), "Cancelado");
        assert!(conversion.run(&Job::new(String::new())).is_err());
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }
    #[test]
    #[ignore = "downloads the pinned FFmpeg package into a temporary directory"]
    fn media() {
        use std::process::Command;
        let dir = Sandbox::new();
        let job = Job::new(String::new());
        let exe = transcode::install_in(dir.0.join("ffmpeg.exe"), true, &job).unwrap();
        let src = dir.0.join("clipe áudio.avi");
        assert!(
            Command::new(&exe)
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc=size=128x96:rate=15",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440",
                    "-t",
                    "1",
                    "-c:v",
                    "mpeg4",
                    "-c:a",
                    "pcm_s16le"
                ])
                .arg(&src)
                .status()
                .unwrap()
                .success()
        );
        for &fmt in targets(Kind::Video, "avi")
            .iter()
            .chain(targets(Kind::Audio, "flac"))
        {
            let dest = src.with_extension(fmt);
            transcode::encode(&exe, &src, &dest, fmt, 100, &job).unwrap();
            if fmt == "webm" {
                let mut sizes = vec![fs::metadata(&dest).unwrap().len()];
                for pct in [95, 90, 85, 80, 75, 50] {
                    let output = dir.0.join(format!("video-{pct}.webm"));
                    transcode::encode(&exe, &src, &output, fmt, pct, &job).unwrap();
                    sizes.push(fs::metadata(output).unwrap().len());
                }
                assert!(sizes[0] > sizes[1] && sizes[1] > sizes[6], "{sizes:?}");
            }
            assert!(
                Command::new(&exe)
                    .args(["-v", "error", "-xerror", "-i"])
                    .arg(&dest)
                    .args(["-f", "null", "-"])
                    .status()
                    .unwrap()
                    .success(),
                "{fmt}"
            );
        }
    }
}
