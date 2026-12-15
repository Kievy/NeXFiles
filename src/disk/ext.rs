//! ext2 / ext3 / ext4 formatter (Windows has none).
//!
//! Classic layout without flex_bg or checksums, which every Linux kernel and
//! e2fsck accept: 4 KB blocks, 32768 blocks per group, 256-byte inodes,
//! sparse superblock backups. ext3 adds a journal (inode 8); ext4 adds extents,
//! huge_file, dir_nlink and extra_isize on top. All inode tables are zeroed,
//! so the result needs no lazy initialisation.

use super::dev::{Dev, zero};
use std::io;

const BS: u64 = 4096;
const BPG: u64 = BS * 8;
const INODE_SIZE: u64 = 256;
const INODES_PER_BLOCK: u64 = BS / INODE_SIZE;
const BYTES_PER_INODE: u64 = 16384;
const FIRST_INO: u32 = 11;
const ROOT_INO: u32 = 2;
const JOURNAL_INO: u32 = 8;
const LPF_INO: u32 = 11;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Version {
    Ext2,
    Ext3,
    Ext4,
}

impl Version {
    fn journal(self) -> bool {
        self != Version::Ext2
    }
    fn extents(self) -> bool {
        self == Version::Ext4
    }
}

#[derive(Debug)]
pub struct Geometry {
    pub blocks: u64,
    pub groups: u64,
    pub ipg: u64,
    pub gdt_blocks: u64,
    pub itable_blocks: u64,
    pub journal_blocks: u64,
}

fn is_power_of(mut n: u64, b: u64) -> bool {
    while n > 1 && n % b == 0 {
        n /= b;
    }
    n == 1
}

/// Groups that carry a superblock + descriptor backup (sparse_super).
pub fn has_super(g: u64) -> bool {
    g <= 1 || is_power_of(g, 3) || is_power_of(g, 5) || is_power_of(g, 7)
}

impl Geometry {
    fn group_len(&self, g: u64) -> u64 {
        if g + 1 == self.groups { self.blocks - g * BPG } else { BPG }
    }
    fn overhead(&self, g: u64) -> u64 {
        (if has_super(g) { 1 + self.gdt_blocks } else { 0 }) + 2 + self.itable_blocks
    }
    /// (block bitmap, inode bitmap, inode table) of a group.
    fn meta(&self, g: u64) -> (u64, u64, u64) {
        let b = g * BPG + if has_super(g) { 1 + self.gdt_blocks } else { 0 };
        (b, b + 1, b + 2)
    }
    pub fn inodes(&self) -> u64 {
        self.ipg * self.groups
    }
}

/// Blocks needed to map `n` data blocks with ext2/3 indirect blocks.
fn indirect_meta(n: u64) -> u64 {
    let per = BS / 4;
    let mut meta = 0;
    if n > 12 {
        meta += 1;
    }
    if n > 12 + per {
        let rest = n - 12 - per;
        meta += 1 + rest.div_ceil(per);
    }
    meta
}

pub fn plan(size: u64, ver: Version) -> Result<Geometry, String> {
    let mut blocks = size / BS;
    if blocks < 4096 {
        return Err("Partição pequena demais para ext (mínimo de 16 MB)".into());
    }
    if blocks > u32::MAX as u64 {
        return Err("Partição grande demais para este formatador (máximo de 16 TB)".into());
    }
    let mut groups = blocks.div_ceil(BPG);
    let mut geo = loop {
        let target = (blocks * BS / BYTES_PER_INODE).max(64);
        let ipg = target.div_ceil(groups).div_ceil(INODES_PER_BLOCK) * INODES_PER_BLOCK;
        let ipg = ipg.clamp(INODES_PER_BLOCK, BPG);
        let gdt_blocks = (groups * 32).div_ceil(BS);
        let geo = Geometry { blocks, groups, ipg, gdt_blocks, itable_blocks: ipg / INODES_PER_BLOCK, journal_blocks: 0 };
        // A tail group too small for its own metadata is dropped.
        let last = groups - 1;
        if groups > 1 && geo.group_len(last) < geo.overhead(last) + 64 {
            groups -= 1;
            blocks = groups * BPG;
            continue;
        }
        break geo;
    };
    if ver.journal() {
        let free0 = geo.group_len(0) - geo.overhead(0) - 2;
        let mut j = match geo.blocks {
            b if b < 32_768 => 1024,
            b if b < 262_144 => 4096,
            b if b < 524_288 => 8192,
            _ => 16_384,
        };
        let need = |j: u64| j + if ver.extents() { 0 } else { indirect_meta(j) } + 64;
        while j > 1024 && need(j) > free0 {
            j /= 2;
        }
        if need(j) > free0 {
            return Err("Partição pequena demais para o journal".into());
        }
        geo.journal_blocks = j;
    }
    Ok(geo)
}

