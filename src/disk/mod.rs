//! Partition manager: disk model and enumeration (no admin needed), the
//! operations the UI can ask for, and the elevated worker that runs them.
//!
//! Reading layouts works for a normal user. Changing anything runs in a copy
//! of this executable started with "Executar como administrador"
//! (`--nx-disk`), which reports progress through a small JSON status file.

pub mod dev;
pub mod ext;
pub mod fat32;
pub mod local;
pub mod mover;
pub mod win;
pub mod worker;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use windows_core::GUID;

pub const MB: u64 = 1 << 20;
pub const GB: u64 = 1 << 30;
/// New partitions start and end on 1 MB boundaries.
pub const ALIGN: u64 = MB;
/// Smaller gaps (alignment leftovers) aren't worth showing.
pub const SHOW_FREE: u64 = 8 * MB;

pub fn align_up(v: u64) -> u64 {
    v.div_ceil(ALIGN) * ALIGN
}
pub fn align_down(v: u64) -> u64 {
    v / ALIGN * ALIGN
}

/// "ç" → "c" etc., for labels that only take ASCII (FAT).
pub fn fold_ascii(c: char) -> char {
    const FROM: &str = "áàâãäéèêëíìîïóòôõöúùûüçñÁÀÂÃÄÉÈÊËÍÌÎÏÓÒÔÕÖÚÙÛÜÇÑ";
    const TO: &str = "aaaaaeeeeiiiiooooouuuucnAAAAAEEEEIIIIOOOOOUUUUCN";
    FROM.chars().position(|x| x == c).and_then(|i| TO.chars().nth(i)).unwrap_or(c)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Gpt,
    Mbr,
    Raw,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Data,
    Efi,
    Msr,
    Recovery,
    Linux,
    LinuxSwap,
    Extended,
    Dynamic,
    Other,
}

pub mod guids {
    use windows_core::GUID;
    pub const EFI: GUID = GUID::from_u128(0xC12A7328_F81F_11D2_BA4B_00A0C93EC93B);
    pub const MSR: GUID = GUID::from_u128(0xE3C9E316_0B5C_4DB8_817D_F92DF00215AE);
    pub const BASIC: GUID = GUID::from_u128(0xEBD0A0A2_B9E5_4433_87C0_68B6B72699C7);
    pub const RECOVERY: GUID = GUID::from_u128(0xDE94BBA4_06D1_4D40_A16A_BFD50179D6AC);
    pub const LINUX: GUID = GUID::from_u128(0x0FC63DAF_8483_4772_8E79_3D69D8477DE4);
    pub const LINUX_SWAP: GUID = GUID::from_u128(0x0657FD6D_A4AB_43C4_84E5_0933C84B4F4F);
    pub const LINUX_OTHER: [GUID; 5] = [
        GUID::from_u128(0x4F68BCE3_E8CD_4DB1_96E7_FBCAF984B709), // root x86-64
        GUID::from_u128(0x44479540_F297_41B2_9AF7_D131D5F0458A), // root x86
        GUID::from_u128(0x933AC7E1_2EB4_4F13_B844_0E14E2AEF915), // /home
        GUID::from_u128(0x3B8F8425_20E0_4F3B_907F_1A25A76F98E8), // /srv
        GUID::from_u128(0xE6D6D379_F507_44C2_A23C_238F2A3DF928), // LVM
    ];
    pub const LDM: [GUID; 2] = [
        GUID::from_u128(0x5808C8AA_7E8F_42E0_85D2_E1E90434CFB3),
        GUID::from_u128(0xAF9B60A0_1431_4F62_BC68_3311714A69AD),
    ];
}

