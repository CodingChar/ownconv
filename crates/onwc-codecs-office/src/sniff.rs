//! Detección de contenedores ZIP y OLE2 por su contenido interno.
use onwc_core::Format;
use std::io::{Read, Seek};

/// Formato de un archivo ZIP de Office/ODF, según las entradas que contiene.
pub fn zip_format<R: Read + Seek>(r: R) -> Option<Format> {
    let mut z = zip::ZipArchive::new(r).ok()?;
    if z.by_name("word/document.xml").is_ok() {
        return Some(Format::Docx);
    }
    if z.by_name("xl/workbook.xml").is_ok() {
        return Some(Format::Xlsx);
    }
    if z.by_name("ppt/presentation.xml").is_ok() {
        return Some(Format::Pptx);
    }
    let mut mime = String::new();
    z.by_name("mimetype")
        .ok()?
        .take(100)
        .read_to_string(&mut mime)
        .ok()?;
    match mime.trim() {
        "application/vnd.oasis.opendocument.text" => Some(Format::Odt),
        "application/vnd.oasis.opendocument.spreadsheet" => Some(Format::Ods),
        "application/vnd.oasis.opendocument.presentation" => Some(Format::Odp),
        _ => None,
    }
}

/// Formato de un contenedor OLE2 antiguo (DOC, XLS, PPT) según sus flujos.
pub fn ole_format<R: Read + Seek>(r: R) -> Option<Format> {
    let cf = cfb::CompoundFile::open(r).ok()?;
    let has = |n: &str| cf.exists(n);
    if has("/WordDocument") {
        Some(Format::Doc)
    } else if has("/Workbook") || has("/Book") {
        Some(Format::Xls)
    } else if has("/PowerPoint Document") {
        Some(Format::Ppt)
    } else {
        None
    }
}