fn put16(b: &mut [u8], at: usize, v: u16) {
    b[at..at + 2].copy_from_slice(&v.to_le_bytes());
}
fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}
fn put32be(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_be_bytes());
}

fn set_bit(map: &mut [u8], i: u64) {
    map[(i / 8) as usize] |= 1 << (i % 8);
}

/// i_block for a contiguous run, as one extent.
fn extent_iblock(start: u64, len: u64) -> [u8; 60] {
    let mut b = [0u8; 60];
    put16(&mut b, 0, 0xF30A); // magic
    put16(&mut b, 2, 1); // entries
    put16(&mut b, 4, 4); // max
    put16(&mut b, 6, 0); // depth
    put32(&mut b, 12, 0); // logical block
    put16(&mut b, 16, len as u16);
    put16(&mut b, 18, (start >> 32) as u16);
    put32(&mut b, 20, start as u32);
    b
}

/// i_block + indirect blocks for a contiguous run of data blocks; the
/// indirect blocks go at `meta_at`.. . Returns (i_block, [(block, contents)]).
fn indirect_iblock(start: u64, len: u64, meta_at: u64) -> ([u8; 60], Vec<(u64, Vec<u8>)>) {
    let per = BS / 4;
    let mut ib = [0u8; 60];
    let mut out = Vec::new();
    let mut next_meta = meta_at;
    for i in 0..len.min(12) {
        put32(&mut ib, (i * 4) as usize, (start + i) as u32);
    }
    if len > 12 {
        let blk = next_meta;
        next_meta += 1;
        put32(&mut ib, 48, blk as u32);
        let mut b = vec![0u8; BS as usize];
        for i in 0..(len - 12).min(per) {
            put32(&mut b, (i * 4) as usize, (start + 12 + i) as u32);
        }
        out.push((blk, b));
    }
    if len > 12 + per {
        let dind = next_meta;
        next_meta += 1;
        put32(&mut ib, 52, dind as u32);
        let mut d = vec![0u8; BS as usize];
        let mut first = 12 + per;
        let mut k = 0;
        while first < len {
            let blk = next_meta;
            next_meta += 1;
            put32(&mut d, k * 4, blk as u32);
            let mut b = vec![0u8; BS as usize];
            for i in 0..(len - first).min(per) {
                put32(&mut b, (i * 4) as usize, (start + first + i) as u32);
            }
            out.push((blk, b));
            first += per;
            k += 1;
        }
        out.push((dind, d));
    }
    (ib, out)
}

struct Inode {
    mode: u16,
    links: u16,
    size: u64,
    blocks: u64, // in 4 KB blocks, data + mapping
    flags: u32,
    iblock: [u8; 60],
}

fn inode_bytes(i: &Inode, now: u32) -> [u8; INODE_SIZE as usize] {
    let mut b = [0u8; INODE_SIZE as usize];
    put16(&mut b, 0, i.mode);
    put32(&mut b, 4, i.size as u32);
    for at in [8, 12, 16] {
        put32(&mut b, at, now);
    }
    put16(&mut b, 26, i.links);
    put32(&mut b, 28, (i.blocks * (BS / 512)) as u32);
    put32(&mut b, 32, i.flags);
    b[40..100].copy_from_slice(&i.iblock);
    put32(&mut b, 108, (i.size >> 32) as u32);
    put16(&mut b, 128, 32); // i_extra_isize
    put32(&mut b, 144, now); // i_crtime
    b
}

fn dirent(buf: &mut [u8], at: usize, ino: u32, rec_len: u16, name: &str) -> usize {
    put32(buf, at, ino);
    put16(buf, at + 4, rec_len);
    buf[at + 6] = name.len() as u8;
    buf[at + 7] = 2; // directory
    buf[at + 8..at + 8 + name.len()].copy_from_slice(name.as_bytes());
    at + rec_len as usize
}

fn uuid() -> [u8; 16] {
    let mut s = crate::util::now_nanos() ^ ((std::process::id() as u128) << 64);
    let mut u = [0u8; 16];
    for b in u.iter_mut() {
        // xorshift over the seed
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        *b = (s >> 40) as u8;
    }
    u[6] = (u[6] & 0x0F) | 0x40;
    u[8] = (u[8] & 0x3F) | 0x80;
    u
}

