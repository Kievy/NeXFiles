//! Windows side: enumerating disks and volumes (works without admin), and
//! the low-level calls the elevated worker needs (locking volumes, reading
//! the NTFS bitmap, rewriting the partition table).

use super::*;
use crate::shell::wide;
use std::ffi::c_void;
use std::io;
use windows::Win32::Foundation::{CloseHandle, HANDLE, MAX_PATH};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::*;
use windows::core::PCWSTR;

const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;

/// A handle closed on drop.
pub struct Handle(pub HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

pub fn open(path: &str, access: u32) -> io::Result<Handle> {
    let w = wide(path);
    let h = unsafe { CreateFileW(PCWSTR(w.as_ptr()), access, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) }
        .map_err(io::Error::from)?;
    Ok(Handle(h))
}

pub fn ioctl(h: &Handle, code: u32, input: Option<&[u8]>, out: &mut [u8]) -> io::Result<usize> {
    let mut n = 0u32;
    unsafe {
        DeviceIoControl(
            h.0,
            code,
            input.map(|i| i.as_ptr() as *const c_void),
            input.map(|i| i.len() as u32).unwrap_or(0),
            (!out.is_empty()).then_some(out.as_mut_ptr() as *mut c_void),
            out.len() as u32,
            Some(&mut n),
            None,
        )
    }
    .map_err(io::Error::from)?;
    Ok(n as usize)
}

/// Grow the output buffer until the ioctl fits.
fn ioctl_grow(h: &Handle, code: u32, input: Option<&[u8]>, start: usize) -> io::Result<Vec<u8>> {
    let mut size = start;
    loop {
        // u64 backing keeps the structures aligned.
        let mut buf = vec![0u64; size / 8];
        let bytes = unsafe { std::slice::from_raw_parts_mut(buf.as_mut_ptr() as *mut u8, size) };
        match ioctl(h, code, input, bytes) {
            Ok(n) => return Ok(bytes[..n].to_vec()),
            Err(e) if matches!(e.raw_os_error(), Some(122) | Some(234)) && size < (1 << 22) => size *= 4,
            Err(e) => return Err(e),
        }
    }
}

/// Read a plain Win32 structure at `at`. Drivers may return fewer bytes than
/// the structure (an empty partition table, a volume with no extents): the
/// missing tail reads as zeros instead of failing.
fn read<T: Copy>(b: &[u8], at: usize) -> T {
    let size = std::mem::size_of::<T>();
    let mut tmp = vec![0u64; size.div_ceil(8)];
    let bytes = unsafe { std::slice::from_raw_parts_mut(tmp.as_mut_ptr() as *mut u8, size) };
    if at < b.len() {
        let n = (b.len() - at).min(size);
        bytes[..n].copy_from_slice(&b[at..at + n]);
    }
    unsafe { std::ptr::read_unaligned(bytes.as_ptr() as *const T) }
}

pub fn drive_path(index: u32) -> String {
    format!(r"\\.\PhysicalDrive{index}")
}

struct RawLayout {
    style: Style,
    usable: Option<(u64, u64)>,
    parts: Vec<PARTITION_INFORMATION_EX>,
}

fn layout(h: &Handle) -> io::Result<RawLayout> {
    let b = ioctl_grow(h, IOCTL_DISK_GET_DRIVE_LAYOUT_EX, None, 16 * 1024)?;
    let head: DRIVE_LAYOUT_INFORMATION_EX = read(&b, 0);
    let style = match PARTITION_STYLE(head.PartitionStyle as i32) {
        PARTITION_STYLE_GPT => Style::Gpt,
        PARTITION_STYLE_MBR => Style::Mbr,
        _ => Style::Raw,
    };
    let usable = (style == Style::Gpt).then(|| {
        let g = unsafe { head.Anonymous.Gpt };
        (g.StartingUsableOffset as u64, (g.StartingUsableOffset + g.UsableLength) as u64)
    });
    let first = std::mem::offset_of!(DRIVE_LAYOUT_INFORMATION_EX, PartitionEntry);
    let sz = std::mem::size_of::<PARTITION_INFORMATION_EX>();
    let parts = (0..head.PartitionCount as usize).filter(|i| first + (i + 1) * sz <= b.len()).map(|i| read(&b, first + i * sz)).collect();
    Ok(RawLayout { style, usable, parts })
}

fn device_info(h: &Handle) -> (String, String, bool) {
    let mut q = STORAGE_PROPERTY_QUERY { PropertyId: StorageDeviceProperty, QueryType: PropertyStandardQuery, ..Default::default() };
    let input = unsafe { std::slice::from_raw_parts(&mut q as *mut _ as *const u8, std::mem::size_of::<STORAGE_PROPERTY_QUERY>()) };
    let mut out = vec![0u8; 4096];
    let Ok(n) = ioctl(h, IOCTL_STORAGE_QUERY_PROPERTY, Some(input), &mut out) else {
        return ("Disco".into(), String::new(), false);
    };
    let d: STORAGE_DEVICE_DESCRIPTOR = read(&out, 0);
    let s = |off: u32| -> String {
        if off == 0 || off as usize >= n {
            return String::new();
        }
        let raw = &out[off as usize..n];
        let end = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
        String::from_utf8_lossy(&raw[..end]).trim().to_string()
    };
    let model = [s(d.VendorIdOffset), s(d.ProductIdOffset)].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ");
    let bus = match d.BusType.0 {
        1 => "SCSI",
        3 => "ATA",
        7 => "USB",
        8 => "RAID",
        10 => "SAS",
        11 => "SATA",
        12 => "SD",
        13 => "MMC",
        14 => "Virtual",
        15 => "Virtual",
        17 => "NVMe",
        _ => "",
    };
    (if model.is_empty() { "Disco".into() } else { model }, bus.into(), d.RemovableMedia != 0)
}

/// Every volume: (guid path, disk number, start offset, length).
fn volume_extents() -> Vec<(String, u32, u64, u64)> {
    let mut out = Vec::new();
    let mut name = [0u16; 64];
    let Ok(find) = (unsafe { FindFirstVolumeW(&mut name) }) else { return out };
    loop {
        let guid = String::from_utf16_lossy(&name[..name.iter().position(|&c| c == 0).unwrap_or(0)]);
        if let Ok(h) = open(guid.trim_end_matches('\\'), 0) {
            if let Ok(b) = ioctl_grow(&h, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, None, 256) {
                let v: VOLUME_DISK_EXTENTS = read(&b, 0);
                // Spanned (dynamic) volumes aren't ours to touch.
                if v.NumberOfDiskExtents == 1 {
                    let e = v.Extents[0];
                    out.push((guid.clone(), e.DiskNumber, e.StartingOffset as u64, e.ExtentLength as u64));
                }
            }
        }
        name = [0u16; 64];
        if unsafe { FindNextVolumeW(find, &mut name) }.is_err() {
            break;
        }
    }
    unsafe {
        let _ = FindVolumeClose(find);
    }
    out
}

pub fn windows_letter() -> Option<char> {
    let mut b = [0u16; MAX_PATH as usize];
    let n = unsafe { windows::Win32::System::SystemInformation::GetWindowsDirectoryW(Some(&mut b)) };
    String::from_utf16_lossy(&b[..n as usize]).chars().next().map(|c| c.to_ascii_uppercase())
}

pub fn volume_info(guid: &str) -> Vol {
    let mut v = Vol { guid: guid.to_string(), ..Default::default() };
    let w = wide(guid);
    let mut names = vec![0u16; 1024];
    let mut n = 0u32;
    if unsafe { GetVolumePathNamesForVolumeNameW(PCWSTR(w.as_ptr()), Some(&mut names), &mut n) }.is_ok() {
        let s = String::from_utf16_lossy(&names[..n as usize]);
        v.letter = s.split('\0').find(|p| p.len() == 3 && p.ends_with(":\\")).and_then(|p| p.chars().next());
    }
    let mut label = [0u16; 64];
    let mut fs = [0u16; 64];
    if unsafe { GetVolumeInformationW(PCWSTR(w.as_ptr()), Some(&mut label), None, None, None, Some(&mut fs)) }.is_ok() {
        let z = |b: &[u16]| String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]);
        v.label = z(&label);
        v.fs = z(&fs);
        let (mut free, mut total) = (0u64, 0u64);
        if unsafe { GetDiskFreeSpaceExW(PCWSTR(w.as_ptr()), None, Some(&mut total), Some(&mut free)) }.is_ok() {
            v.size = total;
            v.free = free;
        }
    }
    let root = v.root();
    v.pagefile = ["pagefile.sys", "hiberfil.sys", "swapfile.sys"].iter().any(|f| std::fs::symlink_metadata(root.join(f)).is_ok());
    v.windows = v.letter.is_some() && v.letter == windows_letter();
    v
}

