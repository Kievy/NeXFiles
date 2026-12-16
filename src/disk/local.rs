//! Formatting a pendrive or memory card right here, without the
//! administrator prompt: Windows lets a normal user write to removable
//! volumes (Explorer's own Format does the same). NTFS, exFAT and FAT32 up to
//! 32 GB go through `fmifs.dll` (the engine behind Explorer's Format); bigger
//! FAT32 is written by our formatter straight to the volume.
//!
//! Anything else (fixed disks, other file systems, changing the partition
//! type) still goes to the elevated worker.

use super::dev::{RawDev, Region};
use super::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

/// The format `op` would run here without admin, or why not.
pub fn can(op: &Op, disks: &[Disk]) -> Option<(char, Part, u32)> {
    let Op::Format { disk, offset, fs, .. } = op else { return None };
    if !matches!(fs, Fs::Ntfs | Fs::ExFat | Fs::Fat32) {
        return None;
    }
    let d = disks.iter().find(|d| d.index == *disk)?;
    if d.system || d.dynamic || !(d.removable || matches!(d.bus.as_str(), "USB" | "SD" | "MMC")) {
        return None;
    }
    let p = d.part_at(*offset)?;
    let v = p.vol.as_ref()?;
    if p.kind != Kind::Data || p.logical || v.windows || v.pagefile || fs.size_problem(p.len).is_some() {
        return None;
    }
    Some((v.letter?, p.clone(), d.sector))
}

/// Start `plan` in this process when it is a single format of a removable
/// volume we can open for writing; `None` means "use the elevated worker".
pub fn launch(plan: &Plan, disks: &[Disk], ctx: eframe::egui::Context) -> Option<Run> {
    let [op] = plan.ops.as_slice() else { return None };
    let (letter, part, sector) = can(op, disks)?;
    let Op::Format { fs, label, .. } = op.clone() else { return None };
    // Cheap proof that Windows lets us write here (nothing is written).
    {
        use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
        win::open(&format!(r"\\.\{letter}:"), (GENERIC_READ | GENERIC_WRITE).0).ok()?;
    }
    if fs != Fs::Fat32 || part.len <= 32 * GB {
        fmifs()?;
    }
    let status = Arc::new(Mutex::new(Status { steps: 1, text: format!("Formatando em {}", fs.name()), frac: -1.0, ..Default::default() }));
    let st = status.clone();
    std::thread::spawn(move || {
        // Let the app's views let go of the drive first.
        std::thread::sleep(std::time::Duration::from_millis(400));
        let label: String = label.chars().take(fs.max_label()).collect();
        let res = if fs == Fs::Fat32 && part.len > 32 * GB {
            big_fat32(letter, &part, sector, &label, &st, &ctx)
        } else {
            format_ex(letter, fs, &label, &st, &ctx)
        };
        {
            let mut s = st.lock().unwrap();
            s.done = true;
            match res {
                Ok(()) => {
                    s.step = 1;
                    s.frac = 1.0;
                    s.text = "Concluído".into();
                }
                Err(e) => s.error = Some(e),
            }
        }
        ctx.request_repaint();
    });
    Some(Run { plan: plan.clone(), status })
}

// --- fmifs.dll ------------------------------------------------------------------

type Callback = unsafe extern "system" fn(cmd: u32, sub: u32, info: *mut c_void) -> u8;
type FormatExFn = unsafe extern "system" fn(root: *const u16, media: u32, fs: *const u16, label: *const u16, quick: i32, cluster: u32, cb: Callback);

