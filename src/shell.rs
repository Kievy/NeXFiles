//! Windows integration: shell verbs, native file operations (with Explorer's
//! progress/conflict UI and undo), file clipboard interop, DWM backdrops,
//! drives, known folders, Recycle Bin and recent items.

use std::ffi::{OsStr, c_void};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND};
use windows::Win32::Graphics::Dwm::{
    DWMSBT_MAINWINDOW, DWMSBT_NONE, DWMSBT_TABBEDWINDOW, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmExtendFrameIntoClientArea,
    DwmSetWindowAttribute,
};
use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, IPersistFile, STGM_READ};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW,
    SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{CF_HDROP, DROPEFFECT};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState;
use windows::Win32::UI::Shell::{
    DROPFILES, DragQueryFileW, FO_COPY, FO_DELETE, FO_MOVE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOCONFIRMMKDIR,
    FOF_NOERRORUI, FOF_RENAMEONCOLLISION, FOF_SILENT, FOF_WANTNUKEWARNING, FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures,
    FOLDERID_Profile, FOLDERID_Videos, HDROP, IShellLinkW, KF_FLAG_DEFAULT, SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW,
    SHAddToRecentDocs, SHEmptyRecycleBinW, SHFILEOPSTRUCTW, SHFileOperationW, SHGetKnownFolderPath, SHQUERYRBINFO, SHQueryRecycleBinW,
    ShellExecuteExW, ShellExecuteW, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{Interface, PCWSTR, w};

/// HWND that can cross threads (it's just a handle value).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hwnd(pub isize);

impl Hwnd {
    pub fn get(self) -> HWND {
        HWND(self.0 as *mut c_void)
    }
}

pub fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}

/// "a\0b\0\0" list used by SHFileOperation and CF_HDROP.
fn double_null(paths: &[PathBuf]) -> Vec<u16> {
    let mut v = Vec::new();
    for p in paths {
        v.extend(p.as_os_str().encode_wide());
        v.push(0);
    }
    v.push(0);
    v
}

pub fn com_init() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
}

// ---------------------------------------------------------------------------
// Opening things

/// Open a web page in the default browser.
pub fn open_url(url: &str) {
    let u: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        ShellExecuteW(None, w!("open"), PCWSTR(u.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

pub fn open(path: &Path) -> Result<(), String> {
    let file = wide(path);
    let dir = path.parent().map(wide);
    let r = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            dir.as_ref().map(|d| PCWSTR(d.as_ptr())).unwrap_or(PCWSTR::null()),
            SW_SHOWNORMAL,
        )
    };
    if (r.0 as isize) <= 32 { Err(format!("Não foi possível abrir \"{}\"", crate::util::display_name(path))) } else { Ok(()) }
}

fn invoke_verb(hwnd: Hwnd, path: &Path, verb: PCWSTR) -> Result<(), String> {
    let file = wide(path);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_INVOKEIDLIST,
        hwnd: hwnd.get(),
        lpVerb: verb,
        lpFile: PCWSTR(file.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut info) }.map_err(|e| e.message())
}

pub fn open_with(hwnd: Hwnd, path: &Path) -> Result<(), String> {
    invoke_verb(hwnd, path, w!("openas"))
}

pub fn properties(hwnd: Hwnd, path: &Path) -> Result<(), String> {
    invoke_verb(hwnd, path, w!("properties"))
}

/// Result of dragging items out of the window with OLE.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DragOutcome {
    Cancelled,
    Copied,
    Moved,
    Linked,
}