pub fn list_disks() -> Vec<Disk> {
    let vols = std::panic::catch_unwind(volume_extents).unwrap_or_default();
    // One odd disk or driver must not take the whole list (or the app) down.
    (0..64u32).filter_map(|index| std::panic::catch_unwind(|| read_disk(index, &vols)).ok().flatten()).collect()
}

fn read_disk(index: u32, vols: &[(String, u32, u64, u64)]) -> Option<Disk> {
    {
        let h = open(&drive_path(index), 0).ok()?;
        let mut g = [0u8; 256];
        let n = ioctl(&h, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, None, &mut g).ok()?;
        let geo: DISK_GEOMETRY_EX = read(&g[..n], 0);
        let size = geo.DiskSize as u64;
        let sector = geo.Geometry.BytesPerSector.clamp(512, 65536);
        if size == 0 {
            return None; // card reader without a card
        }
        let (model, bus, removable) = device_info(&h);
        let raw = layout(&h).unwrap_or(RawLayout { style: Style::Raw, usable: None, parts: Vec::new() });
        let mut parts = Vec::new();
        for p in &raw.parts {
            if p.PartitionLength <= 0 || p.StartingOffset < 0 || (p.StartingOffset as u64).saturating_add(p.PartitionLength as u64) > size {
                continue;
            }
            let kind = if p.PartitionStyle == PARTITION_STYLE_GPT {
                Kind::from_gpt(unsafe { p.Anonymous.Gpt.PartitionType })
            } else {
                Kind::from_mbr(unsafe { p.Anonymous.Mbr.PartitionType })
            };
            let (offset, len) = (p.StartingOffset as u64, p.PartitionLength as u64);
            let vol = vols.iter().find(|v| v.1 == index && v.2 == offset).map(|v| volume_info(&v.0));
            parts.push(Part { number: p.PartitionNumber, offset, len, kind, logical: false, vol });
        }
        parts.sort_by_key(|p| p.offset);
        if raw.style == Style::Mbr {
            // Partitions inside an extended one are logical.
            let ext: Vec<(u64, u64)> = parts.iter().filter(|p| p.kind == Kind::Extended).map(|p| (p.offset, p.end())).collect();
            for p in parts.iter_mut().filter(|p| p.kind != Kind::Extended) {
                p.logical = ext.iter().any(|&(s, e)| p.offset > s && p.end() <= e);
            }
        }
        let usable = raw.usable.map(|(a, b)| (a.min(size), b.clamp(a.min(size), size))).unwrap_or((sector as u64, size));
        let system = parts.iter().any(|p| p.windows());
        let dynamic = parts.iter().any(|p| p.kind == Kind::Dynamic);
        Some(Disk { index, model, bus, removable, size, sector, style: raw.style, usable, parts, system, dynamic })
    }
}

