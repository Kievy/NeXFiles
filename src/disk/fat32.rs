//! FAT32 formatter. Windows refuses FAT32 above 32 GB; this one formats any
//! size FAT32 allows (up to 2 TB with 512-byte sectors), with the data area
//! aligned to 1 MB like modern formatters do.

use super::dev::{Dev, zero};
use std::io;

const RESERVED_MIN: u32 = 32;
const FATS: u32 = 2;
const MIN_CLUSTERS: u64 = 65_525;
const MAX_CLUSTERS: u64 = 0x0FFF_FFF5;

pub struct Layout {
    pub spc: u32,
    pub reserved: u32,
    pub fat_sectors: u32,
    pub clusters: u32,
    pub total: u32,
}

/// Default cluster size by volume size (what Windows would pick).
fn default_spc(size: u64, bps: u32) -> u32 {
    let gib = 1u64 << 30;
    let bytes = if size <= 8 * gib {
        4096
    } else if size <= 16 * gib {
        8192
    } else if size <= 32 * gib {
        16384
    } else {
        32768
    };
    (bytes / bps).max(1)
}

pub fn plan(size: u64, bps: u32) -> Result<Layout, String> {
    let total = size / bps as u64;
    if total > u32::MAX as u64 {
        return Err("FAT32 aceita no máximo 2 TB nesta partição".into());
    }
    let total = total as u32;
    let align = (1u32 << 20) / bps;
    let mut spc = default_spc(size, bps);
    loop {
        // FAT size for this cluster size (4 bytes per cluster, two copies).
        let fat = ((4 * (total as u64 - RESERVED_MIN as u64)) / (spc as u64 * bps as u64 + 4 * FATS as u64) + 1) as u32;
        let fat = fat.div_ceil(8) * 8;
        // Push the data area to a 1 MB boundary.
        let meta = RESERVED_MIN + FATS * fat;
        let reserved = meta.div_ceil(align) * align - FATS * fat;
        let data = total.saturating_sub(reserved + FATS * fat);
        let clusters = (data / spc) as u64;
        if clusters >= MIN_CLUSTERS && clusters < MAX_CLUSTERS && (clusters + 2) * 4 <= fat as u64 * bps as u64 {
            return Ok(Layout { spc, reserved, fat_sectors: fat, clusters: clusters as u32, total });
        }
        if clusters >= MAX_CLUSTERS && spc < 128 {
            spc *= 2;
        } else if clusters < MIN_CLUSTERS && spc > 1 {
            spc /= 2;
        } else if clusters < MIN_CLUSTERS {
            return Err("Partição pequena demais para FAT32 (mínimo de ~33 MB)".into());
        } else {
            return Err("Partição grande demais para FAT32".into());
        }
    }
}

/// FAT short label: uppercase, 11 bytes, space padded.
pub fn label_bytes(label: &str) -> [u8; 11] {
    let mut out = [b' '; 11];
    let clean: Vec<u8> = label
        .chars()
        .filter_map(|c| {
            let c = crate::disk::fold_ascii(c).to_ascii_uppercase();
            (c.is_ascii_alphanumeric() || " _-!#$%&'()@^`{}~".contains(c)).then_some(c as u8)
        })
        .take(11)
        .collect();
    out[..clean.len()].copy_from_slice(&clean);
    out
}