/// Start a real OLE drag (to Explorer, the desktop, other apps) for `paths`.
/// Blocks in the system's modal drag loop until the drop or cancel. Must run
/// on the UI thread, where winit has already initialised OLE.
pub fn drag_out(hwnd: Hwnd, paths: &[PathBuf]) -> Result<DragOutcome, String> {
    use windows::Win32::System::Com::{IBindCtx, IDataObject};
    use windows::Win32::System::Ole::{DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, IDropSource};
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{BHID_DataObject, ILFree, SHCreateShellItemArrayFromIDLists, SHDoDragDrop, SHParseDisplayName};
    unsafe {
        let mut pidls: Vec<*mut ITEMIDLIST> = Vec::with_capacity(paths.len());
        for p in paths {
            let w = wide(p);
            let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
            if SHParseDisplayName(PCWSTR(w.as_ptr()), None::<&IBindCtx>, &mut pidl, 0, None).is_ok() && !pidl.is_null() {
                pidls.push(pidl);
            }
        }
        let result = (|| {
            if pidls.is_empty() {
                return Err("Nada para arrastar".to_string());
            }
            let list: Vec<*const ITEMIDLIST> = pidls.iter().map(|p| *p as *const _).collect();
            let items = SHCreateShellItemArrayFromIDLists(&list).map_err(|e| e.message())?;
            let data: IDataObject = items.BindToHandler(None::<&IBindCtx>, &BHID_DataObject).map_err(|e| e.message())?;
            let allowed = DROPEFFECT(DROPEFFECT_COPY.0 | DROPEFFECT_MOVE.0 | DROPEFFECT_LINK.0);
            let effect = SHDoDragDrop(Some(hwnd.get()), &data, None::<&IDropSource>, allowed).map_err(|e| e.message())?;
            Ok(if effect.0 & DROPEFFECT_MOVE.0 != 0 {
                DragOutcome::Moved
            } else if effect.0 & DROPEFFECT_COPY.0 != 0 {
                DragOutcome::Copied
            } else if effect.0 & DROPEFFECT_LINK.0 != 0 {
                DragOutcome::Linked
            } else {
                DragOutcome::Cancelled
            })
        })();
        for p in pidls {
            ILFree(Some(p as *const _));
        }
        result
    }
}

pub fn show_in_explorer(path: &Path) {
    let _ = std::process::Command::new("explorer.exe").arg(format!("/select,{}", path.display())).spawn();
}

pub fn open_terminal(dir: &Path) {
    use std::process::Command;
    if Command::new("wt.exe").arg("-d").arg(dir).spawn().is_ok() {
        return;
    }
    let _ = Command::new("powershell.exe").current_dir(dir).arg("-NoExit").spawn();
}

pub fn open_recycle_bin() {
    let _ = std::process::Command::new("explorer.exe").arg("shell:RecycleBinFolder").spawn();
}

// ---------------------------------------------------------------------------
// File operations (run these off the UI thread)

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileOp {
    Copy,
    Move,
    Recycle,
    DeletePermanently,
}

/// Runs a native shell file operation. Returns Ok(true) if the user aborted.
pub fn file_operation(hwnd: Hwnd, op: FileOp, sources: &[PathBuf], dest: Option<&Path>) -> Result<bool, String> {
    com_init();
    let from = double_null(sources);
    let to = dest.map(|d| double_null(&[d.to_path_buf()]));
    let mut flags = FOF_NOCONFIRMMKDIR.0;
    let func = match op {
        FileOp::Copy => {
            // Copying into the same folder makes "x - Copia" instead of conflicting.
            if dest.is_some_and(|d| sources.iter().all(|s| s.parent() == Some(d))) {
                flags |= FOF_RENAMEONCOLLISION.0;
            }
            FO_COPY
        }
        FileOp::Move => FO_MOVE,
        FileOp::Recycle => {
            // Progress is our own card; Windows still warns if an item is
            // too big for the Recycle Bin (it would be deleted for good).
            flags |= FOF_ALLOWUNDO.0 | FOF_NOCONFIRMATION.0 | FOF_SILENT.0 | FOF_NOERRORUI.0 | FOF_WANTNUKEWARNING.0;
            FO_DELETE
        }
        FileOp::DeletePermanently => {
            flags |= FOF_NOCONFIRMATION.0 | FOF_SILENT.0 | FOF_NOERRORUI.0;
            FO_DELETE
        }
    };
    let mut s = SHFILEOPSTRUCTW {
        hwnd: hwnd.get(),
        wFunc: func,
        pFrom: PCWSTR(from.as_ptr()),
        pTo: to.as_ref().map(|t| PCWSTR(t.as_ptr())).unwrap_or(PCWSTR::null()),
        fFlags: flags as u16,
        ..Default::default()
    };
    let r = unsafe { SHFileOperationW(&mut s) };
    if r != 0 && !s.fAnyOperationsAborted.as_bool() {
        return Err(match r {
            0x20 | 0x05 => "Um item está em uso ou sem permissão; nada foi excluído".to_string(),
            0x7C | 0x02 | 0x402 => "Um item não foi encontrado".to_string(),
            _ => format!("A operação falhou (código 0x{r:X})"),
        });
    }
    Ok(s.fAnyOperationsAborted.as_bool())
}

// ---------------------------------------------------------------------------
// Clipboard (CF_HDROP + "Preferred DropEffect", interoperable with Explorer)

