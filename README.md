<div align="center">

<img src="assets/app-icon-256.png" width="112" alt="NeXFiles" />

# NeXFiles

**Um explorador de arquivos rápido, leve e bonito para Windows 11.**
Escrito em Rust, com interface translúcida, abas, painel duplo, busca indexada e transferência de arquivos pela rede local.

[![Download](https://img.shields.io/github/v/release/Kievy/NeXFiles?label=download&style=for-the-badge&color=3b82f6)](https://github.com/Kievy/NeXFiles/releases/latest)
![Windows](https://img.shields.io/badge/Windows-10%20%7C%2011-0078D4?style=for-the-badge&logo=windows11&logoColor=white)
![Rust](https://img.shields.io/badge/Rust-egui-DEA584?style=for-the-badge&logo=rust&logoColor=white)
![Licença](https://img.shields.io/badge/licença-MIT-22c55e?style=for-the-badge)

<img src="docs/screenshots/grade.png" alt="NeXFiles: visualização em grade com pré-visualização" width="900" />

</div>

---

## ⬇️ Download

Na página de [**Releases**](https://github.com/Kievy/NeXFiles/releases/latest), escolha:

- **`NeXFiles-Setup-x.y.z.exe`**: instalador. Cria atalhos no menu Iniciar (e na Área de Trabalho, se quiser) e aparece em *Aplicativos instalados* para desinstalar. Não exige administrador: instala só para você ou para todos os usuários.
- **`NeXFiles.exe`**: versão portátil. Um único executável de ~8 MB, sem dependências. É só executar.

> [!NOTE]
> O executável não é assinado, então o Windows SmartScreen pode avisar na primeira execução. Clique em **Mais informações → Executar assim mesmo**.

## ✨ Recursos

| | |
| --- | --- |
| 🗂️ **Três visualizações** | Colunas (estilo Miller), lista com cabeçalho ordenável e grade com miniaturas. `Ctrl+1` `Ctrl+2` `Ctrl+3` |
| 👁️ **Pré-visualização** | Imagens, GIFs animados, vídeo e áudio com play/pausa, barra de tempo, volume e mudo, páginas de PDF, conteúdo de `.zip`/`.rar`/`.7z`, código com realce de sintaxe e metadados do arquivo. Use **Editar** para alterar textos e código no próprio painel, com linhas numeradas e `Ctrl+S` para salvar (até 192 KiB, UTF-8 ou UTF-16 LE com BOM). |
| 🗃️ **Abas** | `Ctrl+T` abre, `Ctrl+W` fecha, `Ctrl+Shift+T` reabre; arraste para reordenar. As abas voltam ao reabrir o app. |
| 🪟 **Painel duplo** | `Ctrl+D` mostra duas pastas lado a lado; arraste entre elas ou use `Shift+F5` (copiar) e `Shift+F6` (mover). |
| 🔎 **Busca indexada** | Índice próprio dos nomes de arquivo, criado em segundo plano. Resultados instantâneos em todo o disco. |
| 📡 **Transferência local** | No estilo do LocalSend e 100% offline: QR code para o celular, descoberta automática de outros PCs e nada é transferido sem você aceitar. |
| 💽 **Gerenciador de partições** | Mapa de todos os discos com espaço usado. **Redimensionar e mover** (inclusive quando o Windows deixa “Estender volume” desativado: a partição é movida até o espaço livre), **mesclar** duas partições ou somar espaço não alocado, **criar** em espaço livre ou a partir de uma partição existente, **excluir**, **formatar** em NTFS, exFAT, FAT32 (também acima de 32 GB), Ext4, Ext3 ou Ext2 e **converter** entre NTFS e FAT32 mantendo os arquivos. As partições do Windows e de inicialização ficam protegidas. Pelo botão direito nos discos da barra lateral: **renomear**, **formatar** e **ejetar** pendrives e discos USB com segurança. |
| 🖱️ **Seleção por arrasto** | Arraste em uma área vazia para selecionar vários itens; `Ctrl`/`Shift` somam à seleção. |
| 📌 **Fixados** | Fixe pastas na barra lateral pelo menu ou arrastando-as; arraste para reordenar. |
| 🕘 **Recentes** | Arquivos e pastas usados recentemente, com opção de remover um item ou limpar tudo. |
| 📊 **Visão geral** | Uso do disco por categoria e sugestões do que dá para liberar (Lixeira, temporários). |
| 🔄 **Conversão local** | Clique com o botão direito em um arquivo e escolha o formato no submenu **Converter para**. A conversão começa ao clicar no formato. A cópia fica na mesma pasta e o original é preservado. Imagens em WebP, AVIF, PNG, JPEG ou ICO. Ajuste **Qualidade WebP** para 100%, 95%, 90%, 85%, 80%, 75% ou 50% no submenu antes de clicar em WebP. O padrão de 100% usa compressão sem perdas. Vídeos em MP4, MKV, WebM, MOV, GIF ou MP3. **Qualidade WebM** oferece os mesmos sete níveis para vídeo VP9. Em 100% (padrão), o VP9 codifica os quadros convertidos sem perdas e pode gerar arquivos maiores. O áudio usa Opus. Áudio em MP3, WAV, OGG ou M4A. Na primeira conversão de áudio ou vídeo, o app oferece baixar o [FFmpeg 9.1](https://github.com/GyanD/codexffmpeg/releases/tag/9.1) (119 MB), com verificação SHA-256. |
| 📄 **Conversão de documentos** | PDF para DOCX e DOCX para PDF, sem exigir o Word. A disposição pode mudar e não há OCR. TXT, DOC, RTF e ODT podem ser exportados como texto para PDF ou DOCX. |
| 🖼️ **Miniaturas de imagens** | Disponíveis em lista, colunas e grade. Ative ou desative em **Configurações → Pré-visualização → Miniaturas**. |
| 📊 **Prévia de CSV** | Tabela com rolagem nos dois sentidos. Detecta vírgula, ponto e vírgula, tabulação e barra vertical. A prévia lê até 192 KiB e mostra até 1.500 registros. |
| 🪟 **Integração com o Windows** | Em **Configurações → Comportamento**, escolha separadamente abrir pastas com o NeXFiles e usar **Win + E**. Com a opção ligada e o NeXFiles aberto ou minimizado, o app trata Win + E diretamente, sem registrar digitação. Com o app fechado, o Windows trata o atalho pela associação, que também pode afetar o ícone do Explorador na barra de tarefas. **Testar** verifica o processo iniciado pelo Shell, sem simular as teclas. Desative as opções antes de mover ou apagar a versão portátil. |
| 🖼️ **Arte e modelos 3D** | Prévia e miniaturas de SVG, EPS, Illustrator (AI compatível com PDF ou PostScript), Photoshop (imagem composta do PSD) e modelos OBJ e STL (vista sombreada estática, sem texturas). |
| 🎨 **Personalização** | Tema escuro/claro/sistema, fundo Mica, Mica Alt ou desfoque, cor de destaque (as pastas acompanham), escala da interface, granulado, dither e degradê ajustáveis, fontes e densidade. Nas pastas fixadas, use **Alterar ícone → Escolher imagem** para importar uma imagem pelo seletor interno. |
| 🔄 **Atualização automática** | Verifica as releases deste repositório, baixa em segundo plano (conferindo o SHA-256) e instala ao reiniciar ou ao fechar o app. Funciona na versão instalada e na portátil; pode ser desligada em *Configurações → Sobre*. |
| 🪶 **Leve** | O índice de busca só é carregado quando você busca e sai da memória quando fica parado; ao minimizar, o app devolve a memória ao Windows. |
| 🗜️ **Arquivos compactados** | Duplo clique extrai `.zip`, `.7z`, `.rar`, `.tar.*` e `.cab` ali mesmo; também há **Extrair para…** (com seletor de pasta próprio) e **Compactar em .zip**. No painel de pré-visualização dá para navegar pelas pastas do arquivo, abrir um item ou extrair só os selecionados. |
| 📋 **Copiar e mover com progresso** | Cópia feita pelo próprio app: velocidade, tempo restante, cancelar e um diálogo próprio para nomes repetidos (substituir, ignorar, manter ambos). Mover no mesmo disco é instantâneo. |
| 🗑️ **Lixeira integrada** | Veja, restaure e exclua de vez os itens da Lixeira sem sair do app, com o local original e a data de exclusão. Um som breve confirma o esvaziamento da Lixeira. |
| ℹ️ **Propriedades** | Janela própria com tamanho (calculado em segundo plano), tamanho em disco, datas, atributos e renomear; também para discos e seleções múltiplas. `Alt+Enter` |
| ↔️ **Integração com o Windows** | Copiar/colar compatível com o Explorer, arrastar para outros apps, “Abrir com…”, terminal aqui e Lixeira com contador. |

## 📸 Capturas de tela

<table>
  <tr>
    <td><img src="docs/screenshots/colunas.png" alt="Colunas com pré-visualização de código" /></td>
    <td><img src="docs/screenshots/painel-duplo.png" alt="Painel duplo com seleção por arrasto" /></td>
  </tr>
  <tr>
    <td align="center"><sub>Colunas com pré-visualização de código</sub></td>
    <td align="center"><sub>Painel duplo e seleção por arrasto</sub></td>
  </tr>
  <tr>
    <td colspan="2"><img src="docs/screenshots/configuracoes.png" alt="Configurações de aparência" /></td>
  </tr>
  <tr>
    <td colspan="2" align="center"><sub>Configurações: tema, fundo translúcido e cor de destaque</sub></td>
  </tr>
</table>

## ⌨️ Atalhos

| Atalho | Ação |
| --- | --- |
| `Ctrl+1` / `Ctrl+2` / `Ctrl+3` | Colunas / lista / grade |
| `Ctrl+T` / `Ctrl+W` / `Ctrl+Shift+T` | Nova aba / fechar aba / reabrir aba |
| `Ctrl+Tab` | Próxima aba |
| `Ctrl+D` / `Tab` | Painel duplo / alternar painel |
| `Shift+F5` / `Shift+F6` | Copiar / mover para o outro painel |
| `Ctrl+F` | Buscar (Enter busca no índice) |
| `Ctrl+L` ou `F4` | Editar o caminho |
| `F2` | Renomear |
| `Alt+Enter` | Propriedades |
| `Ctrl+=` / `Ctrl+−` / `Ctrl+0` | Aumentar / diminuir / restaurar a escala |
| `Ctrl+Shift+N` | Nova pasta |
| `Ctrl+C` / `Ctrl+X` / `Ctrl+V` | Copiar / recortar / colar |
| `Del` / `Shift+Del` | Lixeira / excluir permanentemente |
| `Alt+←` / `Alt+→` / `Alt+↑` | Voltar / avançar / pasta acima |
| `F5` | Atualizar |
| `Ctrl+,` | Configurações |

## 📡 Transferência local

1. Clique no botão de transferência no rodapé da barra lateral.
2. **No celular:** leia o QR code. A página aberta no navegador permite enviar arquivos ao PC ou baixar os que você compartilhou.
3. **Entre PCs com o NeXFiles:** eles se encontram sozinhos na rede. Selecione arquivos e use **Enviar pela rede local…**.
4. Toda transferência precisa ser aceita no app. Os arquivos recebidos vão para **Downloads** (ou a pasta que você escolher).

Funciona sem internet. Usa as portas **53530/TCP** e **53531/UDP**; na primeira vez, o Windows pergunta se pode liberar o acesso à rede.

## 🛠️ Compilar

Requisitos: [Rust](https://rustup.rs/) (toolchain MSVC) e Windows 10/11. O fundo Mica/desfoque exige Windows 11.

```powershell
git clone https://github.com/Kievy/NeXFiles.git
cd NeXFiles
cargo build --release
```

O executável fica em `target\release\nexfiles.exe`, com o ícone embutido.
Para gerar o instalador, com o [Inno Setup 6](https://jrsoftware.org/isinfo.php) instalado:

```powershell
iscc installer\nexfiles.iss   # gera dist\NeXFiles-Setup-<versão>.exe
```
As configurações ficam em `%APPDATA%\NeXFiles\settings.json` e o índice de busca em `%LOCALAPPDATA%\NeXFiles\index.bin`.

<details>
<summary><b>Estrutura do código</b></summary>

| Arquivo | Papel |
| --- | --- |
| `src/app.rs` | Estado, navegação, ações, atalhos, barra superior, janelas modais |
| `src/views.rs` | Colunas, lista, grade, seleção por arrasto, barra de status, menus de contexto |
| `src/sidebar.rs` | Barra lateral |
| `src/preview.rs` | Painel de pré-visualização |
| `src/media.rs` / `src/pdf.rs` | Reprodução de vídeo/áudio (Media Foundation, decodificação na GPU), GIF animado (WIC) e páginas de PDF (`Windows.Data.Pdf`) |
| `src/host.rs` | Processo auxiliar para vídeo e PDF: a memória dos drivers e codecs é devolvida quando a prévia fecha |
| `src/overview.rs` | Página “Visão geral” |
| `src/settings_ui.rs` / `src/settings.rs` | Tela e modelo de configurações |
| `src/shell.rs` | Win32/Shell: operações de arquivo, área de transferência, DWM, unidades, recentes |
| `src/thumbs.rs` | Miniaturas assíncronas (Shell + WIC) |
| `src/fileops.rs` / `src/jobs.rs` | Copiar/mover com progresso e conflitos; tarefas em segundo plano |
| `src/archive.rs` | Listar, extrair e compactar (zip nativo; demais formatos via `tar.exe` do Windows) |
| `src/recycle.rs` | Lixeira: listar, restaurar, excluir |
| `src/props.rs` / `src/picker.rs` | Janela de propriedades e seletor de pasta |
| `src/fx.rs` | Granulado, dither e degradê |
| `src/update.rs` | Atualização automática (GitHub Releases via WinHTTP) |
| `src/tabs.rs` | Barra de abas e painel duplo |
| `src/index.rs` | Índice de busca (varredura paralela, cache em disco) |
| `src/lan.rs` | Transferência local: servidor HTTP, API, descoberta UDP, cliente PC↔PC |
| `src/lan_ui.rs` | Painel de transferência (QR code) e pedidos de aprovação |
| `src/disk/` / `src/disk_ui.rs` | Gerenciador de partições: leitura dos discos, formatadores FAT32 e ext2/3/4 próprios, mover dados entre posições, processo elevado (`--nx-disk`) que aplica as operações, e a janela |
| `assets/lan/index.html` | Página servida aos celulares/navegadores |
| `src/theme.rs` / `src/widgets.rs` | Paleta, tipografia, espaçamentos (grade de 8 pt) e widgets próprios |

</details>

<details>
<summary><b>Ícones</b></summary>

Ícones: [Keyline Icons](https://keylineicons.com/) (estilos *stroke* e *fill*), licença MIT (`assets/icons/LICENSE-keyline-icons.txt`). Os logotipos de linguagens em `assets/filetypes` vêm do pacote `reicon-file` (MIT).
Para regenerar a partir do repositório do Keyline:

```powershell
git clone https://github.com/keyline-icons/keyline-icons
python tools/keyline_icons.py keyline-icons
```

O ícone do app (`assets/app-icon.svg`) é convertido em `app.ico` por `tools/icongen`:

```powershell
cd tools/icongen; cargo run --release -- app ../../assets
```

</details>

## 📄 Licença

[MIT](LICENSE)
