use super::{Temporary, check, error};
use crate::{jobs::Job, update::http_get};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{BufReader, Read, Seek, Write},
    os::windows::{fs::OpenOptionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
    time::Duration,
};

const URL: &str =
    "https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-essentials_build.zip";
const ZIP_HASH: &str = "b9bbbb3acece000cbeec994f856649354e52c773807841e78908374b24d658fd";
const EXE_HASH: &str = "ed8f66cb877087a96f5bbb40a2944f0e764f2ad8870d5cb647360d912e62bc07";
const SIZE: u64 = 110590976;
static INSTALL: Mutex<()> = Mutex::new(());

fn location() -> Option<PathBuf> {
    Some(
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
            .join("NeXFiles")
            .join("codecs")
            .join("ffmpeg-9.1.exe"),
    )
}
pub fn installed() -> bool {
    location().is_some_and(|p| p.is_file())
}
fn verified(path: &Path) -> bool {
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    if !file.metadata().is_ok_and(|m| m.len() == SIZE) {
        return false;
    }
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => return format!("{:x}", hash.finalize()) == EXE_HASH,
            Ok(n) => hash.update(&buffer[..n]),
            Err(_) => return false,
        }
    }
}

fn engine(allow_download: bool, job: &Job) -> Result<PathBuf, String> {
    let path = location().ok_or("Pasta de codecs indisponível.")?;
    install_in(path, allow_download, job)
}
pub(super) fn install_in(
    path: PathBuf,
    allow_download: bool,
    job: &Job,
) -> Result<PathBuf, String> {
    let _lock = INSTALL.lock().map_err(|_| "Falha ao acessar os codecs.")?;
    check(job)?;
    if path.exists() {
        if verified(&path) {
            return Ok(path);
        }
        return Err("O FFmpeg local não passou na verificação de integridade.".into());
    }
    if !allow_download {
        return Err("FFmpeg indisponível. Inicie a conversão novamente.".into());
    }
    let dir = path.parent().unwrap();
    fs::create_dir_all(dir).map_err(error)?;
    job.set_current("Baixando FFmpeg…");
    let package = Temporary::new(dir, "zip")?;
    let mut archive = fs::File::options()
        .read(true)
        .write(true)
        .share_mode(0)
        .truncate(true)
        .open(&package.0)
        .map_err(error)?;
    let mut hash = Sha256::new();
    let mut received = 0;
    http_get(
        URL,
        None,
        &job.cancel,
        |_| {},
        |chunk| {
            if received + chunk.len() > 119467219 {
                return Err("Pacote FFmpeg inválido.".into());
            }
            archive.write_all(chunk).map_err(error)?;
            hash.update(chunk);
            received += chunk.len();
            job.set(received as u64, 119467219);
            Ok(())
        },
    )?;
    if format!("{:x}", hash.finalize()) != ZIP_HASH {
        return Err("Falha ao verificar o download do FFmpeg.".into());
    }
    check(job)?;
    let tmp = Temporary::new(dir, "tmp")?;
    archive.rewind().map_err(error)?;
    let mut zip = zip::ZipArchive::new(BufReader::new(archive)).map_err(|e| e.to_string())?;
    let mut entry = zip
        .by_name("ffmpeg-9.1-essentials_build/bin/ffmpeg.exe")
        .map_err(|e| e.to_string())?;
    let mut file = fs::File::create(&tmp.0).map_err(error)?;
    std::io::copy(&mut entry, &mut file).map_err(error)?;
    drop(file);
    if !verified(&tmp.0) {
        return Err("Falha ao verificar o FFmpeg.".into());
    }
    tmp.publish(&path).map_err(error)?;
    Ok(path)
}

pub fn run(
    src: &Path,
    dest: &Path,
    fmt: &str,
    quality: u8,
    allow_download: bool,
    job: &Job,
) -> Result<(), String> {
    let exe = engine(allow_download, job)?;
    job.progress
        .store(crate::jobs::UNKNOWN, std::sync::atomic::Ordering::Relaxed);
    job.set_current("Convertendo…");
    encode(&exe, src, dest, fmt, quality, job)
}

pub(super) fn encode(
    exe: &Path,
    src: &Path,
    dest: &Path,
    fmt: &str,
    quality: u8,
    job: &Job,
) -> Result<(), String> {
    check(job)?;
    let mut cmd = Command::new(exe);
    cmd.creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-protocol_whitelist",
            "file",
            "-i",
        ])
        .arg(src)
        .args(["-map_metadata", "-1", "-sn", "-dn", "-threads", "4"]);
    match fmt {
        "mp4" | "mkv" | "mov" | "webm" => {
            cmd.args([
                "-map",
                "0:V:0",
                "-map",
                "0:a:0?",
                "-vf",
                "pad=ceil(iw/2)*2:ceil(ih/2)*2",
                "-pix_fmt",
                "yuv420p",
            ]);
            if fmt == "webm" {
                cmd.args([
                    "-c:v",
                    "libvpx-vp9",
                    "-cpu-used",
                    "4",
                    "-row-mt",
                    "1",
                    "-b:v",
                    "0",
                    "-c:a",
                    "libopus",
                ]);
                // Lower VP9 CRF means higher quality. 80% keeps the former CRF 31.
                if quality == 100 {
                    cmd.args(["-lossless", "1"]);
                } else {
                    let crf = match quality {
                        95 => "18",
                        90 => "24",
                        85 => "28",
                        80 => "31",
                        75 => "35",
                        50 => "44",
                        _ => return Err("Qualidade WebM inválida.".into()),
                    };
                    cmd.args(["-crf", crf]);
                }
            } else {
                cmd.args([
                    "-c:v", "libx264", "-preset", "fast", "-crf", "20", "-c:a", "aac", "-b:a",
                    "192k",
                ]);
                if fmt != "mkv" {
                    cmd.args(["-movflags", "+faststart"]);
                }
            }
        }
        "gif" => {
            cmd.args(["-an","-map","0:V:0","-vf","fps=15,scale='min(720,iw)':-1:flags=lanczos,split[x][y];[x]palettegen=stats_mode=single[p];[y][p]paletteuse=new=1","-loop","0"]);
        }
        "mp3" | "wav" | "ogg" | "m4a" => {
            cmd.args(["-map", "0:a:0", "-vn"]);
            match fmt {
                "mp3" => cmd.args(["-c:a", "libmp3lame", "-q:a", "2", "-ac", "2"]),
                "wav" => cmd.args(["-c:a", "pcm_s16le"]),
                "ogg" => cmd.args(["-c:a", "libvorbis", "-q:a", "5"]),
                _ => cmd.args(["-c:a", "aac", "-b:a", "192k"]),
            };
        }
        _ => return Err("Formato inválido".into()),
    }
    let mut child = cmd.arg(dest).spawn().map_err(error)?;
    let mut stderr = child.stderr.take().unwrap();
    let log = std::thread::spawn(move || {
        let mut data = Vec::new();
        let _ = (&mut stderr).take(4096).read_to_end(&mut data);
        let _ = std::io::copy(&mut stderr, &mut std::io::sink());
        String::from_utf8_lossy(&data).into_owned()
    });
    loop {
        if job.cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Cancelado".into());
        }
        if let Some(status) = child.try_wait().map_err(error)? {
            if status.success() {
                return Ok(());
            }
            let msg = log.join().unwrap_or_default();
            return Err(if msg.contains("matches no streams") && fmt == "mp3" {
                "O arquivo não contém uma faixa de áudio.".into()
            } else {
                format!(
                    "Falha na conversão: {}",
                    msg.lines().next().unwrap_or("formato incompatível")
                )
            });
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