pub fn format(dev: &mut dyn Dev, size: u64, bps: u32, hidden: u64, label: &str, progress: &mut dyn FnMut(f32)) -> io::Result<Layout> {
    let l = plan(size, bps).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let b = bps as u64;
    let lab = label_bytes(label);
    let serial = (crate::util::now_nanos() as u32) ^ 0x4E58_4653;

    // Clear everything before the data area plus the root cluster.
    let meta_end = (l.reserved as u64 + (FATS * l.fat_sectors) as u64) * b;
    let root_len = l.spc as u64 * b;
    let chunk = 8 << 20;
    let mut at = 0;
    while at < meta_end + root_len {
        let n = chunk.min(meta_end + root_len - at);
        zero(dev, at, n)?;
        at += n;
        progress(at as f32 / (meta_end + root_len) as f32 * 0.9);
    }

    let mut bs = vec![0u8; bps as usize];
    bs[0..3].copy_from_slice(&[0xEB, 0x58, 0x90]);
    bs[3..11].copy_from_slice(b"MSWIN4.1");
    bs[11..13].copy_from_slice(&(bps as u16).to_le_bytes());
    bs[13] = l.spc as u8;
    bs[14..16].copy_from_slice(&(l.reserved as u16).to_le_bytes());
    bs[16] = FATS as u8;
    bs[21] = 0xF8;
    bs[24..26].copy_from_slice(&63u16.to_le_bytes());
    bs[26..28].copy_from_slice(&255u16.to_le_bytes());
    bs[28..32].copy_from_slice(&(hidden.min(u32::MAX as u64) as u32).to_le_bytes());
    bs[32..36].copy_from_slice(&l.total.to_le_bytes());
    bs[36..40].copy_from_slice(&l.fat_sectors.to_le_bytes());
    bs[44..48].copy_from_slice(&2u32.to_le_bytes()); // root cluster
    bs[48..50].copy_from_slice(&1u16.to_le_bytes()); // FSInfo
    bs[50..52].copy_from_slice(&6u16.to_le_bytes()); // backup boot
    bs[64] = 0x80;
    bs[66] = 0x29;
    bs[67..71].copy_from_slice(&serial.to_le_bytes());
    bs[71..82].copy_from_slice(if label.trim().is_empty() { b"NO NAME    " } else { &lab });
    bs[82..90].copy_from_slice(b"FAT32   ");
    // Not bootable: halt if anyone tries.
    bs[90..93].copy_from_slice(&[0xF4, 0xEB, 0xFD]);
    bs[510] = 0x55;
    bs[511] = 0xAA;

    let mut fsinfo = vec![0u8; bps as usize];
    fsinfo[0..4].copy_from_slice(&0x4161_5252u32.to_le_bytes());
    fsinfo[484..488].copy_from_slice(&0x6141_7272u32.to_le_bytes());
    fsinfo[488..492].copy_from_slice(&(l.clusters - 1).to_le_bytes());
    fsinfo[492..496].copy_from_slice(&3u32.to_le_bytes());
    fsinfo[508..512].copy_from_slice(&0xAA55_0000u32.to_le_bytes());

    let mut third = vec![0u8; bps as usize];
    third[510] = 0x55;
    third[511] = 0xAA;

    for base in [0u64, 6] {
        dev.write_at(base * b, &bs)?;
        dev.write_at((base + 1) * b, &fsinfo)?;
        dev.write_at((base + 2) * b, &third)?;
    }

    // FAT: media, end-of-chain marker, and the root directory's cluster.
    let mut head = vec![0u8; bps as usize];
    head[0..4].copy_from_slice(&0x0FFF_FFF8u32.to_le_bytes());
    head[4..8].copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());
    head[8..12].copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());
    for i in 0..FATS {
        dev.write_at((l.reserved + i * l.fat_sectors) as u64 * b, &head)?;
    }

    if !label.trim().is_empty() {
        let mut e = vec![0u8; bps as usize];
        e[0..11].copy_from_slice(&lab);
        e[11] = 0x08; // volume label
        dev.write_at(meta_end, &e)?;
    }
    dev.flush()?;
    progress(1.0);
    Ok(l)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::dev::FileDev;
    use std::io::{Read, Write};

    fn image(name: &str, size: u64) -> (std::path::PathBuf, std::fs::File) {
        let p = std::env::temp_dir().join(format!("nx-{name}-{}.img", std::process::id()));
        let f = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&p).unwrap();
        f.set_len(size).unwrap();
        (p, f)
    }

    #[test]
    fn plans() {
        let gib = 1u64 << 30;
        assert!(plan(20 << 20, 512).is_err());
        let small = plan(64 << 20, 512).unwrap();
        assert!(small.clusters as u64 >= MIN_CLUSTERS);
        let big = plan(120 * gib, 512).unwrap();
        assert_eq!(big.spc * 512, 32768);
        assert_eq!((big.reserved + 2 * big.fat_sectors) % 2048, 0, "data area aligned to 1 MB");
        assert!(plan(3000 * gib, 512).is_err());
    }

    #[test]
    fn formats_readable_volume() {
        let (p, f) = image("fat32", 96 << 20);
        let mut dev = FileDev(f);
        format(&mut dev, 96 << 20, 512, 2048, "Pendrive", &mut |_| {}).unwrap();
        drop(dev);

        let f = std::fs::OpenOptions::new().read(true).write(true).open(&p).unwrap();
        let fs = fatfs::FileSystem::new(f, fatfs::FsOptions::new()).unwrap();
        assert_eq!(fs.fat_type(), fatfs::FatType::Fat32);
        assert_eq!(fs.volume_label(), "PENDRIVE");
        {
            let root = fs.root_dir();
            let mut file = root.create_file("ola.txt").unwrap();
            file.write_all(&vec![7u8; 300_000]).unwrap();
            drop(file);
            root.create_dir("pasta").unwrap();
            let mut back = Vec::new();
            root.open_file("ola.txt").unwrap().read_to_end(&mut back).unwrap();
            assert_eq!(back.len(), 300_000);
        }
        let stats = fs.stats().unwrap();
        assert!(stats.free_clusters() > 20_000);
        drop(fs);
        let _ = std::fs::remove_file(p);
    }
}