impl Kind {
    pub fn from_gpt(t: GUID) -> Kind {
        use guids::*;
        match t {
            t if t == EFI => Kind::Efi,
            t if t == MSR => Kind::Msr,
            t if t == BASIC => Kind::Data,
            t if t == RECOVERY => Kind::Recovery,
            t if t == LINUX || LINUX_OTHER.contains(&t) => Kind::Linux,
            t if t == LINUX_SWAP => Kind::LinuxSwap,
            t if LDM.contains(&t) => Kind::Dynamic,
            _ => Kind::Other,
        }
    }
    pub fn from_mbr(t: u8) -> Kind {
        match t {
            0x01 | 0x04 | 0x06 | 0x07 | 0x0B | 0x0C | 0x0E => Kind::Data,
            0x05 | 0x0F | 0x85 => Kind::Extended,
            0x27 => Kind::Recovery,
            0x42 => Kind::Dynamic,
            0x82 => Kind::LinuxSwap,
            0x83 | 0x8E => Kind::Linux,
            0xEF => Kind::Efi,
            _ => Kind::Other,
        }
    }
    /// Partitions Windows or the boot process needs.
    pub fn protected(self) -> bool {
        matches!(self, Kind::Efi | Kind::Msr | Kind::Recovery | Kind::Dynamic | Kind::Extended)
    }
    pub fn name(self) -> &'static str {
        match self {
            Kind::Data => "Dados",
            Kind::Efi => "Sistema EFI",
            Kind::Msr => "Reservada da Microsoft",
            Kind::Recovery => "Recuperação",
            Kind::Linux => "Linux",
            Kind::LinuxSwap => "Linux swap",
            Kind::Extended => "Estendida",
            Kind::Dynamic => "Disco dinâmico",
            Kind::Other => "Desconhecida",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Vol {
    /// `\\?\Volume{…}\`
    pub guid: String,
    pub letter: Option<char>,
    /// "NTFS", "FAT32", "exFAT", … or empty when Windows can't read it.
    pub fs: String,
    pub label: String,
    pub size: u64,
    pub free: u64,
    /// Holds the running Windows.
    pub windows: bool,
    /// Has a page or hibernation file (can't be locked while Windows runs).
    pub pagefile: bool,
}

impl Vol {
    pub fn used(&self) -> u64 {
        self.size.saturating_sub(self.free)
    }
    pub fn root(&self) -> PathBuf {
        match self.letter {
            Some(l) => PathBuf::from(format!("{l}:\\")),
            None => PathBuf::from(&self.guid),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Part {
    pub number: u32,
    pub offset: u64,
    pub len: u64,
    pub kind: Kind,
    /// MBR logical partition (inside an extended one).
    pub logical: bool,
    pub vol: Option<Vol>,
}

impl Part {
    pub fn end(&self) -> u64 {
        self.offset + self.len
    }
    pub fn fs(&self) -> &str {
        self.vol.as_ref().map(|v| v.fs.as_str()).unwrap_or("")
    }
    pub fn is_ntfs(&self) -> bool {
        self.fs() == "NTFS"
    }
    pub fn windows(&self) -> bool {
        self.vol.as_ref().is_some_and(|v| v.windows)
    }
    /// "C:", "Dados (D:)", "Linux", …
    pub fn title(&self) -> String {
        let label = self.vol.as_ref().map(|v| v.label.trim().to_string()).unwrap_or_default();
        let letter = self.vol.as_ref().and_then(|v| v.letter);
        match (label.is_empty(), letter) {
            (false, Some(l)) => format!("{label} ({l}:)"),
            (true, Some(l)) => format!("Disco local ({l}:)"),
            (false, None) => label,
            (true, None) => match self.kind {
                Kind::Data if !self.fs().is_empty() => format!("Partição {}", self.number),
                Kind::Data => format!("Partição {} (sem formato)", self.number),
                k => k.name().to_string(),
            },
        }
    }
    /// What it holds, for the detail line.
    pub fn fs_name(&self) -> String {
        match (self.fs(), self.kind) {
            ("", Kind::Data) => "Sem formato".into(),
            ("", k) => k.name().into(),
            (fs, _) => fs.into(),
        }
    }
    /// Bytes in use when known, else the whole partition.
    pub fn used(&self) -> u64 {
        self.vol.as_ref().filter(|v| v.size > 0).map(|v| v.used()).unwrap_or(self.len)
    }
}

#[derive(Clone, Debug)]
pub struct Disk {
    pub index: u32,
    pub model: String,
    pub bus: String,
    pub removable: bool,
    pub size: u64,
    pub sector: u32,
    pub style: Style,
    /// First and one-past-last byte partitions may use.
    pub usable: (u64, u64),
    pub parts: Vec<Part>,
    /// Holds the running Windows.
    pub system: bool,
    pub dynamic: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seg {
    Part(usize),
    Free { offset: u64, len: u64 },
}

impl Disk {
    /// Partitions and unallocated gaps (≥ 1 MB) in disk order. Extended
    /// containers are hidden; their logical partitions are shown.
    pub fn segments(&self) -> Vec<Seg> {
        let mut items: Vec<(u64, u64, Option<usize>)> = Vec::new();
        for (i, p) in self.parts.iter().enumerate() {
            let shown = p.kind != Kind::Extended;
            items.push((p.offset, p.end(), shown.then_some(i)));
        }
        items.sort_by_key(|x| (x.0, std::cmp::Reverse(x.1)));
        let mut out = Vec::new();
        let mut cursor = self.usable.0;
        for (s, e, idx) in items {
            let a = align_up(cursor);
            if s > a && align_down(s) > a && align_down(s) - a >= SHOW_FREE {
                out.push(Seg::Free { offset: a, len: align_down(s) - a });
            }
            if let Some(i) = idx {
                out.push(Seg::Part(i));
            }
            if idx.is_none() {
                // Inside an extended partition: logical ones follow.
                cursor = cursor.max(s);
                continue;
            }
            cursor = cursor.max(e);
        }
        let a = align_up(cursor);
        let end = align_down(self.usable.1);
        if end > a && end - a >= SHOW_FREE {
            out.push(Seg::Free { offset: a, len: end - a });
        }
        out
    }

    /// Free bytes directly before and after partition `i` (aligned).
    pub fn room(&self, i: usize) -> (u64, u64) {
        let p = &self.parts[i];
        let prev_end = self.parts.iter().filter(|q| q.end() <= p.offset && q.kind != Kind::Extended).map(|q| q.end()).max().unwrap_or(self.usable.0);
        let next_start = self.parts.iter().filter(|q| q.offset >= p.end() && q.kind != Kind::Extended).map(|q| q.offset).min().unwrap_or(self.usable.1);
        let before = p.offset.saturating_sub(align_up(prev_end));
        let after = align_down(next_start).saturating_sub(p.end());
        (before, after)
    }

    pub fn title(&self) -> String {
        format!("Disco {} · {}", self.index, self.model)
    }
    pub fn style_name(&self) -> &'static str {
        match self.style {
            Style::Gpt => "GPT",
            Style::Mbr => "MBR",
            Style::Raw => "Não inicializado",
        }
    }
    pub fn part_at(&self, offset: u64) -> Option<&Part> {
        self.parts.iter().find(|p| p.offset == offset && p.kind != Kind::Extended)
    }
}

// --- Operations --------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Fs {
    Ntfs,
    ExFat,
    Fat32,
    Ext4,
    Ext3,
    Ext2,
}

impl Fs {
    pub const ALL: [Fs; 6] = [Fs::Ntfs, Fs::ExFat, Fs::Fat32, Fs::Ext4, Fs::Ext3, Fs::Ext2];
    pub fn name(self) -> &'static str {
        match self {
            Fs::Ntfs => "NTFS",
            Fs::ExFat => "exFAT",
            Fs::Fat32 => "FAT32",
            Fs::Ext4 => "Ext4",
            Fs::Ext3 => "Ext3",
            Fs::Ext2 => "Ext2",
        }
    }
    pub fn hint(self) -> &'static str {
        match self {
            Fs::Ntfs => "Padrão do Windows",
            Fs::ExFat => "Pendrives e cartões; Windows, Mac e TVs",
            Fs::Fat32 => "Máxima compatibilidade; arquivos até 4 GB",
            Fs::Ext4 => "Linux (o Windows não abre)",
            Fs::Ext3 => "Linux antigo, com journal",
            Fs::Ext2 => "Linux, sem journal",
        }
    }
    pub fn linux(self) -> bool {
        matches!(self, Fs::Ext4 | Fs::Ext3 | Fs::Ext2)
    }
    pub fn max_label(self) -> usize {
        match self {
            Fs::Ntfs => 32,
            Fs::ExFat => 15,
            Fs::Fat32 => 11,
            _ => 16,
        }
    }
    /// Why `len` bytes can't hold this file system, if they can't.
    pub fn size_problem(self, len: u64) -> Option<String> {
        match self {
            Fs::Fat32 => fat32::plan(len, 512).err(),
            Fs::Ext4 => ext::plan(len, ext::Version::Ext4).err(),
            Fs::Ext3 => ext::plan(len, ext::Version::Ext3).err(),
            Fs::Ext2 => ext::plan(len, ext::Version::Ext2).err(),
            _ if len < 8 * MB => Some("Partição pequena demais (mínimo de 8 MB)".into()),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op")]
pub enum Op {
    /// New partition in unallocated space, formatted.
    Create { disk: u32, offset: u64, size: u64, fs: Fs, label: String },
    Delete { disk: u32, offset: u64 },
    Format { disk: u32, offset: u64, fs: Fs, label: String },
    /// Move and/or resize (the file system follows).
    Resize { disk: u32, offset: u64, new_offset: u64, new_size: u64 },
    /// Copy every file of one partition into a folder of another.
    CopyInto { disk: u32, from: u64, into: u64, folder: String },
    /// Change file system keeping the files.
    Convert { disk: u32, offset: u64, to: Fs },
}

impl Op {
    pub fn describe(&self) -> String {
        match self {
            Op::Create { size, fs, .. } => format!("Criar partição {} de {}", fs.name(), crate::util::format_size(*size)),
            Op::Delete { .. } => "Excluir partição".into(),
            Op::Format { fs, .. } => format!("Formatar em {}", fs.name()),
            Op::Resize { offset, new_offset, new_size, .. } => {
                let moved = new_offset != offset;
                if moved { "Mover e ajustar partição".into() } else { format!("Redimensionar para {}", crate::util::format_size(*new_size)) }
            }
            Op::CopyInto { .. } => "Copiar os arquivos".into(),
            Op::Convert { to, .. } => format!("Converter para {}", to.name()),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Plan {
    pub title: String,
    pub ops: Vec<Op>,
}

/// Progress of a plan, written by the worker and read by the UI.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Status {
    pub step: usize,
    pub steps: usize,
    pub text: String,
    /// 0..=1 for the current step, negative while unknown.
    pub frac: f32,
    pub done: bool,
    pub error: Option<String>,
    pub notes: Vec<String>,
    /// Run here without admin and Windows said no: redo it in the worker.
    #[serde(default)]
    pub admin: bool,
}

/// A plan running in the elevated worker.
pub struct Run {
    pub plan: Plan,
    pub status: Arc<Mutex<Status>>,
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn unhex(s: &str) -> Option<Vec<u8>> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

/// Start the elevated worker on `plan` (Windows asks for permission).
pub fn launch(plan: Plan, hwnd: crate::shell::Hwnd, ctx: eframe::egui::Context) -> Result<Run, String> {
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows::Win32::UI::Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
    use windows::core::PCWSTR;

    let status_path = std::env::temp_dir().join(format!("nexfiles-disk-{}-{}.json", std::process::id(), crate::util::now_nanos()));
    let _ = std::fs::remove_file(&status_path);
    let json = serde_json::to_vec(&plan).map_err(|e| e.to_string())?;
    let params = format!("--nx-disk \"{}\" {}", status_path.display(), hex(&json));
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let (verb, file, par) = (crate::shell::wide("runas"), crate::shell::wide(&exe), crate::shell::wide(&params));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        hwnd: hwnd.get(),
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(par.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    if let Err(e) = unsafe { ShellExecuteExW(&mut info) } {
        // 1223: the user said no to the permission prompt.
        return Err(if e.code().0 as u32 & 0xFFFF == 1223 { "É preciso permitir o acesso de administrador para alterar discos.".into() } else { e.message() });
    }
    let proc = info.hProcess.0 as usize;
    let status = Arc::new(Mutex::new(Status { steps: plan.ops.len(), text: "Iniciando…".into(), frac: -1.0, ..Default::default() }));
    let st = status.clone();
    std::thread::spawn(move || {
        let h = windows::Win32::Foundation::HANDLE(proc as *mut _);
        let read = |st: &Arc<Mutex<Status>>| {
            if let Ok(s) = std::fs::read(&status_path) {
                if let Ok(s) = serde_json::from_slice::<Status>(&s) {
                    *st.lock().unwrap() = s;
                }
            }
        };
        // The permission prompt (and Windows reacting to volumes coming and
        // going) can leave another window in front: take the focus back.
        let front = |ctx: &eframe::egui::Context| ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Focus);
        front(&ctx);
        loop {
            let exited = unsafe { WaitForSingleObject(h, 200) } == WAIT_OBJECT_0;
            read(&st);
            ctx.request_repaint();
            if exited {
                let mut code = 0u32;
                unsafe {
                    let _ = GetExitCodeProcess(h, &mut code);
                    let _ = CloseHandle(h);
                }
                let mut s = st.lock().unwrap();
                if !s.done {
                    s.done = true;
                    s.error.get_or_insert_with(|| format!("O processo de disco terminou inesperadamente (código {code})."));
                }
                break;
            }
        }
        let _ = std::fs::remove_file(&status_path);
        front(&ctx);
        ctx.request_repaint();
    });
    Ok(Run { plan, status })
}

/// Read every disk (no admin needed).
pub fn list() -> Vec<Disk> {
    win::list_disks()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(n: u32, off: u64, len: u64) -> Part {
        Part { number: n, offset: off, len, kind: Kind::Data, logical: false, vol: None }
    }

    #[test]
    fn segments_and_room() {
        let d = Disk {
            index: 9,
            model: "Teste".into(),
            bus: "USB".into(),
            removable: true,
            size: 1000 * MB,
            sector: 512,
            style: Style::Gpt,
            usable: (17408, 1000 * MB - 17408),
            parts: vec![part(1, MB, 100 * MB), part(2, 300 * MB, 200 * MB)],
            system: false,
            dynamic: false,
        };
        let s = d.segments();
        assert_eq!(s, vec![Seg::Part(0), Seg::Free { offset: 101 * MB, len: 199 * MB }, Seg::Part(1), Seg::Free { offset: 500 * MB, len: 499 * MB }]);
        assert_eq!(d.room(0), (0, 199 * MB));
        assert_eq!(d.room(1), (199 * MB, 499 * MB));
    }

    #[test]
    fn plan_roundtrip() {
        let p = Plan { title: "x".into(), ops: vec![Op::Create { disk: 2, offset: MB, size: 5 * GB, fs: Fs::Ext4, label: "ção".into() }] };
        let h = hex(&serde_json::to_vec(&p).unwrap());
        let back: Plan = serde_json::from_slice(&unhex(&h).unwrap()).unwrap();
        assert_eq!(back.ops, p.ops);
    }

    #[test]
    fn folds() {
        assert_eq!("Ação".chars().map(fold_ascii).collect::<String>(), "Acao");
    }
}
