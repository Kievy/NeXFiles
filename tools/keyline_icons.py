"""Copy the app's icons from a Keyline Icons checkout (MIT).

    git clone https://github.com/keyline-icons/keyline-icons
    python tools/keyline_icons.py keyline-icons

File names in assets/ stay the same (settings store pinned-folder icons by
name); only the drawings change. "fill:" picks the solid style. Language
logos in assets/filetypes not listed here are kept as they are.
"""
import os
import sys

UI = {
    'airdrop': 'broadcast', 'angle-down': 'chevron-down', 'angle-left': 'chevron-left', 'angle-right': 'chevron-right',
    'angle-up': 'chevron-up', 'arrow-left': 'arrow-left', 'arrow-right': 'arrow-right', 'arrow-up': 'arrow-up',
    'arrow-up-right-square': 'square-arrow-out-up-right', 'box': 'box', 'brush': 'brush', 'chart-square': 'chart-pie',
    'check-filled': 'fill:circle-check', 'check': 'check', 'chevron-down': 'chevron-down', 'chevron-right': 'chevron-right',
    'clipboard': 'clipboard-paste', 'clock': 'clock', 'cloud': 'cloud', 'code': 'code', 'colorfilter': 'swatch-book',
    'command': 'command', 'computer': 'laptop', 'copy': 'copy', 'copy3': 'copy', 'database': 'database',
    'desktop': 'monitor', 'devices': 'monitor-smartphone', 'document-code': 'file-code', 'document-text': 'file-text',
    'document': 'file', 'download': 'download', 'edit2': 'pen', 'eject': 'eject', 'rename': 'text-cursor-input', 'export': 'share', 'eye-off': 'eye-off', 'eye': 'eye',
    'file-pdf': 'file-pdf', 'file-plus': 'file-plus', 'file-zip': 'file-zip', 'file': 'file', 'flash-drive': 'usb-drive',
    'flash': 'zap', 'folder-add': 'folder-plus', 'folder-filled': 'fill:folder', 'folder-open-filled': 'fill:folder-open',
    'folder-open': 'folder-open', 'folder': 'folder', 'gallery': 'image', 'grid': 'grid-2x2', 'grid5': 'columns-3',
    'hard-drive-filled': 'fill:hard-drive', 'hard-drive': 'hard-drive', 'home-filled': 'fill:home', 'home': 'home',
    'image': 'image', 'import': 'inbox-arrow-down', 'info-circle': 'info', 'keyboard': 'keyboard', 'layers': 'layers',
    'link': 'link', 'list3': 'list', 'magicpen': 'wand-sparkles', 'maximize': 'maximize', 'minus': 'minus',
    'mobile': 'smartphone', 'monitor': 'monitor', 'moon': 'moon', 'more-h': 'more-horizontal', 'music-note': 'music-note',
    'music': 'eighth-note', 'palette': 'palette', 'part-convert': 'arrow-left-right', 'part-merge': 'merge',
    'part-resize': 'move-horizontal', 'pause': 'pause', 'pin': 'pin', 'play': 'play', 'plus': 'plus', 'qr': 'qr-code',
    'refresh': 'refresh-cw', 'row-horizontal': 'columns-2', 'scissors': 'scissors', 'search-normal': 'search',
    'send': 'send', 'server': 'server', 'setting': 'cog', 'setting2': 'settings', 'sidebar-left': 'panel-left',
    'sidebar-right': 'panel-right', 'sliders': 'sliders-horizontal', 'sort': 'arrow-up-down', 'star-filled': 'fill:star',
    'star': 'star', 'sun': 'sun', 'terminal-square': 'square-terminal', 'text': 'type', 'tick-circle': 'circle-check',
    'toggle-on': 'toggle-on', 'trash2': 'bin', 'video': 'video', 'volume-high': 'volume', 'volume-low': 'volume-low',
    'volume-mute': 'volume-x', 'wifi': 'wifi', 'window': 'app-window', 'x': 'x',
}

FILETYPES = {
    'audio': 'volume', 'binary': 'binary', 'book': 'book', 'calc': 'calculator', 'code': 'code-xml', 'config': 'file-cog',
    'database': 'database', 'diff': 'git-compare', 'file-pdf': 'file-pdf', 'file-text': 'file-text', 'font': 'type',
    'image': 'image', 'key': 'key', 'lock': 'lock', 'music': 'music-note', 'package': 'package', 'terminal': 'terminal',
    'video': 'video', 'zip': 'file-zip', 'word': 'file-text', 'excel': 'file-spreadsheet',
    'powerpoint': 'file-chart-column', 'markdown': 'file-type',
}


def load(repo, spec):
    style, name = ('fill', spec[5:]) if spec.startswith('fill:') else ('stroke', spec)
    with open(os.path.join(repo, 'icons', style, name + '.svg'), encoding='utf-8') as f:
        # Icons are rasterized white and tinted when painted.
        return f.read().replace('currentColor', '#FFFFFF')


def main():
    repo = sys.argv[1]
    root = os.path.join(os.path.dirname(__file__), '..', 'assets')
    for folder, table in (('icons', UI), ('filetypes', FILETYPES)):
        for ours, spec in table.items():
            with open(os.path.join(root, folder, ours + '.svg'), 'w', encoding='utf-8', newline='\n') as f:
                f.write(load(repo, spec))
    print(f'{len(UI)} + {len(FILETYPES)} ícones copiados')


if __name__ == '__main__':
    main()