pub fn set_clipboard_files(hwnd: Hwnd, paths: &[PathBuf], cut: bool) -> Result<(), String> {
    unsafe {
        OpenClipboard(Some(hwnd.get())).map_err(|e| e.message())?;
        let result = (|| -> windows::core::Result<()> {
            EmptyClipboard()?;
            let list = double_null(paths);
            let header = std::mem::size_of::<DROPFILES>();
            let hmem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, header + list.len() * 2)?;
            let p = GlobalLock(hmem) as *mut u8;
            let df = p as *mut DROPFILES;
            (*df).pFiles = header as u32;
            (*df).fWide = true.into();
            std::ptr::copy_nonoverlapping(list.as_ptr() as *const u8, p.add(header), list.len() * 2);
            let _ = GlobalUnlock(hmem);
            SetClipboardData(CF_HDROP.0 as u32, Some(HANDLE(hmem.0)))?;

            let fmt = RegisterClipboardFormatW(w!("Preferred DropEffect"));
            let heff = GlobalAlloc(GMEM_MOVEABLE, 4)?;
            *(GlobalLock(heff) as *mut u32) = if cut { 2 } else { 5 };
            let _ = GlobalUnlock(heff);
            SetClipboardData(fmt, Some(HANDLE(heff.0)))?;
            Ok(())
        })();
        let _ = CloseClipboard();
        result.map_err(|e| e.message())
    }
}

/// Files on the clipboard (from us or Explorer) and whether they were cut.
pub fn get_clipboard_files(hwnd: Hwnd) -> Option<(Vec<PathBuf>, bool)> {
    unsafe {
        IsClipboardFormatAvailable(CF_HDROP.0 as u32).ok()?;
        OpenClipboard(Some(hwnd.get())).ok()?;
        let mut files = Vec::new();
        let mut cut = false;
        if let Ok(h) = GetClipboardData(CF_HDROP.0 as u32) {
            let hdrop = HDROP(h.0);
            let n = DragQueryFileW(hdrop, u32::MAX, None);
            for i in 0..n {
                let len = DragQueryFileW(hdrop, i, None) as usize;
                let mut buf = vec![0u16; len + 1];
                DragQueryFileW(hdrop, i, Some(&mut buf));
                files.push(PathBuf::from(String::from_utf16_lossy(&buf[..len])));
            }
            let fmt = RegisterClipboardFormatW(w!("Preferred DropEffect"));
            if let Ok(h) = GetClipboardData(fmt) {
                let g = HGLOBAL(h.0);
                let p = GlobalLock(g) as *const u32;
                if !p.is_null() {
                    cut = *p & 2 != 0;
                    let _ = GlobalUnlock(g);
                }
            }
        }
        let _ = CloseClipboard();
        (!files.is_empty()).then_some((files, cut))
    }
}

pub fn clipboard_has_files() -> bool {
    unsafe { IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_ok() }
}

/// Key state straight from Win32 (egui-winit eats Ctrl+V when the clipboard holds files).
pub fn key_down(vk: u16) -> bool {
    unsafe { (GetKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

// ---------------------------------------------------------------------------
// Window chrome

pub fn apply_backdrop(hwnd: Hwnd, backdrop: crate::settings::Backdrop, dark: bool) {
    use crate::settings::Backdrop;
    let h = hwnd.get();
    unsafe {
        let dark_flag: i32 = dark as i32;
        let _ = DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark_flag as *const _ as *const c_void, 4);
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, &corner as *const _ as *const c_void, 4);
        let kind = match backdrop {
            Backdrop::Solid => DWMSBT_NONE,
            Backdrop::Mica => DWMSBT_MAINWINDOW,
            Backdrop::MicaAlt => DWMSBT_TABBEDWINDOW,
            Backdrop::Acrylic => DWMSBT_TRANSIENTWINDOW,
        };
        let _ = DwmSetWindowAttribute(h, DWMWA_SYSTEMBACKDROP_TYPE, &kind as *const _ as *const c_void, 4);
        // A 1px extended frame keeps the DWM drop shadow on the borderless
        // window. (Extending over the whole client area would make DWM paint
        // ghost caption buttons.) The backdrop shows through our transparent
        // pixels because the window is created with per-pixel alpha.
        let m = MARGINS { cxLeftWidth: 0, cxRightWidth: 0, cyTopHeight: 1, cyBottomHeight: 0 };
        let _ = DwmExtendFrameIntoClientArea(h, &m);
    }
}

// ---------------------------------------------------------------------------
// Places

#[derive(Clone, Debug)]
pub struct KnownFolders {
    pub home: PathBuf,
    pub desktop: Option<PathBuf>,
    pub documents: Option<PathBuf>,
    pub downloads: Option<PathBuf>,
    pub pictures: Option<PathBuf>,
    pub music: Option<PathBuf>,
    pub videos: Option<PathBuf>,
    pub onedrive: Option<PathBuf>,
}

fn known(id: &windows::core::GUID) -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const c_void));
        s.map(PathBuf::from).filter(|p| p.exists())
    }
}