fn fmifs() -> Option<FormatExFn> {
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    use windows::core::s;
    let name = crate::shell::wide("fmifs.dll");
    unsafe {
        let m = LoadLibraryExW(windows::core::PCWSTR(name.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
        GetProcAddress(m, s!("FormatEx")).map(|f| std::mem::transmute::<unsafe extern "system" fn() -> isize, FormatExFn>(f))
    }
}

/// FormatEx reports through a plain callback with no context pointer, so
/// one format runs at a time and talks through these.
struct Shared {
    status: Arc<Mutex<Status>>,
    ctx: eframe::egui::Context,
    ok: bool,
    denied: bool,
    error: Option<String>,
}
static SHARED: Mutex<Option<Shared>> = Mutex::new(None);
static BUSY: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn callback(cmd: u32, _sub: u32, info: *mut c_void) -> u8 {
    let mut g = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    let Some(sh) = g.as_mut() else { return 1 };
    match cmd {
        // PROGRESS: percent done.
        0 if !info.is_null() => {
            let pct = unsafe { *(info as *const u32) };
            sh.status.lock().unwrap().frac = (pct as f32 / 100.0).clamp(0.0, 1.0);
            sh.ctx.request_repaint();
        }
        // DONE: success flag.
        11 if !info.is_null() => sh.ok = unsafe { *(info as *const u8) } != 0,
        _ => {
            let why = match cmd {
                3 => "Este sistema de arquivos não é compatível com esta unidade.",
                6 => {
                    sh.denied = true;
                    "O Windows não deu permissão para formatar esta unidade."
                }
                7 | 28 => "A unidade está protegida contra gravação.",
                8 => "A unidade está em uso. Feche os arquivos e programas abertos nela e tente de novo.",
                9 => "Esta unidade não aceita formatação rápida.",
                12 => "O nome escolhido não é válido para este sistema de arquivos.",
                16 | 17 => "O tamanho de cluster não serve para esta unidade.",
                18 => "A unidade é pequena demais para este sistema de arquivos.",
                19 => "A unidade é grande demais para este sistema de arquivos.",
                20 | 24 => "A unidade não está pronta (foi removida?).",
                _ => return 1,
            };
            sh.error.get_or_insert_with(|| why.to_string());
        }
    }
    1
}

fn format_ex(letter: char, fs: Fs, label: &str, status: &Arc<Mutex<Status>>, ctx: &eframe::egui::Context) -> Result<(), String> {
    use windows::Win32::Storage::FileSystem::GetDriveTypeW;
    let f = fmifs().ok_or("O componente de formatação do Windows (fmifs.dll) não está disponível.")?;
    if BUSY.swap(true, Ordering::SeqCst) {
        return Err("Já há uma formatação em andamento.".into());
    }
    *SHARED.lock().unwrap_or_else(|e| e.into_inner()) = Some(Shared { status: status.clone(), ctx: ctx.clone(), ok: false, denied: false, error: None });
    let root = crate::shell::wide(&format!("{letter}:\\"));
    let fsname = crate::shell::wide(match fs {
        Fs::Ntfs => "NTFS",
        Fs::ExFat => "exFAT",
        _ => "FAT32",
    });
    let lab = crate::shell::wide(label);
    // FMIFS_MEDIA_TYPE: 11 removable, 12 fixed.
    let media = if unsafe { GetDriveTypeW(windows::core::PCWSTR(root.as_ptr())) } == 2 { 11 } else { 12 };
    unsafe { f(root.as_ptr(), media, fsname.as_ptr(), lab.as_ptr(), 1, 0, callback) };
    let sh = SHARED.lock().unwrap_or_else(|e| e.into_inner()).take();
    BUSY.store(false, Ordering::SeqCst);
    match sh {
        Some(Shared { ok: true, .. }) => Ok(()),
        Some(Shared { denied: true, .. }) => {
            // Try again the usual way, with the administrator prompt.
            status.lock().unwrap().admin = true;
            Err("O Windows pediu permissão de administrador.".into())
        }
        Some(Shared { error: Some(e), .. }) => Err(e),
        _ => Err("O Windows não conseguiu formatar a unidade.".into()),
    }
}

// --- FAT32 above 32 GB --------------------------------------------------------------

fn big_fat32(letter: char, p: &Part, sector: u32, label: &str, status: &Arc<Mutex<Status>>, ctx: &eframe::egui::Context) -> Result<(), String> {
    use windows::Win32::System::Ioctl::{FSCTL_ALLOW_EXTENDED_DASD_IO, FSCTL_DISMOUNT_VOLUME, FSCTL_LOCK_VOLUME};
    let mut dev = RawDev::open(&format!(r"\\.\{letter}:"), sector).map_err(|e| format!("Não foi possível abrir a unidade: {e}"))?;
    let h = win::Handle(dev.h);
    let locked = (0..20).any(|_| {
        let ok = win::ioctl(&h, FSCTL_LOCK_VOLUME, None, &mut []).is_ok();
        if !ok {
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        ok
    });
    // `h` borrows RawDev's handle: never let it close it.
    std::mem::forget(h);
    if !locked {
        return Err("A unidade está em uso. Feche os arquivos e programas abertos nela e tente de novo.".into());
    }
    let h = win::Handle(dev.h);
    let _ = win::ioctl(&h, FSCTL_ALLOW_EXTENDED_DASD_IO, None, &mut []);
    let dis = win::ioctl(&h, FSCTL_DISMOUNT_VOLUME, None, &mut []);
    std::mem::forget(h);
    dis.map_err(|e| format!("Não foi possível desmontar a unidade: {e}"))?;
    let mut region = Region { dev: &mut dev, base: 0, len: p.len };
    let st = status.clone();
    let ctx2 = ctx.clone();
    fat32::format(&mut region, p.len, sector, p.offset / sector as u64, label, &mut |f| {
        st.lock().unwrap().frac = f.clamp(0.0, 1.0);
        ctx2.request_repaint();
    })
    .map_err(|e| format!("Falha ao gravar o FAT32: {e}"))?;
    // Closing the handle unlocks the volume; Windows mounts the new FAT32.
    drop(dev);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disk(bus: &str, removable: bool, system: bool) -> Disk {
        let vol = Vol { guid: String::new(), letter: Some('Q'), fs: "NTFS".into(), label: "X".into(), size: 8 * GB, free: GB, windows: false, pagefile: false };
        let p = Part { number: 1, offset: MB, len: 8 * GB, kind: Kind::Data, logical: false, vol: Some(vol) };
        Disk { index: 7, model: "T".into(), bus: bus.into(), removable, size: 9 * GB, sector: 512, style: Style::Mbr, usable: (512, 9 * GB), parts: vec![p], system, dynamic: false }
    }

    fn fmt(fs: Fs) -> Op {
        Op::Format { disk: 7, offset: MB, fs, label: "A".into() }
    }

    #[test]
    fn only_removable_windows_fs() {
        assert!(can(&fmt(Fs::ExFat), &[disk("USB", false, false)]).is_some());
        assert!(can(&fmt(Fs::Fat32), &[disk("", true, false)]).is_some());
        assert!(can(&fmt(Fs::Ntfs), &[disk("SATA", false, false)]).is_none());
        assert!(can(&fmt(Fs::Ntfs), &[disk("USB", true, true)]).is_none());
        assert!(can(&fmt(Fs::Ext4), &[disk("USB", true, false)]).is_none());
        let mut d = disk("USB", true, false);
        d.parts[0].kind = Kind::Efi;
        assert!(can(&fmt(Fs::Ntfs), &[d]).is_none());
    }

    #[test]
    fn fmifs_loads() {
        assert!(fmifs().is_some());
    }
}