pub fn format(dev: &mut dyn Dev, size: u64, ver: Version, label: &str, progress: &mut dyn FnMut(f32)) -> io::Result<Geometry> {
    let geo = plan(size, ver).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let now = (crate::util::now_nanos() / 1_000_000_000) as u32;
    let fs_uuid = uuid();

    // Group 0 data area: root dir, lost+found, then the journal.
    let (_, _, it0) = geo.meta(0);
    let data0 = it0 + geo.itable_blocks;
    let root_blk = data0;
    let lpf_blk = data0 + 1;
    let j_start = data0 + 2;
    let j_len = geo.journal_blocks;
    let mut extra_blocks: Vec<(u64, Vec<u8>)> = Vec::new();
    let mut used0 = 2u64;

    let dir_iblock = |blk: u64| -> [u8; 60] {
        if ver.extents() {
            extent_iblock(blk, 1)
        } else {
            let mut b = [0u8; 60];
            put32(&mut b, 0, blk as u32);
            b
        }
    };
    let ext_flag = if ver.extents() { 0x80000 } else { 0 };
    let mut inodes: Vec<(u32, Inode)> = vec![
        (ROOT_INO, Inode { mode: 0o040755, links: 3, size: BS, blocks: 1, flags: ext_flag, iblock: dir_iblock(root_blk) }),
        (LPF_INO, Inode { mode: 0o040700, links: 2, size: BS, blocks: 1, flags: ext_flag, iblock: dir_iblock(lpf_blk) }),
    ];
    let mut jnl_backup = None;
    if j_len > 0 {
        let (iblock, meta_blocks) = if ver.extents() {
            (extent_iblock(j_start, j_len), 0)
        } else {
            let (ib, meta) = indirect_iblock(j_start, j_len, j_start + j_len);
            let n = meta.len() as u64;
            extra_blocks.extend(meta);
            (ib, n)
        };
        used0 += j_len + meta_blocks;
        jnl_backup = Some(iblock);
        inodes.push((JOURNAL_INO, Inode { mode: 0o100600, links: 1, size: j_len * BS, blocks: j_len + meta_blocks, flags: ext_flag, iblock }));
    }

    // Free space accounting.
    let mut free_blocks = Vec::with_capacity(geo.groups as usize);
    for g in 0..geo.groups {
        let used = geo.overhead(g) + if g == 0 { used0 } else { 0 };
        free_blocks.push(geo.group_len(g) - used);
    }
    let total_free: u64 = free_blocks.iter().sum();
    let free_inodes = geo.inodes() - FIRST_INO as u64;

    // Superblock.
    let mut sb = vec![0u8; 1024];
    put32(&mut sb, 0, geo.inodes() as u32);
    put32(&mut sb, 4, geo.blocks as u32);
    put32(&mut sb, 8, (geo.blocks / 20) as u32);
    put32(&mut sb, 12, total_free as u32);
    put32(&mut sb, 16, free_inodes as u32);
    put32(&mut sb, 20, 0); // first data block
    put32(&mut sb, 24, 2); // 1024 << 2
    put32(&mut sb, 28, 2);
    put32(&mut sb, 32, BPG as u32);
    put32(&mut sb, 36, BPG as u32);
    put32(&mut sb, 40, geo.ipg as u32);
    put32(&mut sb, 48, now);
    put16(&mut sb, 54, 0xFFFF); // no forced checks
    put16(&mut sb, 56, 0xEF53);
    put16(&mut sb, 58, 1); // clean
    put16(&mut sb, 60, 1); // continue on errors
    put32(&mut sb, 64, now);
    put32(&mut sb, 76, 1); // dynamic revision
    put32(&mut sb, 84, FIRST_INO);
    put16(&mut sb, 88, INODE_SIZE as u16);
    let compat = if ver.journal() { 0x4 } else { 0 };
    let incompat = 0x2 | if ver.extents() { 0x40 } else { 0 };
    let ro_compat = 0x1 | 0x2 | if ver.extents() { 0x8 | 0x20 | 0x40 } else { 0 };
    put32(&mut sb, 92, compat);
    put32(&mut sb, 96, incompat);
    put32(&mut sb, 100, ro_compat);
    sb[104..120].copy_from_slice(&fs_uuid);
    let lab: Vec<u8> = label.bytes().take(16).collect();
    sb[120..120 + lab.len()].copy_from_slice(&lab);
    if j_len > 0 {
        put32(&mut sb, 224, JOURNAL_INO);
    }
    sb[236..252].copy_from_slice(&uuid());
    sb[252] = 1; // half_md4
    if let Some(ib) = jnl_backup {
        sb[253] = 1; // s_jnl_blocks holds a copy of the journal inode
        sb[268..328].copy_from_slice(&ib);
        put32(&mut sb, 268 + 15 * 4, ((j_len * BS) >> 32) as u32);
        put32(&mut sb, 268 + 16 * 4, (j_len * BS) as u32);
    }
    put32(&mut sb, 264, now);
    put16(&mut sb, 348, 32);
    put16(&mut sb, 350, 32);
    put32(&mut sb, 352, 0x1); // signed directory hash

    // Group descriptors.
    let mut gdt = vec![0u8; (geo.gdt_blocks * BS) as usize];
    for g in 0..geo.groups {
        let (bb, ib, it) = geo.meta(g);
        let d = &mut gdt[(g * 32) as usize..(g * 32 + 32) as usize];
        put32(d, 0, bb as u32);
        put32(d, 4, ib as u32);
        put32(d, 8, it as u32);
        put16(d, 12, free_blocks[g as usize] as u16);
        put16(d, 14, (geo.ipg - if g == 0 { FIRST_INO as u64 } else { 0 }) as u16);
        put16(d, 16, if g == 0 { 2 } else { 0 });
    }

    // Wipe old signatures at both ends of the partition.
    zero(dev, 0, 1 << 20)?;
    let tail = size.saturating_sub(1 << 20).max(1 << 20);
    zero(dev, tail, size - tail)?;

    let work = geo.groups as f32 + (j_len as f32 / BPG as f32);
    for g in 0..geo.groups {
        let start = g * BPG;
        if has_super(g) {
            let mut blk = vec![0u8; BS as usize];
            let mut s = sb.clone();
            put16(&mut s, 90, g as u16);
            // Group 0's superblock sits 1024 bytes into block 0.
            let at = if g == 0 { 1024 } else { 0 };
            blk[at..at + 1024].copy_from_slice(&s);
            dev.write_at(start * BS, &blk)?;
            dev.write_at((start + 1) * BS, &gdt)?;
        }
        let (bb, ib, it) = geo.meta(g);
        let mut bmap = vec![0u8; BS as usize];
        let used = geo.overhead(g) + if g == 0 { used0 } else { 0 };
        for i in 0..used {
            set_bit(&mut bmap, i);
        }
        for i in geo.group_len(g)..BPG {
            set_bit(&mut bmap, i);
        }
        dev.write_at(bb * BS, &bmap)?;
        let mut imap = vec![0u8; BS as usize];
        if g == 0 {
            for i in 0..FIRST_INO as u64 {
                set_bit(&mut imap, i);
            }
        }
        for i in geo.ipg..BPG {
            set_bit(&mut imap, i);
        }
        dev.write_at(ib * BS, &imap)?;
        zero(dev, it * BS, geo.itable_blocks * BS)?;
        progress(g as f32 / work);
    }

    // Inodes live in group 0's table (numbers start at 1).
    for (n, ino) in &inodes {
        dev.write_at(it0 * BS + (*n as u64 - 1) * INODE_SIZE, &inode_bytes(ino, now))?;
    }

    // Root and lost+found directory blocks.
    let mut root = vec![0u8; BS as usize];
    let at = dirent(&mut root, 0, ROOT_INO, 12, ".");
    let at = dirent(&mut root, at, ROOT_INO, 12, "..");
    dirent(&mut root, at, LPF_INO, (BS as usize - at) as u16, "lost+found");
    dev.write_at(root_blk * BS, &root)?;
    let mut lpf = vec![0u8; BS as usize];
    let at = dirent(&mut lpf, 0, LPF_INO, 12, ".");
    dirent(&mut lpf, at, ROOT_INO, (BS as usize - at) as u16, "..");
    dev.write_at(lpf_blk * BS, &lpf)?;

    if j_len > 0 {
        // Zeroed so no stale block from an older journal can ever replay.
        zero(dev, j_start * BS, j_len * BS)?;
        let mut js = vec![0u8; BS as usize];
        put32be(&mut js, 0, 0xC03B_3998);
        put32be(&mut js, 4, 4); // superblock v2
        put32be(&mut js, 12, BS as u32);
        put32be(&mut js, 16, j_len as u32);
        put32be(&mut js, 20, 1); // first log block
        put32be(&mut js, 24, 1); // sequence
        js[48..64].copy_from_slice(&fs_uuid);
        put32be(&mut js, 64, 1); // nr_users
        dev.write_at(j_start * BS, &js)?;
        for (blk, data) in &extra_blocks {
            dev.write_at(blk * BS, data)?;
        }
    }
    dev.flush()?;
    progress(1.0);
    Ok(geo)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::dev::FileDev;

    #[test]
    fn sparse_groups() {
        let with: Vec<u64> = (0..60).filter(|&g| has_super(g)).collect();
        assert_eq!(with, vec![0, 1, 3, 5, 7, 9, 25, 27, 49]);
    }

    #[test]
    fn indirect_mapping() {
        assert_eq!(indirect_meta(12), 0);
        assert_eq!(indirect_meta(13), 1);
        assert_eq!(indirect_meta(12 + 1024), 1);
        assert_eq!(indirect_meta(12 + 1024 + 1), 3);
        assert_eq!(indirect_meta(4096), 1 + 1 + 3);
        let (ib, meta) = indirect_iblock(100, 4096, 5000);
        assert_eq!(meta.len(), 5);
        assert_eq!(u32::from_le_bytes(ib[0..4].try_into().unwrap()), 100);
        assert_eq!(u32::from_le_bytes(ib[48..52].try_into().unwrap()), 5000);
    }

    /// Independent consistency checks: bitmaps agree with the counters in the
    /// descriptors and the superblock, and metadata stays inside its group.
    fn check_counts(img: &[u8]) {
        let sb = &img[1024..2048];
        let r32 = |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as u64;
        let r16 = |b: &[u8], at: usize| u16::from_le_bytes(b[at..at + 2].try_into().unwrap()) as u64;
        assert_eq!(r16(sb, 56), 0xEF53);
        let (blocks, ipg) = (r32(sb, 4), r32(sb, 40));
        let groups = blocks.div_ceil(BPG);
        let mut free_b = 0;
        let mut free_i = 0;
        for g in 0..groups {
            let d = &img[(BS + g * 32) as usize..(BS + g * 32 + 32) as usize];
            let (bb, ib) = (r32(d, 0), r32(d, 4));
            assert!(bb >= g * BPG && bb < (g + 1) * BPG);
            let bmap = &img[(bb * BS) as usize..((bb + 1) * BS) as usize];
            let glen = if g + 1 == groups { blocks - g * BPG } else { BPG };
            let fb = (0..glen).filter(|&i| bmap[(i / 8) as usize] & (1 << (i % 8)) == 0).count() as u64;
            assert_eq!(fb, r16(d, 12), "free blocks in group {g}");
            let imap = &img[(ib * BS) as usize..((ib + 1) * BS) as usize];
            let fi = (0..ipg).filter(|&i| imap[(i / 8) as usize] & (1 << (i % 8)) == 0).count() as u64;
            assert_eq!(fi, r16(d, 14), "free inodes in group {g}");
            assert!((ipg..BPG).all(|i| imap[(i / 8) as usize] & (1 << (i % 8)) != 0), "inode bitmap padding");
            free_b += fb;
            free_i += fi;
        }
        assert_eq!(free_b, r32(sb, 12));
        assert_eq!(free_i, r32(sb, 16));
    }

    fn roundtrip(ver: Version, size: u64) {
        let p = std::env::temp_dir().join(format!("nx-ext-{ver:?}-{size}-{}.img", std::process::id()));
        let f = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&p).unwrap();
        f.set_len(size).unwrap();
        let geo = format(&mut FileDev(f), size, ver, "dados", &mut |_| {}).unwrap();
        assert_eq!(geo.journal_blocks > 0, ver != Version::Ext2);
        let img = std::fs::read(&p).unwrap();
        check_counts(&img);

        // Read it back with an independent ext2/3/4 implementation.
        let fs = ext4_view::Ext4::load(Box::new(img.clone())).expect("ext4-view opens it");
        let names: Vec<String> = fs
            .read_dir("/")
            .unwrap()
            .map(|e| e.unwrap().file_name().as_str().unwrap().to_string())
            .collect();
        assert!(names.contains(&"lost+found".to_string()), "{names:?}");
        assert!(fs.read_dir("/lost+found").unwrap().count() >= 2);
        assert_eq!(fs.label().to_str().unwrap(), "dados");
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn ext2_small() {
        roundtrip(Version::Ext2, 40 << 20);
    }

    #[test]
    fn ext3_multi_group() {
        // 600 MB: several groups, sparse backups, indirect-mapped journal.
        roundtrip(Version::Ext3, 600 << 20);
    }

    #[test]
    fn ext4_multi_group() {
        roundtrip(Version::Ext4, 1100 << 20);
    }

    #[test]
    fn tail_group_dropped() {
        // 32768 blocks + a sliver that can't hold its own metadata.
        let g = plan((BPG + 20) * BS, Version::Ext4).unwrap();
        assert_eq!(g.groups, 1);
        assert_eq!(g.blocks, BPG);
    }
}
