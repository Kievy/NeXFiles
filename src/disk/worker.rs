//! The elevated half of the partition manager (`--nx-disk <status> <plan>`).
//!
//! Each operation re-reads the disk and re-checks what it is about to touch:
//! the UI's view may be stale, and this process runs with admin rights.

use super::dev::{Region, RawDev};
use super::win::{self, powershell};
use super::*;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

struct Reporter {
    out: std::fs::File,
    st: Status,
    last: Instant,
}

impl Reporter {
    /// Send the status to the app, one JSON line per update.
    fn save(&mut self) {
        use std::io::Write;
        if let Ok(mut j) = serde_json::to_vec(&self.st) {
            j.push(b'\n');
            let _ = self.out.write_all(&j);
            let _ = self.out.flush();
        }
        self.last = Instant::now();
    }
    fn text(&mut self, t: impl Into<String>) {
        self.st.text = t.into();
        self.st.frac = -1.0;
        self.save();
    }
    fn frac(&mut self, f: f32) {
        self.st.frac = f.clamp(0.0, 1.0);
        if self.last.elapsed() > Duration::from_millis(150) {
            self.save();
        }
    }
    fn note(&mut self, n: impl Into<String>) {
        self.st.notes.push(n.into());
        self.save();
    }
}

/// A plan is running: the helper must not quit halfway through one.
static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `--nx-disk-host <pipe> <app pid> <app user sid>`: serve plans from the app
/// until it closes (see session.rs).
pub fn host_main(args: &[String]) -> i32 {
    use std::io::{BufRead, BufReader};
    use std::os::windows::io::FromRawHandle;
    use std::sync::atomic::Ordering;
    let (Some(pipe), Some(Ok(app)), Some(sid)) = (args.first(), args.get(1).map(|a| a.parse::<u32>()), args.get(2)) else { return 2 };
    // Let NeXFiles bring itself back to the front (this process has no window).
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    // Quit with the app, but never in the middle of a plan.
    let app_proc = unsafe { windows::Win32::System::Threading::OpenProcess(windows::Win32::System::Threading::PROCESS_SYNCHRONIZE, false, app) };
    let Ok(app_proc) = app_proc else { return 2 };
    let app_proc = app_proc.0 as usize;
    std::thread::spawn(move || {
        unsafe {
            let h = windows::Win32::Foundation::HANDLE(app_proc as *mut _);
            windows::Win32::System::Threading::WaitForSingleObject(h, windows::Win32::System::Threading::INFINITE);
        }
        while BUSY.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(200));
        }
        std::process::exit(0);
    });
    let Some(h) = serve_pipe(pipe, sid, app) else { return 3 };
    let file = unsafe { std::fs::File::from_raw_handle(h as *mut _) };
    let Ok(out) = file.try_clone() else { return 3 };
    let mut input = BufReader::new(file);
    let mut r = Reporter { out, st: Status::default(), last: Instant::now() };
    let mut line = String::new();
    loop {
        line.clear();
        match input.read_line(&mut line) {
            Ok(0) | Err(_) => return 0, // the app is gone
            Ok(_) => {}
        }
        let Ok(plan) = serde_json::from_str::<Plan>(line.trim()) else { continue };
        BUSY.store(true, Ordering::SeqCst);
        r.st = Status { steps: plan.ops.len(), frac: -1.0, ..Default::default() };
        run_plan(&plan, &mut r);
        BUSY.store(false, Ordering::SeqCst);
    }
}

fn run_plan(plan: &Plan, r: &mut Reporter) {
    for (i, op) in plan.ops.iter().enumerate() {
        r.st.step = i;
        r.text(op.describe());
        if let Err(e) = run(op, r) {
            r.st.error = Some(e);
            r.st.done = true;
            r.save();
            return;
        }
    }
    r.st.step = plan.ops.len();
    r.st.done = true;
    r.st.frac = 1.0;
    r.text("Concluído");
}

