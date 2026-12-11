"""Extract the Reicon SVGs used by NeXFiles into assets/.

Reicon (https://reicon.dev, MIT) ships its icons as JS modules holding SVG
markup. This script pulls the icons listed below out of the npm packages and
writes them as standalone white SVGs, which the app tints at runtime.

Usage:
    python tools/extract_icons.py <reicon package dir> <reicon-file package dir>

Get the packages with e.g. `npm pack reicon reicon-file` and untar them.
"""

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT_UI = ROOT / "assets" / "icons"
OUT_FT = ROOT / "assets" / "filetypes"

# (kebab name, weight) -> written as <kebab>.svg, or <kebab>-filled.svg for Filled.
UI_ICONS = [
    # navigation / chrome
    "arrow-left", "arrow-right", "arrow-up", "angle-left", "angle-right", "angle-down",
    "angle-up", "chevron-right", "chevron-down", "sidebar-left", "sidebar-right",
    "minus", "x", "maximize", "copy", "refresh", "search-normal", "setting2", "more-h",
    "sort", "check", "plus",
    # view modes
    "list3", "grid", "grid5", "copy3",
    # places
    "home", "clock", "chart-square", "desktop", "monitor", "document-text", "download",
    "gallery", "music", "video", "folder", "folder-open", "folder-add", "hard-drive",
    "flash-drive", "cloud", "server", "trash2", "star", "computer",
    # actions
    "file-plus", "scissors", "clipboard", "edit2", "link", "eye", "eye-off", "info-circle",
    "terminal-square", "export", "arrow-up-right-square", "magicpen",
    # file kinds
    "file", "document", "document-code", "code", "image", "music-note", "file-zip",
    "file-pdf", "database", "setting", "window", "box", "text", "layers", "keyboard",
    # settings sections
    "sun", "moon", "palette", "brush", "colorfilter", "sliders", "toggle-on", "command",
    # tabs, dual pane, search index
    "row-horizontal", "flash",
    # pinning, LAN transfer
    "pin", "airdrop", "send", "import", "mobile", "devices", "qr", "wifi", "tick-circle",
]
FILLED = ["folder", "star", "home", "hard-drive", "folder-open", "check"]

FILETYPES = [
    "Rust", "Js", "Ts", "Tsx", "Jsx", "Python", "Java", "C", "Cpp", "Csharp", "Go",
    "Html5", "Css3", "Sass", "Json", "Yaml", "Toml", "Markdown", "Php", "Ruby", "Swift",
    "Kotlin", "Dart", "Lua", "Sql", "Powershell", "Terminal", "Git", "Docker", "Vue",
    "Svelte", "React", "Image", "Video", "Audio", "Music", "Zip", "FilePdf", "FileText",
    "Font", "Excel", "Word", "Powerpoint", "Windows", "Lock", "Config", "Database",
    "Binary", "Svg", "Psd", "Ai", "Figma", "Npm", "Node", "Package", "Diff", "Dotenv",
    "Key", "Code", "Haskell", "Scala", "Zig", "Elixir", "Perl", "R", "Julia", "Gradle",
    "Cmake", "Nix", "Graphql", "Vim", "Tex", "Jupyter", "Wasm", "Godot", "Unity3d",
    "Blender", "Sqlite", "Calc", "Book", "Android", "Apple", "Nginx", "Terraform",
    "Kubernetes", "Prisma", "Deno", "Vite",
]

UI_RE = {
    "O": re.compile(r"\bO:\s*`(.*?)`", re.S),
    "F": re.compile(r"\bF:\s*`(.*?)`", re.S),
}
FT_RE = re.compile(r"createIcon\('[^']+',\s*`(.*?)`\)", re.S)


def pascal(kebab: str) -> str:
    return "".join(part[:1].upper() + part[1:] for part in kebab.split("-"))


def svg(body: str, view: int) -> str:
    body = body.replace("currentColor", "#FFFFFF").strip()
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{view}" height="{view}" '
        f'viewBox="0 0 {view} {view}" fill="none">{body}</svg>\n'
    )


def main() -> None:
    ui_pkg, ft_pkg = Path(sys.argv[1]), Path(sys.argv[2])
    OUT_UI.mkdir(parents=True, exist_ok=True)
    OUT_FT.mkdir(parents=True, exist_ok=True)

    missing = []
    for name in UI_ICONS + [f"{n}@F" for n in FILLED]:
        kebab, weight = (name.split("@") + ["O"])[:2]
        src = ui_pkg / "icons" / f"{pascal(kebab)}.js"
        if not src.exists():
            missing.append(kebab)
            continue
        m = UI_RE[weight].search(src.read_text(encoding="utf-8"))
        if not m:
            missing.append(name)
            continue
        out = f"{kebab}-filled.svg" if weight == "F" else f"{kebab}.svg"
        (OUT_UI / out).write_text(svg(m.group(1), 24), encoding="utf-8")

    for name in dict.fromkeys(FILETYPES):
        src = ft_pkg / "icons" / f"{name}.js"
        if not src.exists():
            missing.append(name)
            continue
        m = FT_RE.search(src.read_text(encoding="utf-8"))
        if not m:
            missing.append(name)
            continue
        kebab = re.sub(r"(?<!^)(?=[A-Z])", "-", name).lower()
        (OUT_FT / f"{kebab}.svg").write_text(svg(m.group(1), 1024), encoding="utf-8")

    print(f"ui icons: {len(list(OUT_UI.glob('*.svg')))}, filetypes: {len(list(OUT_FT.glob('*.svg')))}")
    if missing:
        print("missing:", ", ".join(missing))


if __name__ == "__main__":
    main()
