//! Orthographic, two-sided shaded preview with a depth buffer.
use eframe::egui::ColorImage;
type Point = [f32; 3];
type Triangle = [Point; 3];
const LIMIT: usize = 1_500_000;

fn parse(data: &[u8], stl: bool) -> Option<Vec<Triangle>> {
    let mut faces = Vec::new();
    if stl && data.len() >= 84 {
        let n = u32::from_le_bytes(data[80..84].try_into().ok()?) as usize;
        if n > 0 && n <= LIMIT && 84 + 50 * n <= data.len() {
            for record in data[84..].chunks_exact(50).take(n) {
                let mut tri = [[0.; 3]; 3];
                for (v, bytes) in tri.iter_mut().flatten().zip(record[12..48].chunks_exact(4)) {
                    *v = f32::from_le_bytes(bytes.try_into().ok()?);
                }
                faces.push(tri);
            }
            return Some(faces);
        }
    }
    let mut vertices = Vec::new();
    for line in data.split(|b| *b == b'\n') {
        let line = line.split(|b| *b == b'#').next()?;
        let Ok(s) = std::str::from_utf8(line) else {
            continue;
        };
        let mut words = s.trim_start_matches('\u{feff}').split_ascii_whitespace();
        match (stl, words.next()) {
            (false, Some("v")) | (true, Some("vertex")) => {
                let mut point = [0.; 3];
                for v in &mut point {
                    *v = words.next()?.parse().ok()?;
                }
                vertices.push(point);
                if vertices.len() > LIMIT * 2 {
                    return None;
                }
                if stl && vertices.len() == 3 {
                    faces.push([vertices[0], vertices[1], vertices[2]]);
                    vertices.clear();
                }
            }
            (false, Some("f")) => {
                let vertex = |word: &str| {
                    let i = word.split('/').next()?.parse::<isize>().ok()?;
                    let index = if i < 0 {
                        vertices.len().checked_add_signed(i)?
                    } else {
                        (i as usize).checked_sub(1)?
                    };
                    vertices.get(index).copied()
                };
                let first = vertex(words.next()?)?;
                let mut prev = vertex(words.next()?)?;
                for token in words {
                    let next = vertex(token)?;
                    faces.push([first, prev, next]);
                    if faces.len() > LIMIT {
                        return None;
                    }
                    prev = next;
                }
            }
            _ => {}
        }
        if faces.len() > LIMIT {
            return None;
        }
    }
    (!faces.is_empty()).then_some(faces)
}

fn sub(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn cross(a: Point, b: Point) -> Point {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

pub fn render(data: &[u8], stl: bool, px: usize) -> Option<ColorImage> {
    let mut faces = parse(data, stl)?;
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for p in faces.iter_mut().flatten() {
        if !p.iter().all(|v| v.is_finite() && v.abs() < 1e16) {
            return None;
        }
        let [x, y, z] = *p;
        // STL is typically Z-up, OBJ Y-up.
        let (y, z) = if stl { (z, -y) } else { (y, z) };
        let d = 0.574 * x + 0.819 * z;
        *p = [
            0.819 * x - 0.574 * z,
            0.423 * d - 0.906 * y,
            0.906 * d + 0.423 * y,
        ];
        for i in 0..3 {
            lo[i] = lo[i].min(p[i]);
            hi[i] = hi[i].max(p[i]);
        }
    }
    let size = sub(hi, lo);
    let scale = 0.92 * px as f32 / size[0].max(size[1]);
    if !scale.is_finite() || scale > 1e20 {
        return None;
    }
    let mut rgba = vec![0u8; px * px * 4];
    let mut depth = vec![f32::NEG_INFINITY; px * px];
    let mut budget = 160_000_000usize;
    let mut drawn = false;
    for tri in faces {
        let [a, b, c] = tri.map(|v| {
            let [x, y, z] = sub(v, lo);
            [
                (x - size[0] * 0.5) * scale + px as f32 * 0.5,
                (y - size[1] * 0.5) * scale + px as f32 * 0.5,
                z * scale,
            ]
        });
        let (u, v) = (sub(b, a), sub(c, a));
        let [nx, ny, nz] = cross(u, v);
        if nz.abs() < 1e-7 {
            continue;
        }
        let light = ((0.36 * nx + 0.58 * ny + 0.73 * nz) * nz.signum()
            / (nx * nx + ny * ny + nz * nz).sqrt())
        .clamp(0., 1.);
        let color = [
            (75. + 151. * light) as u8,
            (108. + 130. * light) as u8,
            (152. + 100. * light) as u8,
            255,
        ];
        let range = |i: usize| {
            (a[i].min(b[i]).min(c[i]) as usize)..(a[i].max(b[i]).max(c[i]).ceil() as usize).min(px)
        };
        let (xs, ys) = (range(0), range(1));
        budget = budget.checked_sub(xs.len() * ys.len())?;
        for y in ys {
            for x in xs.clone() {
                let (dx, dy) = (x as f32 + 0.5 - a[0], y as f32 + 0.5 - a[1]);
                let s = (dx * v[1] - dy * v[0]) / nz;
                let t = (dy * u[0] - dx * u[1]) / nz;
                if s < 0. || t < 0. || s + t > 1.000001 {
                    continue;
                }
                let z = a[2] + s * u[2] + t * v[2];
                let i = y * px + x;
                if z > depth[i] {
                    depth[i] = z;
                    rgba[4 * i..4 * i + 4].copy_from_slice(&color);
                    drawn = true;
                }
            }
        }
    }
    drawn.then(|| ColorImage::from_rgba_unmultiplied([px, px], &rgba))
}

#[test]
fn geometry() {
    let obj = b"v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nf -4/1 -3/2 -2/3 -1/4";
    assert_eq!(parse(obj, false).unwrap().len(), 2);
    let ascii=b"solid x\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid";
    let mut binary = vec![0; 134];
    binary[80] = 1;
    binary[108..112].copy_from_slice(&1f32.to_le_bytes());
    binary[124..128].copy_from_slice(&1f32.to_le_bytes());
    for (data, stl) in [
        (obj.as_slice(), false),
        (ascii.as_slice(), true),
        (&binary[..], true),
    ] {
        let img = render(data, stl, 128).unwrap();
        assert!(img.pixels().iter().filter(|p| p.a() > 0).count() > 1000);
    }
    assert!(render(b"v 0 0 0\nf 1 2 3", false, 32).is_none());
}
