//! Block devices: raw disks and volumes on Windows, image files in tests, and
//! windows into either. Everything that writes file systems or moves data goes
//! through `Dev`, so the same code runs against a pendrive or a test image.

use std::io;

pub trait Dev {
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> io::Result<()>;
    fn write_at(&mut self, off: u64, buf: &[u8]) -> io::Result<()>;
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Write `len` zero bytes at `off`, in large chunks.
pub fn zero(dev: &mut dyn Dev, off: u64, len: u64) -> io::Result<()> {
    const CHUNK: u64 = 1 << 20;
    let buf = vec![0u8; CHUNK.min(len) as usize];
    let mut done = 0;
    while done < len {
        let n = (len - done).min(CHUNK);
        dev.write_at(off + done, &buf[..n as usize])?;
        done += n;
    }
    Ok(())
}

/// A slice of a device: offsets are relative to `base` and bounded by `len`,
/// so a formatter can never write outside its partition.
pub struct Region<'a> {
    pub dev: &'a mut dyn Dev,
    pub base: u64,
    pub len: u64,
}

impl Region<'_> {
    fn check(&self, off: u64, n: usize) -> io::Result<u64> {
        match off.checked_add(n as u64) {
            Some(end) if end <= self.len => Ok(self.base + off),
            _ => Err(io::Error::new(io::ErrorKind::InvalidInput, format!("acesso fora da partição ({off} + {n} > {})", self.len))),
        }
    }
}

impl Dev for Region<'_> {
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> io::Result<()> {
        let at = self.check(off, buf.len())?;
        self.dev.read_at(at, buf)
    }
    fn write_at(&mut self, off: u64, buf: &[u8]) -> io::Result<()> {
        let at = self.check(off, buf.len())?;
        self.dev.write_at(at, buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.dev.flush()
    }
}

/// An image file (tests).
#[cfg(test)]
pub struct FileDev(pub std::fs::File);

#[cfg(test)]
impl Dev for FileDev {
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> io::Result<()> {
        use std::os::windows::fs::FileExt;
        let mut done = 0;
        while done < buf.len() {
            let n = self.0.seek_read(&mut buf[done..], off + done as u64)?;
            if n == 0 {
                // Past the end of a sparse image reads as zeros.
                buf[done..].fill(0);
                break;
            }
            done += n;
        }
        Ok(())
    }
    fn write_at(&mut self, off: u64, buf: &[u8]) -> io::Result<()> {
        use std::os::windows::fs::FileExt;
        let mut done = 0;
        while done < buf.len() {
            done += self.0.seek_write(&buf[done..], off + done as u64)?;
        }
        Ok(())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.sync_all()
    }
}

/// Heap buffer aligned for unbuffered device I/O.
pub struct ABuf {
    ptr: *mut u8,
    len: usize,
}

impl ABuf {
    const ALIGN: usize = 4096;
    pub fn new(len: usize) -> Self {
        let layout = std::alloc::Layout::from_size_align(len.max(1), Self::ALIGN).unwrap();
        let ptr = unsafe { std::alloc::alloc_zeroed(layout) };
        assert!(!ptr.is_null(), "sem memória");
        ABuf { ptr, len }
    }
}

impl std::ops::Deref for ABuf {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
}

impl std::ops::DerefMut for ABuf {
    fn deref_mut(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }
    }
}

impl Drop for ABuf {
    fn drop(&mut self) {
        let layout = std::alloc::Layout::from_size_align(self.len.max(1), Self::ALIGN).unwrap();
        unsafe { std::alloc::dealloc(self.ptr, layout) }
    }
}

unsafe impl Send for ABuf {}

/// A raw disk or volume handle. Devices only accept sector-aligned transfers
/// into aligned memory, so every call goes through an aligned bounce buffer
/// (with read-modify-write for partial sectors at the edges).
pub struct RawDev {
    pub h: windows::Win32::Foundation::HANDLE,
    pub sector: u64,
    bounce: ABuf,
}