/// The OneDrive folder, only when a OneDrive account is actually configured.
/// The `OneDrive` environment variable alone outlives uninstalls, so the
/// account's `UserFolder` in the registry is what counts.
fn onedrive_folder() -> Option<PathBuf> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
    let accounts = std::iter::once("Personal".to_string()).chain((1..=9).map(|i| format!("Business{i}")));
    for acc in accounts {
        let key = wide(OsStr::new(&format!("Software\\Microsoft\\OneDrive\\Accounts\\{acc}")));
        let mut buf = [0u16; 1024];
        let mut size = (buf.len() * 2) as u32;
        let ok = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                PCWSTR(key.as_ptr()),
                w!("UserFolder"),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr() as *mut _),
                Some(&mut size),
            )
        };
        if ok.is_ok() {
            let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let p = PathBuf::from(String::from_utf16_lossy(&buf[..n]));
            if !p.as_os_str().is_empty() && p.is_dir() {
                return Some(p);
            }
        }
    }
    None
}

impl KnownFolders {
    pub fn load() -> Self {
        let home = known(&FOLDERID_Profile)
            .or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from(r"C:\"));
        KnownFolders {
            desktop: known(&FOLDERID_Desktop),
            documents: known(&FOLDERID_Documents),
            downloads: known(&FOLDERID_Downloads),
            pictures: known(&FOLDERID_Pictures),
            music: known(&FOLDERID_Music),
            videos: known(&FOLDERID_Videos),
            onedrive: onedrive_folder(),
            home,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriveKind {
    Fixed,
    Removable,
    Network,
    Optical,
    Other,
}

#[derive(Clone, Debug)]
pub struct Drive {
    pub root: PathBuf,
    pub letter: char,
    pub label: String,
    pub kind: DriveKind,
    pub total: u64,
    pub free: u64,
    /// Holds Windows: no formatting or ejecting.
    pub system: bool,
    /// On a USB/removable disk that "Ejetar" can safely remove.
    pub ejectable: bool,
}

impl Drive {
    pub fn title(&self) -> String {
        if self.label.is_empty() {
            let name = match self.kind {
                DriveKind::Fixed => "Disco Local",
                DriveKind::Removable => "Unidade removível",
                DriveKind::Network => "Unidade de rede",
                DriveKind::Optical => "Unidade óptica",
                DriveKind::Other => "Unidade",
            };
            format!("{name} ({}:)", self.letter)
        } else {
            format!("{} ({}:)", self.label, self.letter)
        }
    }

    pub fn used_fraction(&self) -> f32 {
        if self.total == 0 { 0.0 } else { 1.0 - self.free as f32 / self.total as f32 }
    }
}

/// File system name of a drive ("NTFS", "FAT32", …).
pub fn volume_fs(root: &Path) -> String {
    let w = wide(root);
    let mut fs = [0u16; 64];
    match unsafe { GetVolumeInformationW(PCWSTR(w.as_ptr()), None, None, None, None, Some(&mut fs)) } {
        Ok(()) => String::from_utf16_lossy(&fs[..fs.iter().position(|&c| c == 0).unwrap_or(0)]),
        Err(_) => String::new(),
    }
}

pub fn disk_space(path: &Path) -> Option<(u64, u64)> {
    let w = wide(path);
    let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
    unsafe { GetDiskFreeSpaceExW(PCWSTR(w.as_ptr()), Some(&mut avail), Some(&mut total), Some(&mut free)) }.ok()?;
    Some((avail, total))
}

/// Enumerate drives. Can block briefly on network/optical drives: call off-thread.
pub fn drives() -> Vec<Drive> {
    let mask = unsafe { GetLogicalDrives() };
    let sys = crate::disk::win::windows_letter();
    let mut out = Vec::new();
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let root = PathBuf::from(format!("{letter}:\\"));
        let w = wide(&root);
        let kind = match unsafe { GetDriveTypeW(PCWSTR(w.as_ptr())) } {
            2 => DriveKind::Removable,
            3 => DriveKind::Fixed,
            4 => DriveKind::Network,
            5 => DriveKind::Optical,
            _ => DriveKind::Other,
        };
        let mut name = [0u16; 261];
        let label = unsafe { GetVolumeInformationW(PCWSTR(w.as_ptr()), Some(&mut name), None, None, None, None) }
            .ok()
            .map(|_| String::from_utf16_lossy(&name[..name.iter().position(|&c| c == 0).unwrap_or(0)]));
        let system = sys == Some(letter);
        let ejectable = !system && (kind == DriveKind::Removable || (kind == DriveKind::Fixed && crate::disk::win::removable_letter(letter)));
        let Some((free, total)) = disk_space(&root) else {
            // No media in the drive.
            if kind == DriveKind::Optical || kind == DriveKind::Removable {
                continue;
            }
            out.push(Drive { root, letter, label: label.unwrap_or_default(), kind, total: 0, free: 0, system, ejectable });
            continue;
        };
        out.push(Drive { root, letter, label: label.unwrap_or_default(), kind, total, free, system, ejectable });
    }
    out
}

// ---------------------------------------------------------------------------
// Recycle Bin

pub fn recycle_bin_info() -> (u64, u64) {
    query_bin().unwrap_or_default()
}

pub fn bin_is_empty() -> bool {
    matches!(query_bin(), Some((_, 0)))
}

fn query_bin() -> Option<(u64, u64)> {
    let mut info = SHQUERYRBINFO { cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
    match unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut info) } {
        Ok(()) => Some((info.i64Size.max(0) as u64, info.i64NumItems.max(0) as u64)),
        Err(_) => None,
    }
}

/// Empty the bin without any shell UI (SHERB_NOCONFIRMATION | NOPROGRESSUI | NOSOUND).
pub fn empty_recycle_bin_quiet() {
    unsafe {
        let _ = SHEmptyRecycleBinW(None, PCWSTR::null(), 0x1 | 0x2 | 0x4);
    }
}

/// Let Windows page out what we aren't using (called when minimized).
pub fn trim_working_set() {
    use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

// ---------------------------------------------------------------------------
// Recent items (%APPDATA%\Microsoft\Windows\Recent\*.lnk)

pub fn resolve_shortcut(lnk: &Path) -> Option<PathBuf> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let pf: IPersistFile = link.cast().ok()?;
        let w = wide(lnk);
        pf.Load(PCWSTR(w.as_ptr()), STGM_READ).ok()?;
        let mut buf = [0u16; 1024];
        link.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
        let len = buf.iter().position(|&c| c == 0).unwrap_or(0);
        (len > 0).then(|| PathBuf::from(String::from_utf16_lossy(&buf[..len])))
    }
}

/// `.lnk` files in the user's Recent folder.
fn recent_links() -> Vec<std::fs::DirEntry> {
    let Some(appdata) = std::env::var_os("APPDATA") else { return Vec::new() };
    let dir = PathBuf::from(appdata).join(r"Microsoft\Windows\Recent");
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    rd.flatten().filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk"))).collect()
}

/// Clear Windows' recent items list (the same list Explorer and Start use).
/// The files themselves are untouched. Blocking: call off-thread.
pub fn clear_recent_items() {
    // SHARD_PIDL with a null pointer clears the whole list.
    unsafe { SHAddToRecentDocs(1, None) };
    // Anything the shell left behind.
    for e in recent_links() {
        let _ = std::fs::remove_file(e.path());
    }
}

/// Drop `paths` from the recent items list. Blocking: call off-thread.
pub fn remove_recent_items(paths: &[PathBuf]) {
    com_init();
    let key = |p: &Path| p.to_string_lossy().to_lowercase();
    let wanted: std::collections::HashSet<String> = paths.iter().map(|p| key(p)).collect();
    for e in recent_links() {
        if resolve_shortcut(&e.path()).is_some_and(|t| wanted.contains(&key(&t))) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Recently used files/folders, newest first. Blocking: call off-thread.
pub fn recent_items(limit: usize) -> Vec<PathBuf> {
    com_init();
    let mut links: Vec<(std::time::SystemTime, PathBuf)> = recent_links()
        .into_iter()
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    links.sort_by(|a, b| b.0.cmp(&a.0));
    let mut seen = std::collections::HashSet::new();
    links
        .into_iter()
        .filter_map(|(_, l)| resolve_shortcut(&l))
        .filter(|p| p.exists() && seen.insert(p.clone()))
        .take(limit)
        .collect()
}

// ---------------------------------------------------------------------------
// Attributes, volumes, associations, folder picker, user SID

const ATTR_READONLY: u32 = 0x1;
const ATTR_HIDDEN: u32 = 0x2;

fn attrs(path: &Path) -> Option<u32> {
    use windows::Win32::Storage::FileSystem::GetFileAttributesW;
    let w = wide(path);
    let a = unsafe { GetFileAttributesW(PCWSTR(w.as_ptr())) };
    (a != u32::MAX).then_some(a)
}

fn set_attr_bit(path: &Path, bit: u32, on: bool) -> Result<(), String> {
    use windows::Win32::Storage::FileSystem::{FILE_FLAGS_AND_ATTRIBUTES, SetFileAttributesW};
    let a = attrs(path).ok_or("Item não encontrado")?;
    let new = if on { a | bit } else { a & !bit };
    if new == a {
        return Ok(());
    }
    let w = wide(path);
    unsafe { SetFileAttributesW(PCWSTR(w.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(new)) }.map_err(|e| e.message())
}

pub fn is_readonly(path: &Path) -> bool {
    attrs(path).is_some_and(|a| a & ATTR_READONLY != 0)
}

pub fn is_hidden(path: &Path) -> bool {
    attrs(path).is_some_and(|a| a & ATTR_HIDDEN != 0)
}

pub fn set_readonly(path: &Path, on: bool) -> Result<(), String> {
    set_attr_bit(path, ATTR_READONLY, on)
}

pub fn set_hidden(path: &Path, on: bool) -> bool {
    set_attr_bit(path, ATTR_HIDDEN, on).is_ok()
}

/// Allocation unit of the volume holding `path` (for "size on disk").
pub fn cluster_size(path: &Path) -> u64 {
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceW;
    let root: PathBuf = path.components().take(2).collect();
    let w = wide(&root);
    let (mut spc, mut bps) = (0u32, 0u32);
    match unsafe { GetDiskFreeSpaceW(PCWSTR(w.as_ptr()), Some(&mut spc), Some(&mut bps), None, None) } {
        Ok(()) if spc > 0 && bps > 0 => spc as u64 * bps as u64,
        _ => 4096,
    }
}

/// File system name ("NTFS", "exFAT"…) of a volume root.
pub fn filesystem(root: &Path) -> Option<String> {
    let w = wide(root);
    let mut fs = [0u16; 64];
    unsafe { GetVolumeInformationW(PCWSTR(w.as_ptr()), None, None, None, None, Some(&mut fs)) }.ok()?;
    Some(String::from_utf16_lossy(&fs[..fs.iter().position(|&c| c == 0).unwrap_or(0)]))
}

/// Friendly name of the app that opens files with this extension.
pub fn opens_with(ext: &str) -> Option<String> {
    use windows::Win32::UI::Shell::{ASSOCF_NONE, ASSOCSTR_FRIENDLYAPPNAME, AssocQueryStringW};
    if ext.is_empty() {
        return None;
    }
    let assoc = wide(format!(".{ext}"));
    let mut buf = [0u16; 260];
    let mut len = buf.len() as u32;
    let hr = unsafe {
        AssocQueryStringW(ASSOCF_NONE, ASSOCSTR_FRIENDLYAPPNAME, PCWSTR(assoc.as_ptr()), PCWSTR::null(), Some(windows::core::PWSTR(buf.as_mut_ptr())), &mut len)
    };
    if hr.is_err() {
        return None;
    }
    let s = String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(0)]);
    (!s.is_empty()).then_some(s)
}

/// The current user's SID ("S-1-5-21-…"): names their Recycle Bin folders.
pub fn user_sid() -> Option<String> {
    use windows::Win32::Foundation::{CloseHandle, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let mut buf = vec![0u8; 256];
        let mut len = 0u32;
        let r = GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr() as *mut c_void), buf.len() as u32, &mut len);
        let _ = CloseHandle(token);
        r.ok()?;
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut s = windows::core::PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut s).ok()?;
        let out = s.to_string().ok();
        LocalFree(Some(HLOCAL(s.0 as *mut c_void)));
        out
    }
}