// --- Elevated-only helpers ---------------------------------------------------

/// A volume locked and dismounted for raw access; unlocked when dropped.
/// The handle is only held: closing it unlocks the volume.
pub struct Locked(#[allow(dead_code)] Handle);

pub fn lock_volume(guid: &str) -> Result<Locked, String> {
    use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
    let h = open(guid.trim_end_matches('\\'), (GENERIC_READ | GENERIC_WRITE).0).map_err(|e| format!("Não foi possível abrir o volume: {e}"))?;
    let mut ok = false;
    for _ in 0..20 {
        if ioctl(&h, FSCTL_LOCK_VOLUME, None, &mut []).is_ok() {
            ok = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    if !ok {
        return Err("A partição está em uso. Feche os arquivos e programas abertos nela e tente de novo.".into());
    }
    ioctl(&h, FSCTL_DISMOUNT_VOLUME, None, &mut []).map_err(|e| format!("Não foi possível desmontar o volume: {e}"))?;
    Ok(Locked(h))
}

/// Allocated ranges of a mounted NTFS volume (before it is dismounted).
pub fn ntfs_ranges(guid: &str, part_len: u64) -> Result<mover::Ranges, String> {
    let h = open(guid.trim_end_matches('\\'), windows::Win32::Foundation::GENERIC_READ.0).map_err(|e| e.to_string())?;
    let mut nd = vec![0u8; 512];
    ioctl(&h, FSCTL_GET_NTFS_VOLUME_DATA, None, &mut nd).map_err(|e| e.to_string())?;
    let data: NTFS_VOLUME_DATA_BUFFER = read(&nd, 0);
    let cluster = data.BytesPerCluster as u64;
    let clusters = data.TotalClusters as u64;
    let input = 0i64.to_le_bytes();
    let b = ioctl_grow(&h, FSCTL_GET_VOLUME_BITMAP, Some(&input), (clusters / 8 + 64) as usize + 4096).map_err(|e| e.to_string())?;
    let bits = b.get(16..).ok_or("O Windows não devolveu o mapa do volume.")?;
    Ok(mover::ranges_from_bitmap(bits, clusters.min(bits.len() as u64 * 8), cluster, part_len))
}

/// Rewrite one partition's start/length (and optionally type) in the table.
pub fn set_partition(disk: u32, offset: u64, new_offset: u64, new_len: u64, gpt_type: Option<GUID>, mbr_type: Option<u8>) -> Result<(), String> {
    use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
    let h = open(&drive_path(disk), (GENERIC_READ | GENERIC_WRITE).0).map_err(|e| e.to_string())?;
    let mut b = ioctl_grow(&h, IOCTL_DISK_GET_DRIVE_LAYOUT_EX, None, 16 * 1024).map_err(|e| e.to_string())?;
    let head: DRIVE_LAYOUT_INFORMATION_EX = read(&b, 0);
    let first = std::mem::offset_of!(DRIVE_LAYOUT_INFORMATION_EX, PartitionEntry);
    let sz = std::mem::size_of::<PARTITION_INFORMATION_EX>();
    let mut found = false;
    for i in 0..head.PartitionCount as usize {
        let at = first + i * sz;
        let mut p: PARTITION_INFORMATION_EX = read(&b, at);
        if p.StartingOffset as u64 == offset && p.PartitionLength > 0 {
            p.StartingOffset = new_offset as i64;
            p.PartitionLength = new_len as i64;
            p.RewritePartition = 1;
            if p.PartitionStyle == PARTITION_STYLE_MBR {
                p.Anonymous.Mbr.HiddenSectors = (new_offset / 512) as u32;
                if let Some(t) = mbr_type {
                    p.Anonymous.Mbr.PartitionType = t;
                    p.Anonymous.Mbr.RecognizedPartition = 1;
                }
            } else if let Some(t) = gpt_type {
                p.Anonymous.Gpt.PartitionType = t;
            }
            unsafe { std::ptr::write_unaligned(b.as_mut_ptr().add(at) as *mut PARTITION_INFORMATION_EX, p) };
            found = true;
        }
    }
    if !found {
        return Err("A partição não está mais no lugar esperado. Atualize a lista e tente de novo.".into());
    }
    ioctl(&h, IOCTL_DISK_SET_DRIVE_LAYOUT_EX, Some(&b), &mut []).map_err(|e| format!("O Windows recusou a nova tabela de partições: {e}"))?;
    let _ = ioctl(&h, IOCTL_DISK_UPDATE_PROPERTIES, None, &mut []);
    Ok(())
}

/// Wait until Windows has re-read a disk and a partition shows up at `offset`.
pub fn wait_partition(disk: u32, offset: u64) -> Option<Part> {
    for _ in 0..40 {
        if let Some(p) = list_disks().into_iter().find(|d| d.index == disk).and_then(|d| d.part_at(offset).cloned()) {
            return Some(p);
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    None
}

/// Run a PowerShell snippet (Storage module); returns stdout or the error.
pub fn powershell(script: &str) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    let full = format!(
        "$ErrorActionPreference='Stop'; [Console]::OutputEncoding=[Text.Encoding]::UTF8; $ProgressPreference='SilentlyContinue'; try {{ {script} }} catch {{ [Console]::Error.WriteLine($_.Exception.Message); exit 1 }}"
    );
    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &full])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| format!("Não foi possível executar o PowerShell: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() {
        Ok(stdout)
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() { stdout } else { err })
    }
}

/// Decode console output in the OEM code page (convert.exe, format.com).
pub fn oem(bytes: &[u8]) -> String {
    use windows::Win32::Globalization::{CP_OEMCP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS, MultiByteToWideChar};
    if bytes.is_empty() {
        return String::new();
    }
    let n = unsafe { MultiByteToWideChar(CP_OEMCP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), bytes, None) };
    let mut w = vec![0u16; n.max(0) as usize];
    unsafe { MultiByteToWideChar(CP_OEMCP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), bytes, Some(&mut w)) };
    String::from_utf16_lossy(&w)
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "reads this machine's disks"]
    fn list_local_disks() {
        for d in super::list_disks() {
            println!("{} {} {} {:?} {} usable={:?} system={}", d.index, d.model, d.bus, d.style, crate::util::format_size(d.size), d.usable, d.system);
            for p in &d.parts {
                println!("   #{} {:?} off={} len={} {} [{}] {:?}", p.number, p.kind, p.offset / super::MB, p.len / super::MB, p.title(), p.fs_name(), p.vol.as_ref().map(|v| (v.used() / super::MB, v.pagefile)));
            }
            for s in d.segments() {
                println!("   seg {s:?}");
            }
        }
    }
}

