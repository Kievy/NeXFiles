//! Moving a partition's data to a new start offset on the same disk, and
//! fixing the boot sector fields that record where the partition starts.
//!
//! Source and destination may overlap: moving left copies from the start,
//! moving right copies from the end, so every chunk is read before anything
//! overwrites it.

use super::dev::Dev;
use std::io;

pub const CHUNK: u64 = 4 << 20;

/// Byte ranges (relative to the partition start) that hold data. Sorted,
/// non-overlapping.
pub type Ranges = Vec<(u64, u64)>;

/// Merge ranges closer than `gap` bytes (fewer, larger transfers).
pub fn coalesce(mut r: Ranges, gap: u64) -> Ranges {
    r.sort_unstable();
    let mut out: Ranges = Vec::with_capacity(r.len());
    for (s, e) in r {
        match out.last_mut() {
            Some(last) if s <= last.1 + gap => last.1 = last.1.max(e),
            _ => out.push((s, e)),
        }
    }
    out
}

/// Ranges of allocated clusters from an NTFS-style bitmap (bit set = used).
pub fn ranges_from_bitmap(bitmap: &[u8], clusters: u64, cluster: u64, part_len: u64) -> Ranges {
    let mut out = Vec::new();
    let mut i = 0;
    while i < clusters {
        if bitmap[(i / 8) as usize] & (1 << (i % 8)) == 0 {
            i += 1;
            continue;
        }
        let s = i;
        while i < clusters && bitmap[(i / 8) as usize] & (1 << (i % 8)) != 0 {
            i += 1;
        }
        out.push((s * cluster, i * cluster));
    }
    // Always carry the boot sector and whatever sits past the last cluster
    // (NTFS keeps its backup boot sector there).
    out.push((0, cluster.min(part_len)));
    let tail = (clusters * cluster).min(part_len);
    if tail < part_len {
        out.push((tail, part_len));
    }
    coalesce(out, 1 << 20)
}

/// Copy `ranges` of the partition at `from` to the same places relative to
/// `to`. `progress` gets the fraction of bytes copied.
pub fn move_data(dev: &mut dyn Dev, from: u64, to: u64, ranges: &Ranges, progress: &mut dyn FnMut(f32)) -> io::Result<()> {
    if from == to {
        return Ok(());
    }
    let total: u64 = ranges.iter().map(|(s, e)| e - s).sum::<u64>().max(1);
    let mut done = 0u64;
    let mut buf = vec![0u8; CHUNK as usize];
    // Chunks in the order that never overwrites unread data.
    let mut chunks: Vec<(u64, u64)> = Vec::new();
    for &(s, e) in ranges {
        let mut p = s;
        while p < e {
            let n = (e - p).min(CHUNK);
            chunks.push((p, n));
            p += n;
        }
    }
    if to > from {
        chunks.reverse();
    }
    for (p, n) in chunks {
        let b = &mut buf[..n as usize];
        dev.read_at(from + p, b)?;
        dev.write_at(to + p, b)?;
        done += n;
        progress(done as f32 / total as f32);
    }
    dev.flush()
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

/// The file system a boot sector belongs to, by its signature.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Boot {
    Ntfs,
    Fat32,
    Fat16,
    ExFat,
    Other,
}

pub fn sniff(bs: &[u8]) -> Boot {
    if &bs[3..11] == b"NTFS    " {
        Boot::Ntfs
    } else if &bs[3..11] == b"EXFAT   " {
        Boot::ExFat
    } else if bs.len() >= 90 && &bs[82..87] == b"FAT32" {
        Boot::Fat32
    } else if bs.len() >= 62 && &bs[54..57] == b"FAT" {
        Boot::Fat16
    } else {
        Boot::Other
    }
}

/// exFAT boot region checksum over sectors 0..=10.
pub fn exfat_checksum(region: &[u8], bps: usize) -> u32 {
    let mut sum: u32 = 0;
    for (i, &b) in region[..bps * 11].iter().enumerate() {
        if i == 106 || i == 107 || i == 112 {
            continue;
        }
        sum = sum.rotate_right(1).wrapping_add(b as u32);
    }
    sum
}