/// Create the pipe so that only the app's user (and admins) can open it,
/// wait for the app, and check that it really is the app.
fn serve_pipe(name: &str, sid: &str, app: u32) -> Option<usize> {
    use windows::Win32::Foundation::{ERROR_PIPE_CONNECTED, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
    use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
    use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
    use windows::Win32::System::Pipes::*;
    if !sid.starts_with("S-1-") || !sid.chars().all(|c| c.is_ascii_digit() || c == '-' || c == 'S') {
        return None;
    }
    // System and admins: full; the app's user: read/write; medium integrity
    // may write (the app isn't elevated).
    let sddl = crate::shell::wide(&format!("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;{sid})S:(ML;;NW;;;ME)"));
    let mut sd = PSECURITY_DESCRIPTOR::default();
    unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(windows::core::PCWSTR(sddl.as_ptr()), SDDL_REVISION_1, &mut sd, None) }.ok()?;
    let sa = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd.0, bInheritHandle: false.into() };
    let w = crate::shell::wide(name);
    let h = unsafe {
        CreateNamedPipeW(
            windows::core::PCWSTR(w.as_ptr()),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            64 * 1024,
            64 * 1024,
            0,
            Some(&sa),
        )
    };
    unsafe {
        let _ = LocalFree(Some(HLOCAL(sd.0)));
    }
    if h.is_invalid() {
        return None;
    }
    let conn = unsafe { ConnectNamedPipe(h, None) };
    if let Err(e) = conn {
        if e.code() != ERROR_PIPE_CONNECTED.to_hresult() {
            return None;
        }
    }
    let mut client = 0u32;
    if unsafe { GetNamedPipeClientProcessId(h, &mut client) }.is_err() || client != app {
        return None;
    }
    Some(h.0 as usize)
}

fn run(op: &Op, r: &mut Reporter) -> Result<(), String> {
    match op {
        Op::Create { disk, offset, size, fs, label } => create(*disk, *offset, *size, *fs, label, r),
        Op::Delete { disk, offset } => delete(*disk, *offset, r),
        Op::Format { disk, offset, fs, label } => format(*disk, *offset, *fs, label, r),
        Op::Resize { disk, offset, new_offset, new_size } => resize(*disk, *offset, *new_offset, *new_size, r),
        Op::CopyInto { disk, from, into, folder } => copy_into(*disk, *from, *into, folder, r),
        Op::Convert { disk, offset, to } => convert(*disk, *offset, *to, r),
        Op::Label { letter, label } => win::set_label_here(*letter, label),
    }
}

fn disk(index: u32) -> Result<Disk, String> {
    let d = win::list_disks().into_iter().find(|d| d.index == index).ok_or("O disco não foi encontrado. Ele foi desconectado?")?;
    if d.dynamic {
        return Err("Discos dinâmicos não são suportados.".into());
    }
    Ok(d)
}

fn part(d: &Disk, offset: u64) -> Result<Part, String> {
    d.part_at(offset).cloned().ok_or_else(|| "A partição não está mais no lugar esperado. Atualize a lista e tente de novo.".into())
}

/// Refuse anything that would break Windows or the boot process.
fn guard(p: &Part, what: &str) -> Result<(), String> {
    if p.kind.protected() {
        return Err(format!("Não é possível {what} uma partição de {}.", p.kind.name()));
    }
    if p.windows() {
        return Err(format!("Não é possível {what} a partição onde o Windows está instalado."));
    }
    if p.logical {
        return Err("Partições lógicas (dentro de uma estendida) não são suportadas.".into());
    }
    Ok(())
}