// --- Drives in the sidebar (no admin) -------------------------------------------

/// Whether drive `letter` sits on a USB or removable disk.
pub fn removable_letter(letter: char) -> bool {
    open(&format!(r"\\.\{letter}:"), 0).map(|h| {
        let (_, bus, removable) = device_info(&h);
        removable || bus == "USB" || bus == "SD" || bus == "MMC"
    })
    .unwrap_or(false)
}

fn device_number(h: &Handle) -> io::Result<u32> {
    let mut out = [0u8; std::mem::size_of::<STORAGE_DEVICE_NUMBER>()];
    ioctl(h, IOCTL_STORAGE_GET_DEVICE_NUMBER, None, &mut out)?;
    Ok(read::<STORAGE_DEVICE_NUMBER>(&out, 0).DeviceNumber)
}

/// Device instance ID of `\\.\PhysicalDrive<n>`.
fn disk_instance(n: u32) -> Option<Vec<u16>> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::*;
    use windows::Win32::Devices::Properties::{DEVPKEY_Device_InstanceId, DEVPROPTYPE};
    let mut len = 0u32;
    unsafe {
        if CM_Get_Device_Interface_List_SizeW(&mut len, &GUID_DEVINTERFACE_DISK, PCWSTR::null(), CM_GET_DEVICE_INTERFACE_LIST_PRESENT) != CR_SUCCESS {
            return None;
        }
    }
    let mut list = vec![0u16; len as usize + 1];
    unsafe {
        if CM_Get_Device_Interface_ListW(&GUID_DEVINTERFACE_DISK, PCWSTR::null(), &mut list, CM_GET_DEVICE_INTERFACE_LIST_PRESENT) != CR_SUCCESS {
            return None;
        }
    }
    for path in list.split(|&c| c == 0).filter(|s| !s.is_empty()) {
        let name = String::from_utf16_lossy(path);
        let Ok(h) = open(&name, 0) else { continue };
        if device_number(&h).ok() != Some(n) {
            continue;
        }
        let z: Vec<u16> = path.iter().copied().chain([0]).collect();
        let mut buf = vec![0u16; 512];
        let mut size = (buf.len() * 2) as u32;
        let mut ty = DEVPROPTYPE::default();
        let ok = unsafe {
            CM_Get_Device_Interface_PropertyW(PCWSTR(z.as_ptr()), &DEVPKEY_Device_InstanceId, &mut ty, Some(buf.as_mut_ptr() as *mut u8), &mut size, 0)
        } == CR_SUCCESS;
        if ok {
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            buf.truncate(end + 1);
            return Some(buf);
        }
    }
    None
}