/// Point the boot sector(s) of the partition now at `part` (bytes) to its new
/// start. `sector` is the disk's logical sector size.
pub fn fix_boot(dev: &mut dyn Dev, part: u64, part_len: u64, sector: u64) -> io::Result<Boot> {
    let s = sector as usize;
    let mut bs = vec![0u8; s];
    dev.read_at(part, &mut bs)?;
    let kind = sniff(&bs);
    let start_sectors = part / sector;
    match kind {
        Boot::Ntfs | Boot::Fat32 | Boot::Fat16 => {
            let hidden = start_sectors.min(u32::MAX as u64) as u32;
            bs[28..32].copy_from_slice(&hidden.to_le_bytes());
            dev.write_at(part, &bs)?;
            let backup = match kind {
                // NTFS: the last sector of the volume.
                Boot::Ntfs => {
                    let total = u64::from_le_bytes(bs[40..48].try_into().unwrap());
                    let at = total * sector;
                    (at + sector <= part_len).then_some(at)
                }
                Boot::Fat32 => Some(u16_at(&bs, 50) as u64 * sector).filter(|&a| a > 0),
                _ => None,
            };
            if let Some(at) = backup {
                let mut b = vec![0u8; s];
                dev.read_at(part + at, &mut b)?;
                if sniff(&b) == kind {
                    b[28..32].copy_from_slice(&hidden.to_le_bytes());
                    dev.write_at(part + at, &b)?;
                }
            }
        }
        Boot::ExFat => {
            let bps = 1usize << bs[108];
            let mut region = vec![0u8; bps * 12];
            dev.read_at(part, &mut region)?;
            region[64..72].copy_from_slice(&start_sectors.to_le_bytes());
            let sum = exfat_checksum(&region, bps);
            for c in region[bps * 11..].chunks_mut(4) {
                c.copy_from_slice(&sum.to_le_bytes());
            }
            dev.write_at(part, &region)?;
            dev.write_at(part + bps as u64 * 12, &region)?;
        }
        Boot::Other => {}
    }
    dev.flush()?;
    Ok(kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Mem(Vec<u8>);
    impl Dev for Mem {
        fn read_at(&mut self, off: u64, buf: &mut [u8]) -> io::Result<()> {
            buf.copy_from_slice(&self.0[off as usize..off as usize + buf.len()]);
            Ok(())
        }
        fn write_at(&mut self, off: u64, buf: &[u8]) -> io::Result<()> {
            self.0[off as usize..off as usize + buf.len()].copy_from_slice(buf);
            Ok(())
        }
    }

    fn pattern(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 7 + i / 4093) as u8).collect()
    }

    #[test]
    fn overlapping_moves_keep_data() {
        let len = 11 * CHUNK as usize + 12345;
        for (from, to) in [(3u64 << 20, 1 << 20), (1 << 20, 3 << 20), (8 << 20, 1 << 20), (1 << 20, 30 << 20)] {
            let mut disk = Mem(vec![0; 80 << 20]);
            let data = pattern(len);
            disk.0[from as usize..from as usize + len].copy_from_slice(&data);
            move_data(&mut disk, from, to, &vec![(0, len as u64)], &mut |_| {}).unwrap();
            assert!(disk.0[to as usize..to as usize + len] == data[..], "move {from} -> {to}");
        }
    }

    #[test]
    fn sparse_ranges_move() {
        let mut disk = Mem(vec![0; 40 << 20]);
        let data = pattern(16 << 20);
        disk.0[(4 << 20)..(20 << 20)].copy_from_slice(&data);
        let ranges = vec![(0, 1 << 20), (5 << 20, 7 << 20), ((16 << 20) - 4096, 16 << 20)];
        move_data(&mut disk, 4 << 20, 6 << 20, &ranges, &mut |_| {}).unwrap();
        for (s, e) in ranges {
            let (s, e) = (s as usize, e as usize);
            assert!(disk.0[(6 << 20) + s..(6 << 20) + e] == data[s..e]);
        }
    }

    #[test]
    fn bitmap_ranges() {
        // clusters 0-1 and 5 used, 8 clusters of 4 KB, partition 40 KB.
        let r = ranges_from_bitmap(&[0b0010_0011], 8, 4096, 40960);
        assert_eq!(r, vec![(0, 40960)]); // all within the 1 MB coalesce gap
        let r = ranges_from_bitmap(&[0b0000_0001, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0b1000_0000], 512, 4096, 512 * 4096 + 512);
        assert_eq!(r, vec![(0, 4096), (511 * 4096, 512 * 4096 + 512)]);
    }

    #[test]
    fn fat32_boot_fixed() {
        let mut disk = Mem(vec![0; 200 << 20]);
        let part = 1u64 << 20;
        let mut region = super::super::dev::Region { dev: &mut disk, base: part, len: 96 << 20 };
        crate::disk::fat32::format(&mut region, 96 << 20, 512, 2048, "X", &mut |_| {}).unwrap();
        // Move it to 64 MB and fix the hidden sectors.
        move_data(&mut disk, part, 64 << 20, &vec![(0, 96 << 20)], &mut |_| {}).unwrap();
        assert_eq!(fix_boot(&mut disk, 64 << 20, 96 << 20, 512).unwrap(), Boot::Fat32);
        let at = (64usize << 20) + 28;
        assert_eq!(u32::from_le_bytes(disk.0[at..at + 4].try_into().unwrap()), (64 << 20) / 512);
        let bk = (64usize << 20) + 6 * 512 + 28;
        assert_eq!(u32::from_le_bytes(disk.0[bk..bk + 4].try_into().unwrap()), (64 << 20) / 512);
    }

    #[test]
    fn exfat_boot_fixed() {
        // Minimal exFAT boot region: signature, sector shift and checksum.
        let mut disk = Mem(vec![0; 8 << 20]);
        let mut region = vec![0u8; 512 * 12];
        region[3..11].copy_from_slice(b"EXFAT   ");
        region[108] = 9;
        region[510] = 0x55;
        region[511] = 0xAA;
        let sum = exfat_checksum(&region, 512);
        for c in region[512 * 11..].chunks_mut(4) {
            c.copy_from_slice(&sum.to_le_bytes());
        }
        disk.0[(2 << 20)..(2 << 20) + region.len()].copy_from_slice(&region);
        assert_eq!(fix_boot(&mut disk, 2 << 20, 4 << 20, 512).unwrap(), Boot::ExFat);
        let r = &disk.0[(2 << 20)..(2 << 20) + 512 * 12];
        assert_eq!(u64::from_le_bytes(r[64..72].try_into().unwrap()), (2 << 20) / 512);
        let want = exfat_checksum(r, 512);
        assert_eq!(u32::from_le_bytes(r[512 * 11..512 * 11 + 4].try_into().unwrap()), want);
        // Backup region matches.
        assert_eq!(&disk.0[(2 << 20)..(2 << 20) + 512 * 12], &disk.0[(2 << 20) + 512 * 12..(2 << 20) + 512 * 24]);
    }
}
