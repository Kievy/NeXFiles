//! Stream Photoshop's flattened composite, skipping resources and layer pixels.
use eframe::egui::ColorImage;
use std::io::{Read, Seek};
fn take<const N: usize>(r: &mut impl Read) -> Option<[u8; N]> {
    let mut b = [0; N];
    r.read_exact(&mut b).ok()?;
    Some(b)
}
fn unpack(mut src: &[u8], mut dst: &mut [u8]) -> Option<()> {
    while !dst.is_empty() {
        let (&n, rest) = src.split_first()?;
        src = rest;
        match n {
            128 => continue,
            0..=127 => {
                let (chunk, rest) = src.split_at_checked(n as usize + 1)?;
                let (out, tail) = dst.split_at_mut_checked(chunk.len())?;
                out.copy_from_slice(chunk);
                dst = tail;
                src = rest;
            }
            _ => {
                let (&v, rest) = src.split_first()?;
                let (out, tail) = dst.split_at_mut_checked(257 - n as usize)?;
                out.fill(v);
                dst = tail;
                src = rest;
            }
        }
    }
    Some(())
}
pub fn read(mut r: impl Read + Seek, px: usize) -> Option<ColorImage> {
    let header = take::<26>(&mut r)?;
    if &header[..6] != b"8BPS\0\x01" {
        return None;
    }
    let word = |i: usize| u16::from_be_bytes([header[i], header[i + 1]]) as usize;
    let (channels, h, w, depth, mode) = (
        word(12),
        word(14) * 65536 + word(16),
        word(18) * 65536 + word(20),
        word(22),
        word(24),
    );
    let base = match mode {
        1 => 1,
        3 => 3,
        4 => 4,
        _ => return None,
    };
    if !(base..=56).contains(&channels)
        || !matches!(depth, 8 | 16)
        || w.min(h) == 0
        || w.max(h) > 30000
    {
        return None;
    }
    let mut merged_alpha = false;
    for section in 0..3 {
        let len = u32::from_be_bytes(take(&mut r)?) as u64;
        let end = r.stream_position().ok()? + len;
        if section == 2 && len >= 6 && u32::from_be_bytes(take(&mut r)?) >= 2 {
            merged_alpha = i16::from_be_bytes(take(&mut r)?) < 0;
        }
        r.seek(std::io::SeekFrom::Start(end)).ok()?;
    }
    let compression = u16::from_be_bytes(take(&mut r)?);
    let lengths = if compression == 1 {
        (0..h * channels)
            .map(|_| Some(u16::from_be_bytes(take(&mut r)?) as usize))
            .collect::<Option<Vec<_>>>()?
    } else {
        Vec::new()
    };
    let mut stream: Box<dyn Read> = match compression {
        0 | 1 => Box::new(r),
        2 | 3 => Box::new(flate2::read::ZlibDecoder::new(r)),
        _ => return None,
    };
    let side = w.max(h);
    let scale = px.min(side);
    let (dw, dh) = ((w * scale / side).max(1), (h * scale / side).max(1));
    let mut rgba = vec![255u8; dw * dh * 4];
    let mut row = vec![0; w * depth / 8];
    let mut packed = Vec::new();
    let alpha = channels > base && (merged_alpha || mode == 3 && channels == 4);
    for c in 0..base + usize::from(alpha) {
        let mut dy = 0;
        for y in 0..h {
            let sample = dy < dh && dy * h / dh == y;
            if compression == 1 {
                packed.resize(lengths[c * h + y], 0);
                stream.read_exact(&mut packed).ok()?;
                if sample {
                    unpack(&packed, &mut row)?;
                }
            } else {
                stream.read_exact(&mut row).ok()?;
            }
            if !sample {
                continue;
            }
            if compression == 3 {
                if depth == 8 {
                    for i in 1..w {
                        row[i] = row[i].wrapping_add(row[i - 1]);
                    }
                } else {
                    let mut v = 0u16;
                    for bytes in row.chunks_exact_mut(2) {
                        v = v.wrapping_add(u16::from_be_bytes([bytes[0], bytes[1]]));
                        bytes.copy_from_slice(&v.to_be_bytes());
                    }
                }
            }
            for dx in 0..dw {
                let v = row[(dx * w / dw) * (depth / 8)];
                let p = &mut rgba[(dy * dw + dx) * 4..][..4];
                match (mode, c) {
                    (_, n) if n == base => p[3] = v,
                    (1, _) => p[..3].fill(v),
                    (4, 3) => {
                        for a in &mut p[..3] {
                            *a = (*a as u16 * v as u16 / 255) as u8
                        }
                    }
                    _ => p[c] = v,
                }
            }
            dy += 1;
        }
    }
    if alpha && merged_alpha {
        // Photoshop saves the composite against a white matte.
        for p in rgba.chunks_exact_mut(4) {
            let a = p[3] as u16;
            if a > 0 && a < 255 {
                for v in &mut p[..3] {
                    *v = ((*v as u16).saturating_sub(255 - a) * 255 / a) as u8;
                }
            }
        }
    }
    Some(ColorImage::from_rgba_unmultiplied([dw, dh], &rgba))
}

#[test]
fn composite() {
    let mut b = vec![0; 38];
    b[..6].copy_from_slice(b"8BPS\0\x01");
    b[13] = 3;
    b[17] = 1;
    b[21] = 2;
    b[23] = 8;
    b[25] = 3;
    for data in [
        &[0u8, 0, 255, 255, 0, 0, 0, 0][..],
        &[0, 1, 0, 2, 0, 2, 0, 2, 255, 255, 255, 0, 255, 0],
    ] {
        let img = read(std::io::Cursor::new([b.as_slice(), data].concat()), 64).unwrap();
        assert_eq!(img.resolution(), [2, 1]);
        assert!(
            img.pixels()
                .iter()
                .all(|p| p.to_array() == [255, 0, 0, 255])
        );
    }
    assert!(unpack(&[255, 0], &mut [0]).is_none());
}