/// The device "Ejetar" removes for drive `letter`: the nearest removable
/// device above its disk (the USB stick itself, never a controller).
fn eject_target(letter: char) -> Result<u32, String> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::*;
    let n = {
        let h = open(&format!(r"\\.\{letter}:"), 0).map_err(|e| format!("Não foi possível abrir {letter}: ({e})."))?;
        device_number(&h).map_err(|_| format!("{letter}: não fica em um disco que possa ser ejetado."))?
    };
    let inst = disk_instance(n).ok_or("Não foi possível encontrar o dispositivo.")?;
    let mut node = 0u32;
    if unsafe { CM_Locate_DevNodeW(&mut node, PCWSTR(inst.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) } != CR_SUCCESS {
        return Err("Não foi possível encontrar o dispositivo.".into());
    }
    // Walk up to the first device Windows marks as removable.
    let removable = |dn: u32| {
        let mut caps = 0u32;
        let mut len = 4u32;
        let r = unsafe { CM_Get_DevNode_Registry_PropertyW(dn, CM_DRP_CAPABILITIES, None, Some(&mut caps as *mut u32 as *mut c_void), &mut len, 0) };
        r == CR_SUCCESS
            && caps & (CM_DEVCAP_REMOVABLE.0 | CM_DEVCAP_EJECTSUPPORTED.0) != 0
    };
    let mut target = None;
    let mut dn = node;
    for _ in 0..4 {
        if removable(dn) {
            target = Some(dn);
            break;
        }
        let mut parent = 0u32;
        if unsafe { CM_Get_Parent(&mut parent, dn, 0) } != CR_SUCCESS {
            break;
        }
        dn = parent;
    }
    target.ok_or_else(|| "Este disco não pode ser ejetado pelo Windows.".into())
}