const BOUNCE: usize = 4 << 20;

impl RawDev {
    /// Open `\\.\PhysicalDriveN` or `\\.\Volume{…}` for reading and writing.
    pub fn open(path: &str, sector: u32) -> io::Result<RawDev> {
        use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
        use windows::Win32::Storage::FileSystem::*;
        let w = crate::shell::wide(path);
        let h = unsafe {
            CreateFileW(
                windows::core::PCWSTR(w.as_ptr()),
                (GENERIC_READ | GENERIC_WRITE).0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_NO_BUFFERING | FILE_FLAG_WRITE_THROUGH,
                None,
            )
        }
        .map_err(io::Error::from)?;
        Ok(RawDev { h, sector: sector.max(512) as u64, bounce: ABuf::new(BOUNCE) })
    }

    fn io(&mut self, off: u64, len: usize, write: bool) -> io::Result<()> {
        use windows::Win32::Storage::FileSystem::{ReadFile, WriteFile};
        use windows::Win32::System::IO::OVERLAPPED;
        let mut ov = OVERLAPPED::default();
        ov.Anonymous.Anonymous.Offset = off as u32;
        ov.Anonymous.Anonymous.OffsetHigh = (off >> 32) as u32;
        let mut n = 0u32;
        let buf = &mut self.bounce[..len];
        unsafe {
            if write {
                WriteFile(self.h, Some(buf), Some(&mut n), Some(&mut ov))
            } else {
                ReadFile(self.h, Some(buf), Some(&mut n), Some(&mut ov))
            }
        }
        .map_err(io::Error::from)?;
        if n as usize != len {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, format!("transferência incompleta em {off}")));
        }
        Ok(())
    }

    /// Aligned span covering [off, off+len), capped to the bounce buffer.
    fn span(&self, off: u64, len: u64) -> (u64, usize) {
        let s = self.sector;
        let a = off / s * s;
        let end = (off + len).div_ceil(s) * s;
        let end = end.min(a + BOUNCE as u64);
        (a, (end - a) as usize)
    }
}

impl Dev for RawDev {
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> io::Result<()> {
        let mut done = 0usize;
        while done < buf.len() {
            let pos = off + done as u64;
            let (a, n) = self.span(pos, (buf.len() - done) as u64);
            self.io(a, n, false)?;
            let skip = (pos - a) as usize;
            let take = (n - skip).min(buf.len() - done);
            buf[done..done + take].copy_from_slice(&self.bounce[skip..skip + take]);
            done += take;
        }
        Ok(())
    }

    fn write_at(&mut self, off: u64, buf: &[u8]) -> io::Result<()> {
        let mut done = 0usize;
        while done < buf.len() {
            let pos = off + done as u64;
            let (a, n) = self.span(pos, (buf.len() - done) as u64);
            let skip = (pos - a) as usize;
            let take = (n - skip).min(buf.len() - done);
            if skip != 0 || take != n {
                // Partial sectors: keep the bytes around what we write.
                self.io(a, n, false)?;
            }
            self.bounce[skip..skip + take].copy_from_slice(&buf[done..done + take]);
            self.io(a, n, true)?;
            done += take;
        }
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        unsafe { windows::Win32::Storage::FileSystem::FlushFileBuffers(self.h) }.map_err(io::Error::from)
    }
}

impl Drop for RawDev {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.h);
        }
    }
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

    #[test]
    fn region_bounds() {
        let mut m = Mem(vec![0; 100]);
        let mut r = Region { dev: &mut m, base: 10, len: 20 };
        r.write_at(0, &[1, 2, 3]).unwrap();
        assert!(r.write_at(18, &[1, 2, 3]).is_err());
        assert!(r.read_at(u64::MAX, &mut [0]).is_err());
        assert_eq!(&m.0[10..13], &[1, 2, 3]);
    }
}
