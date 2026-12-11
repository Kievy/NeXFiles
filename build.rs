//! Generates `Icon` / `Glyph` enums from the SVGs in `assets/` (so a typo in an
//! icon name is a compile error) and embeds the app icon into the .exe.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

fn pascal(stem: &str) -> String {
    stem.split('-')
        .map(|p| {
            let mut c = p.chars();
            c.next().map(|f| f.to_ascii_uppercase().to_string() + c.as_str()).unwrap_or_default()
        })
        .collect()
}

fn svgs(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("reading {}: {e}", dir.display()))
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "svg"))
        .collect();
    files.sort();
    files
}

fn gen_enum(code: &mut String, name: &str, dir: &Path) {
    let files = svgs(dir);
    writeln!(code, "#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]").unwrap();
    writeln!(code, "#[allow(dead_code)]\npub enum {name} {{").unwrap();
    for f in &files {
        writeln!(code, "    {},", pascal(&f.file_stem().unwrap().to_string_lossy())).unwrap();
    }
    writeln!(code, "}}\n\n#[allow(dead_code)]\nimpl {name} {{\n    pub fn svg(self) -> &'static [u8] {{\n        match self {{").unwrap();
    for f in &files {
        let v = pascal(&f.file_stem().unwrap().to_string_lossy());
        writeln!(code, "            {name}::{v} => include_bytes!(r\"{}\"),", f.display()).unwrap();
    }
    writeln!(code, "        }}\n    }}\n").unwrap();
    // Every variant, and the kebab-case file name (stable for settings).
    writeln!(code, "    pub const ALL: &'static [{name}] = &[").unwrap();
    for f in &files {
        writeln!(code, "        {name}::{},", pascal(&f.file_stem().unwrap().to_string_lossy())).unwrap();
    }
    writeln!(code, "    ];\n\n    pub fn name(self) -> &'static str {{\n        match self {{").unwrap();
    for f in &files {
        let stem = f.file_stem().unwrap().to_string_lossy();
        writeln!(code, "            {name}::{} => \"{stem}\",", pascal(&stem)).unwrap();
    }
    writeln!(code, "        }}\n    }}\n\n    pub fn from_name(s: &str) -> Option<{name}> {{\n        Self::ALL.iter().copied().find(|i| i.name() == s)\n    }}\n}}\n").unwrap();
}

fn main() {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());

    let mut code = String::new();
    gen_enum(&mut code, "Icon", &root.join("assets/icons"));
    gen_enum(&mut code, "Glyph", &root.join("assets/filetypes"));
    std::fs::write(out.join("icons_gen.rs"), code).unwrap();

    println!("cargo:rerun-if-changed=assets");
    println!("cargo:rerun-if-changed=build.rs");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon(root.join("assets/app.ico").to_str().unwrap());
        res.set("ProductName", "NeXFiles");
        res.set("FileDescription", "NeXFiles File Explorer");
        res.set("LegalCopyright", "MIT License");
        if let Err(e) = res.compile() {
            println!("cargo:warning=could not embed the app icon: {e}");
        }
    }
}