/// "Safely remove" the device behind drive `letter`.
pub fn eject(letter: char) -> Result<(), String> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::*;
    let target = eject_target(letter)?;
    let mut veto = PNP_VETO_TYPE::default();
    let mut name = [0u16; 260];
    for attempt in 0..3 {
        let r = unsafe { CM_Request_Device_EjectW(target, Some(&mut veto), Some(&mut name), 0) };
        if r == CR_SUCCESS && veto.0 == 0 {
            return Ok(());
        }
        if attempt < 2 {
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    }
    Err(if veto == PNP_VetoOutstandingOpen || veto.0 == 6 {
        "A unidade está em uso. Feche os arquivos e programas que estão usando ela e tente de novo.".into()
    } else {
        format!("O Windows não deixou ejetar a unidade agora (motivo {}). Tente de novo em instantes.", veto.0)
    })
}

/// Rename a volume. Fixed disks need admin: then `label.exe` runs elevated.
pub fn set_label(letter: char, label: &str, hwnd: crate::shell::Hwnd) -> Result<(), String> {
    use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, WAIT_OBJECT_0};
    let root = wide(format!("{letter}:\\").as_str());
    let name = wide(label);
    match unsafe { SetVolumeLabelW(PCWSTR(root.as_ptr()), PCWSTR(name.as_ptr())) } {
        Ok(()) => return Ok(()),
        Err(e) if e.code() == ERROR_ACCESS_DENIED.to_hresult() => {}
        Err(e) => return Err(format!("Não foi possível renomear: {}", e.message())),
    }
    use windows::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
    use windows::Win32::UI::Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
    // -EncodedCommand: the label goes through untouched by command-line quoting.
    let script = format!(
        "$ErrorActionPreference='Stop'; try {{ Set-Volume -DriveLetter {letter} -NewFileSystemLabel '{}' }} catch {{ exit 1 }}",
        label.replace('\'', "''")
    );
    let utf16: Vec<u8> = script.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
    let enc = base64(&utf16);
    let (verb, file) = (wide("runas"), wide("powershell.exe"));
    let params = wide(format!("-NoProfile -NonInteractive -ExecutionPolicy Bypass -EncodedCommand {enc}").as_str());
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        hwnd: hwnd.get(),
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    if let Err(e) = unsafe { ShellExecuteExW(&mut info) } {
        return Err(if e.code().0 as u32 & 0xFFFF == 1223 { "É preciso permitir o acesso de administrador para renomear esta unidade.".into() } else { e.message() });
    }
    let h = Handle(info.hProcess);
    let mut code = 1u32;
    unsafe {
        if WaitForSingleObject(h.0, INFINITE) == WAIT_OBJECT_0 {
            let _ = GetExitCodeProcess(h.0, &mut code);
        }
    }
    if code == 0 { Ok(()) } else { Err("O Windows não aceitou esse nome para a unidade.".into()) }
}