fn ps_part(disk: u32, offset: u64) -> String {
    format!("(Get-Partition -DiskNumber {disk} | Where-Object {{ $_.Offset -eq {offset} }})")
}

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Free span [start, end) that partition `offset` could occupy (its own
/// space plus the unallocated space around it).
fn span_around(d: &Disk, offset: u64) -> (u64, u64) {
    let i = d.parts.iter().position(|p| p.offset == offset && p.kind != Kind::Extended).unwrap();
    let (before, after) = d.room(i);
    (offset - before, d.parts[i].end() + after)
}

fn raw_disk(d: &Disk) -> Result<RawDev, String> {
    RawDev::open(&win::drive_path(d.index), d.sector).map_err(|e| format!("Não foi possível abrir o disco: {e}"))
}

// --- Create / delete / format -------------------------------------------------

fn create(disk_n: u32, offset: u64, size: u64, fs: Fs, label: &str, r: &mut Reporter) -> Result<(), String> {
    let d = disk(disk_n)?;
    if d.style == Style::Raw {
        return Err("O disco não está inicializado.".into());
    }
    let free = d.segments().into_iter().any(|s| matches!(s, Seg::Free { offset: o, len } if offset >= o && offset + size <= o + len));
    if !free || offset % ALIGN != 0 {
        return Err("O espaço escolhido não está mais livre. Atualize a lista e tente de novo.".into());
    }
    if let Some(p) = fs.size_problem(size) {
        return Err(p);
    }
    r.text("Criando a partição");
    powershell(&format!("New-Partition -DiskNumber {disk_n} -Offset {offset} -Size {size} | Out-Null"))?;
    win::wait_partition(disk_n, offset).ok_or("A nova partição não apareceu. Atualize a lista.")?;
    format(disk_n, offset, fs, label, r)
}

fn delete(disk_n: u32, offset: u64, r: &mut Reporter) -> Result<(), String> {
    let d = disk(disk_n)?;
    let p = part(&d, offset)?;
    guard(&p, "excluir")?;
    if let Some(v) = &p.vol {
        if v.pagefile {
            return Err("A partição tem o arquivo de paginação do Windows e não pode ser excluída agora.".into());
        }
        // Make sure nothing has it open before it vanishes.
        drop(win::lock_volume(&v.guid)?);
    }
    r.text("Excluindo a partição");
    powershell(&format!("{} | Remove-Partition -Confirm:$false", ps_part(disk_n, offset)))?;
    Ok(())
}

fn ensure_letter(disk_n: u32, offset: u64) {
    if let Some(p) = win::wait_partition(disk_n, offset) {
        if p.vol.as_ref().is_some_and(|v| v.letter.is_none()) {
            let _ = powershell(&format!("{} | Add-PartitionAccessPath -AssignDriveLetter", ps_part(disk_n, offset)));
        }
    }
}

/// Take the drive letter away while the volume is rewritten. With no letter,
/// Explorer ignores the volume going RAW and coming back, so it doesn't pop
/// "format this disk?" or open a window over the app.
fn hide_letter(disk_n: u32, offset: u64, p: &Part) -> Option<char> {
    let l = p.vol.as_ref()?.letter?;
    powershell(&format!("{} | Remove-PartitionAccessPath -AccessPath '{l}:\\' -Confirm:$false", ps_part(disk_n, offset))).ok()?;
    Some(l)
}

/// Give the volume its letter back (the same one when possible).
fn restore_letter(disk_n: u32, offset: u64, letter: Option<char>) {
    if let Some(l) = letter {
        if win::wait_partition(disk_n, offset).is_some()
            && powershell(&format!("{} | Add-PartitionAccessPath -AccessPath '{l}:\\'", ps_part(disk_n, offset))).is_ok()
        {
            return;
        }
    }
    ensure_letter(disk_n, offset);
}

fn format(disk_n: u32, offset: u64, fs: Fs, label: &str, r: &mut Reporter) -> Result<(), String> {
    let d = disk(disk_n)?;
    let p = part(&d, offset)?;
    guard(&p, "formatar")?;
    if let Some(problem) = fs.size_problem(p.len) {
        return Err(problem);
    }
    if p.vol.as_ref().is_some_and(|v| v.pagefile) {
        return Err("A partição tem o arquivo de paginação do Windows e não pode ser formatada agora.".into());
    }
    let label: String = label.chars().take(fs.max_label()).collect();
    r.text(format!("Formatando em {}", fs.name()));
    let letter = hide_letter(disk_n, offset, &p);
    let res = write_fs(&d, p, fs, &label, r);
    // Windows can't read ext: leave it without a letter (no "format?" prompt).
    if !(fs.linux() && res.is_ok()) {
        restore_letter(disk_n, offset, letter);
    }
    res
}

fn write_fs(d: &Disk, p: Part, fs: Fs, label: &str, r: &mut Reporter) -> Result<(), String> {
    let (disk_n, offset) = (d.index, p.offset);

    if fs.linux() {
        let ver = match fs {
            Fs::Ext2 => ext::Version::Ext2,
            Fs::Ext3 => ext::Version::Ext3,
            _ => ext::Version::Ext4,
        };
        {
            let _lock = p.vol.as_ref().map(|v| win::lock_volume(&v.guid)).transpose()?;
            let mut dev = raw_disk(d)?;
            let mut region = Region { dev: &mut dev, base: p.offset, len: p.len };
            ext::format(&mut region, p.len, ver, label, &mut |f| r.frac(f)).map_err(|e| format!("Falha ao gravar o ext: {e}"))?;
        }
        // Linux type: Windows leaves it alone (and stops offering to format it).
        win::set_partition(disk_n, offset, offset, p.len, Some(guids::LINUX), Some(0x83))?;
        return Ok(());
    }

    // Windows file systems need a "basic data" partition first.
    if !matches!(p.kind, Kind::Data) {
        win::set_partition(disk_n, offset, offset, p.len, Some(guids::BASIC), Some(if fs == Fs::Fat32 { 0x0C } else { 0x07 }))?;
        win::wait_partition(disk_n, offset);
        std::thread::sleep(Duration::from_secs(1));
    }

    if fs == Fs::Fat32 && p.len > 32 * GB {
        // Windows refuses FAT32 above 32 GB: write it ourselves.
        let p = win::wait_partition(disk_n, offset).ok_or("A partição sumiu.")?;
        {
            let _lock = p.vol.as_ref().map(|v| win::lock_volume(&v.guid)).transpose()?;
            let mut dev = raw_disk(d)?;
            let mut region = Region { dev: &mut dev, base: p.offset, len: p.len };
            fat32::format(&mut region, p.len, d.sector, p.offset / d.sector as u64, label, &mut |f| r.frac(f)).map_err(|e| format!("Falha ao gravar o FAT32: {e}"))?;
        }
        if d.style == Style::Mbr {
            win::set_partition(disk_n, offset, offset, p.len, None, Some(0x0C))?;
        }
        return Ok(());
    }

    let fsname = match fs {
        Fs::Ntfs => "NTFS",
        Fs::ExFat => "exFAT",
        _ => "FAT32",
    };
    powershell(&format!(
        "{} | Format-Volume -FileSystem {fsname} -NewFileSystemLabel {} -Force -Confirm:$false | Out-Null",
        ps_part(disk_n, offset),
        quote(label)
    ))?;
    Ok(())
}

// --- Resize / move ------------------------------------------------------------

fn resize(disk_n: u32, offset: u64, new_offset: u64, new_size: u64, r: &mut Reporter) -> Result<(), String> {
    let d = disk(disk_n)?;
    let p = part(&d, offset)?;
    if p.kind.protected() || p.logical {
        return Err(format!("Não é possível alterar uma partição de {}.", p.kind.name()));
    }
    let (lo, hi) = span_around(&d, offset);
    if new_offset < lo || new_offset + new_size > hi || new_offset % ALIGN != 0 || new_size % d.sector as u64 != 0 {
        return Err("O novo tamanho ou posição não cabe no espaço livre. Atualize a lista e tente de novo.".into());
    }
    if new_offset != offset && p.windows() {
        return Err("A partição do Windows não pode ser movida com o Windows em uso.".into());
    }
    if new_size != p.len && !p.is_ntfs() {
        return Err("Só partições NTFS podem mudar de tamanho; as demais podem ser movidas.".into());
    }
    let mut cur = p.len;

    // 1. Shrink in place first, so a move copies less.
    if new_size < cur {
        r.text("Reduzindo a partição");
        if let Err(e) = powershell(&format!("{} | Resize-Partition -Size {new_size}", ps_part(disk_n, offset))) {
            let min = powershell(&format!("({} | Get-PartitionSupportedSize).SizeMin", ps_part(disk_n, offset))).ok().and_then(|s| s.trim().parse::<u64>().ok());
            return Err(match min {
                Some(m) => format!(
                    "O Windows não conseguiu reduzir até esse tamanho: há arquivos que não podem ser movidos no fim da partição. O menor tamanho possível agora é {}.\n\n{e}",
                    crate::util::format_size(m)
                ),
                None => e,
            });
        }
        cur = new_size;
    }

    // 2. Move the data to the new start.
    if new_offset != offset {
        let p = win::wait_partition(disk_n, offset).ok_or("A partição sumiu.")?;
        if p.vol.as_ref().is_some_and(|v| v.pagefile) {
            return Err("A partição tem o arquivo de paginação ou hibernação do Windows e não pode ser movida.".into());
        }
        r.text("Lendo o mapa de dados");
        let ranges = match &p.vol {
            Some(v) if p.is_ntfs() => win::ntfs_ranges(&v.guid, cur).unwrap_or_else(|_| vec![(0, cur)]),
            _ => vec![(0, cur)],
        };
        let bytes: u64 = ranges.iter().map(|(s, e)| e - s).sum();
        let lock = p.vol.as_ref().map(|v| win::lock_volume(&v.guid)).transpose()?;
        r.text(format!("Movendo {} de dados (não desligue o computador)", crate::util::format_size(bytes)));
        let mut dev = raw_disk(&d)?;
        mover::move_data(&mut dev, offset, new_offset, &ranges, &mut |f| r.frac(f)).map_err(|e| format!("Falha ao mover os dados: {e}"))?;
        mover::fix_boot(&mut dev, new_offset, cur, d.sector as u64).map_err(|e| format!("Falha ao ajustar o setor de boot: {e}"))?;
        drop(dev);
        r.text("Atualizando a tabela de partições");
        win::set_partition(disk_n, offset, new_offset, cur, None, None)?;
        drop(lock);
        win::wait_partition(disk_n, new_offset).ok_or("A partição não reapareceu na nova posição. Atualize a lista.")?;
        r.note(format!("Partição movida {}", if new_offset < offset { "para a esquerda" } else { "para a direita" }));
    }

    // 3. Grow into the free space.
    if new_size > cur {
        r.text("Aumentando a partição");
        // The file system needs a moment to mount after a move.
        let mut last = String::new();
        for _ in 0..20 {
            match powershell(&format!("{} | Resize-Partition -Size {new_size}", ps_part(disk_n, new_offset))) {
                Ok(_) => return Ok(()),
                Err(e) => last = e,
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        return Err(last);
    }
    Ok(())
}

// --- Copy / merge / convert ---------------------------------------------------

/// Top-level entries that belong to the file system, not the user.
fn system_entry(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n == "system volume information" || n.starts_with('$') || ["pagefile.sys", "hiberfil.sys", "swapfile.sys", "dumpstack.log.tmp"].contains(&n.as_str())
}

fn walk(dir: &Path, top: bool, out: &mut Vec<(PathBuf, u64)>) -> Result<(), String> {
    let rd = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if top && system_entry(&name) {
            continue;
        }
        let Ok(md) = e.metadata() else { continue };
        if md.is_dir() {
            out.push((e.path(), u64::MAX));
            walk(&e.path(), false, out)?;
        } else {
            out.push((e.path(), md.len()));
        }
    }
    Ok(())
}

/// Copy the user's files of `src` into `dst` (created). Returns bytes copied.
fn copy_tree(src: &Path, dst: &Path, r: &mut Reporter) -> Result<u64, String> {
    let mut items = Vec::new();
    walk(src, true, &mut items)?;
    let total: u64 = items.iter().filter(|i| i.1 != u64::MAX).map(|i| i.1).sum::<u64>().max(1);
    std::fs::create_dir_all(dst).map_err(|e| format!("{}: {e}", dst.display()))?;
    let mut done = 0;
    for (path, size) in items {
        let rel = path.strip_prefix(src).unwrap();
        let to = dst.join(rel);
        if size == u64::MAX {
            std::fs::create_dir_all(&to).map_err(|e| format!("{}: {e}", to.display()))?;
        } else {
            std::fs::copy(&path, &to).map_err(|e| format!("Falha ao copiar {}: {e}", rel.display()))?;
            done += size;
            r.frac(done as f32 / total as f32);
        }
    }
    Ok(done)
}

fn mounted(p: &Part) -> Result<Vol, String> {
    p.vol.clone().filter(|v| !v.fs.is_empty()).ok_or_else(|| format!("O Windows não consegue ler {}.", p.title()))
}

fn copy_into(disk_n: u32, from: u64, into: u64, folder: &str, r: &mut Reporter) -> Result<(), String> {
    let d = disk(disk_n)?;
    let (src, dst) = (part(&d, from)?, part(&d, into)?);
    guard(&src, "mesclar")?;
    let (sv, dv) = (mounted(&src)?, mounted(&dst)?);
    if sv.used() + 64 * MB > dv.free {
        return Err(format!("Não há espaço em {} para os {} de {}.", dst.title(), crate::util::format_size(sv.used()), src.title()));
    }
    let target = crate::util::unique_name(&dv.root(), folder, "");
    r.text(format!("Copiando os arquivos para {}", target.display()));
    copy_tree(&sv.root(), &target, r)?;
    r.note(format!("Arquivos de {} copiados para {}", src.title(), target.display()));
    Ok(())
}

fn convert(disk_n: u32, offset: u64, to: Fs, r: &mut Reporter) -> Result<(), String> {
    let d = disk(disk_n)?;
    let p = part(&d, offset)?;
    guard(&p, "converter")?;
    let v = mounted(&p)?;
    let from = v.fs.to_uppercase();

    // FAT → NTFS: Windows converts in place.
    if to == Fs::Ntfs && from.starts_with("FAT") {
        let letter = match v.letter {
            Some(l) => l,
            None => {
                powershell(&format!("{} | Add-PartitionAccessPath -AssignDriveLetter", ps_part(disk_n, offset)))?;
                win::wait_partition(disk_n, offset).and_then(|p| p.vol.and_then(|v| v.letter)).ok_or("Não foi possível dar uma letra à partição.")?
            }
        };
        r.text(format!("Convertendo {letter}: para NTFS (os arquivos ficam onde estão)"));
        use std::io::Write;
        use std::os::windows::process::CommandExt;
        let mut child = std::process::Command::new("convert.exe")
            .args([format!("{letter}:"), "/FS:NTFS".into(), "/X".into()])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .creation_flags(0x0800_0000)
            .spawn()
            .map_err(|e| format!("Não foi possível executar o convert: {e}"))?;
        // It asks for the current label to confirm.
        if let Some(mut i) = child.stdin.take() {
            let _ = write!(i, "{}\r\n", v.label);
        }
        let out = child.wait_with_output().map_err(|e| e.to_string())?;
        if !out.status.success() {
            let text = win::oem(&out.stdout) + &win::oem(&out.stderr);
            let tail: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).rev().take(3).collect();
            return Err(format!("O Windows não conseguiu converter: {}", tail.into_iter().rev().collect::<Vec<_>>().join(" ")));
        }
        return Ok(());
    }

    // Anything else: keep the files elsewhere, format, bring them back.
    if to == Fs::Fat32 {
        let mut items = Vec::new();
        walk(&v.root(), true, &mut items)?;
        if let Some((big, _)) = items.iter().find(|(_, s)| *s != u64::MAX && *s >= 4 * GB) {
            return Err(format!("{} tem 4 GB ou mais, e o FAT32 não guarda arquivos desse tamanho.", big.display()));
        }
    }
    let need = v.used() + 512 * MB;
    let staging = win::list_disks()
        .into_iter()
        .flat_map(|d| d.parts)
        .filter_map(|p| p.vol)
        .filter(|o| o.guid != v.guid && o.letter.is_some() && !o.fs.is_empty() && o.free >= need)
        .max_by_key(|o| o.free)
        .ok_or_else(|| format!("Para converter sem perder os arquivos é preciso {} livres em outra unidade, para guardá-los durante a conversão.", crate::util::format_size(need)))?;
    let keep = crate::util::unique_name(&staging.root(), "NeXFiles - conversão", "");
    r.text(format!("Guardando os arquivos em {}", keep.display()));
    copy_tree(&v.root(), &keep, r)?;
    let label = if to == Fs::Fat32 { String::from_utf8_lossy(&fat32::label_bytes(&v.label)).trim().to_string() } else { v.label.clone() };
    format(disk_n, offset, to, &label, r).map_err(|e| format!("{e}\n\nSeus arquivos estão guardados em {}.", keep.display()))?;
    let p = win::wait_partition(disk_n, offset).ok_or("A partição sumiu.")?;
    let nv = mounted(&p).map_err(|e| format!("{e}\n\nSeus arquivos estão guardados em {}.", keep.display()))?;
    r.text(format!("Devolvendo os arquivos para {}", p.title()));
    copy_tree(&keep, &nv.root(), r).map_err(|e| format!("{e}\n\nOs arquivos originais continuam em {}.", keep.display()))?;
    let _ = std::fs::remove_dir_all(&keep);
    Ok(())
}
