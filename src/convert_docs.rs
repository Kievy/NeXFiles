use super::{check, error};
use crate::{fsmodel::Kind, jobs::Job};
use std::{
    fs,
    io::{Cursor, Write},
    path::Path,
};

pub fn run(src: &Path, dest: &Path, kind: Kind, target: &str, job: &Job) -> Result<(), String> {
    let data = fs::read(src).map_err(error)?;
    check(job)?;
    let ext = src
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    let out = if kind == Kind::Pdf {
        pdf_docx::convert_pdf_bytes_to_docx(&data).map_err(|e| format!("Falha ao ler PDF: {e}"))?
    } else {
        let docx = if kind == Kind::Text {
            let text = if let Some(bytes) = data.strip_prefix(&[255, 254]) {
                if bytes.len() % 2 != 0 {
                    return Err("Texto UTF-16 incompleto.".into());
                }
                String::from_utf16(
                    &bytes
                        .chunks_exact(2)
                        .map(|b| u16::from_le_bytes([b[0], b[1]]))
                        .collect::<Vec<_>>(),
                )
                .map_err(|e| e.to_string())?
            } else {
                std::str::from_utf8(data.strip_prefix(&[239, 187, 191]).unwrap_or(&data))
                    .map_err(|_| "Use texto UTF-8 ou UTF-16 LE com BOM.")?
                    .to_owned()
            };
            text_docx(&text).map_err(error)?
        } else if ext == "docx" {
            data
        } else {
            let text = match ext.as_str() {
                "rtf" => rtf_parser_tt::RtfDocument::from_bytes(&data)
                    .map_err(|_| "Documento RTF inválido.")?
                    .get_text(),
                "odt" => odt_text(&data)?,
                "doc" => {
                    let document = docboss_doc::read(&data)
                        .map_err(|_| "Não foi possível ler o arquivo DOC.")?;
                    docboss_output::to_text(&document, &Default::default())
                }
                _ => return Err("Formato de documento incompatível.".into()),
            };
            if text.trim().is_empty() {
                return Err("O documento não contém texto legível.".into());
            }
            text_docx(&text).map_err(error)?
        };
        check(job)?;
        if target == "pdf" {
            docxide_pdf::convert(&docx, &docxide_pdf::ConvertOptions::new())
                .map_err(|e| format!("Falha ao gerar PDF: {e}"))?
                .pdf
        } else {
            docx
        }
    };
    check(job)?;
    fs::write(dest, out).map_err(error)
}

fn text_docx(text: &str) -> std::io::Result<Vec<u8>> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    zip.start_file("[Content_Types].xml", opts)?;
    zip.write_all(br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#)?;
    zip.start_file("_rels/.rels", opts)?;
    zip.write_all(br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#)?;
    zip.start_file("word/document.xml", opts)?;
    zip.write_all(br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>"#)?;
    for line in text.lines() {
        zip.write_all(br#"<w:p><w:r><w:t xml:space="preserve">"#)?;
        let escaped = line
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('\t', r#"</w:t><w:tab/><w:t xml:space="preserve">"#);
        if escaped.chars().any(|ch| ch < ' ') {
            return Err(std::io::Error::other("Caractere inválido no texto."));
        }
        zip.write_all(escaped.as_bytes())?;
        zip.write_all(b"</w:t></w:r></w:p>")?;
    }
    zip.write_all(b"<w:sectPr/></w:body></w:document>")?;
    Ok(zip.finish()?.into_inner())
}

fn odt_text(data: &[u8]) -> Result<String, String> {
    let mut zip = zip::ZipArchive::new(Cursor::new(data)).map_err(|_| "ODT inválido.")?;
    let entry = zip
        .by_name("content.xml")
        .map_err(|_| "ODT sem conteúdo.")?;
    if entry.size() > 64 << 20 {
        return Err("Conteúdo ODT muito grande.".into());
    }
    let xml = std::io::read_to_string(entry).map_err(error)?;
    let doc = roxmltree::Document::parse(&xml).map_err(|_| "XML do ODT inválido.")?;
    let mut out = String::new();
    for p in doc
        .descendants()
        .filter(|n| n.is_element() && matches!(n.tag_name().name(), "p" | "h"))
    {
        for n in p.descendants() {
            if n.is_text() {
                out.push_str(n.text().unwrap_or(""));
                continue;
            }
            match n.tag_name().name() {
                "tab" => out.push('\t'),
                "s" => out.push(' '),
                "line-break" => out.push('\n'),
                _ => {}
            }
        }
        out.push('\n');
    }
    Ok(out)
}