fn base64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            out.push(if i <= c.len() { T[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

#[cfg(test)]
mod b64_tests {
    use super::*;

    #[test]
    fn short_buffers_read_as_zeros() {
        // An empty GPT layout can come back shorter than the structure.
        let b = [2u8, 0, 0, 0, 0, 0, 0, 0];
        let v: VOLUME_DISK_EXTENTS = read(&b, 0);
        assert_eq!(v.NumberOfDiskExtents, 2);
        assert_eq!(v.Extents[0].ExtentLength, 0);
        let l: DRIVE_LAYOUT_INFORMATION_EX = read(&[], 0);
        assert_eq!(l.PartitionCount, 0);
    }

    /// Prints what "Ejetar" would remove for each drive (ejects nothing).
    #[test]
    #[ignore]
    fn eject_targets() {
        use windows::Win32::Devices::DeviceAndDriverInstallation::*;
        for l in ['C', 'D'] {
            let r = super::eject_target(l).map(|dn| {
                let mut b = [0u16; 400];
                unsafe { CM_Get_Device_IDW(dn, &mut b, 0) };
                String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap()])
            });
            println!("{l}: removable={} target={r:?}", super::removable_letter(l));
        }
    }

    #[test]
    fn encodes() {
        assert_eq!(super::base64(b"Man"), "TWFu");
        assert_eq!(super::base64(b"Ma"), "TWE=");
        assert_eq!(super::base64(b"M"), "TQ==");
    }
}
