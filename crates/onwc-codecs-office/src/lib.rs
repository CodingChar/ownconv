//! Documentos de oficina para OwnConv: DOCX, ODT y RTF sobre un modelo
//! común, y hojas de cálculo XLSX, XLS y ODS.
pub mod docx_read;
pub mod docx_write;
pub mod legacy;
pub mod model;
pub mod odt_read;
pub mod odt_write;
pub mod read_text;
pub mod render;
pub mod rtf;
pub mod sheets;
pub mod slides;
pub mod slides_write;
pub mod sniff;
pub use sheets::table_to_xlsx;
pub(crate) mod xml;
mod zipio;

use model::Document;
use onwc_core::{Converter, Error, Format, Loss, Options, Registry, Result};
use std::io::{BufRead, Read, Write};

fn read_bytes(input: &mut dyn BufRead) -> Result<Vec<u8>> {
    let mut v = Vec::new();
    input.read_to_end(&mut v)?;
    Ok(v)
}

fn read_string(input: &mut dyn BufRead) -> Result<String> {
    let v = read_bytes(input)?;
    String::from_utf8(v).map_err(|_| Error::Invalid("el texto no es UTF-8 válido".into()))
}

/// Lee un documento de cualquiera de los formatos de texto con estructura.
pub fn read_document(f: Format, input: &mut dyn BufRead) -> Result<Document> {
    Ok(match f {
        Format::Txt => read_text::from_txt(&read_string(input)?),
        Format::Markdown => read_text::from_markdown(&read_string(input)?),
        Format::Html => read_text::from_html(&read_string(input)?),
        Format::Rtf => rtf::read(&read_bytes(input)?),
        Format::Docx => docx_read::read(read_bytes(input)?)?,
        Format::Odt => odt_read::read(read_bytes(input)?)?,
        Format::Doc => legacy::read_doc(read_bytes(input)?)?,
        Format::Ppt => legacy::read_ppt(read_bytes(input)?)?,
        Format::Pptx => slides::read_pptx(read_bytes(input)?)?,
        Format::Odp => slides::read_odp(read_bytes(input)?)?,
        _ => return Err(Error::NoRoute { from: f, to: f }),
    })
}

pub fn write_document(f: Format, doc: &Document, out: &mut dyn Write) -> Result<()> {
    match f {
        Format::Txt => out.write_all(render::to_txt(doc).as_bytes())?,
        Format::Markdown => out.write_all(render::to_markdown(doc).as_bytes())?,
        Format::Html => out.write_all(render::to_html(doc).as_bytes())?,
        Format::Rtf => out.write_all(rtf::write(doc).as_bytes())?,
        Format::Docx => out.write_all(&docx_write::write(doc)?)?,
        Format::Odt => out.write_all(&odt_write::write(doc)?)?,
        Format::Pptx => out.write_all(&slides_write::write_pptx(doc)?)?,
        Format::Odp => out.write_all(&slides_write::write_odp(doc)?)?,
        _ => return Err(Error::NoRoute { from: f, to: f }),
    }
    Ok(())
}

/// Conversión entre dos formatos de documento a través del modelo común.
struct ViaModel {
    from: Format,
    to: Format,
}

impl Converter for ViaModel {
    fn input_format(&self) -> Format {
        self.from
    }
    fn output_format(&self) -> Format {
        self.to
    }
    fn loss(&self) -> Loss {
        match (self.from, self.to) {
            (_, Format::Pptx | Format::Odp) => Loss::Possible("cada título de nivel superior abre una diapositiva; diseño sencillo, sin imágenes ni animaciones"),
            (Format::Ppt, _) => Loss::Possible("solo se conserva el texto; se pierden imágenes, diseño y animaciones"),
            (Format::Doc, _) => Loss::Possible("solo se conserva el texto, las tablas y los enlaces; se pierden estilos, imágenes y diseño"),
            (Format::Pptx | Format::Odp, _) => Loss::Possible("solo se conserva el texto, las listas y las tablas; se pierden imágenes, diseño y animaciones"),
            (Format::Docx | Format::Odt | Format::Rtf, Format::Txt) => {
                Loss::Possible("se pierden el formato, los estilos y las imágenes")
            }
            (Format::Docx | Format::Odt | Format::Rtf, Format::Markdown | Format::Html) => {
                Loss::Possible(
                    "se conserva la estructura básica; se pierden estilos, imágenes y diseño",
                )
            }
            (Format::Docx, Format::Odt) | (Format::Odt, Format::Docx) => {
                Loss::Possible("revisar fuentes, tablas, numeración y saltos de página")
            }
            (_, Format::Docx | Format::Odt | Format::Rtf) => {
                Loss::Possible("se crea con estilos sencillos; revisar el aspecto en el editor")
            }
            _ => Loss::None,
        }
    }
    fn convert(
        &self,
        input: &mut dyn BufRead,
        output: &mut dyn Write,
        _opts: &Options,
    ) -> Result<()> {
        let doc = read_document(self.from, input)?;
        write_document(self.to, &doc, output)
    }
}

/// Registra las conversiones de esta familia.
pub fn register_all(r: &mut Registry) {
    use Format::*;
    let books = [Xlsx, Xls, Ods];
    for &b in &books {
        for t in [Csv, Tsv] {
            r.register(sheets::SheetToTable { from: b, to: t });
        }
        r.register(sheets::BookToHtml { from: b });
        for to in [Xlsx, Ods] {
            if b != to {
                r.register(sheets::BookToBook { from: b, to });
            }
        }
    }
    for f in [Csv, Tsv] {
        for to in [Xlsx, Ods] {
            r.register(sheets::TableToSheet { from: f, to });
        }
    }
    // Hacia presentaciones: cada título de nivel superior abre una diapositiva.
    for t in [Pptx, Odp] {
        for f in [Txt, Markdown, Html, Docx, Odt, Rtf, Doc, Pptx, Odp, Ppt] {
            if f != t {
                r.register(ViaModel { from: f, to: t });
            }
        }
    }
    for p in [Pptx, Odp, Ppt, Doc] {
        for t in [Txt, Markdown, Html, Docx, Odt, Rtf] {
            r.register(ViaModel { from: p, to: t });
        }
    }
    // TXT, Markdown y HTML ya se convierten entre sí en `onwc-codecs-text`.
    let office = [Docx, Odt, Rtf];
    let plain = [Txt, Markdown, Html];
    for &o in &office {
        for &p in &plain {
            r.register(ViaModel { from: o, to: p });
            r.register(ViaModel { from: p, to: o });
        }
        for &o2 in &office {
            if o != o2 {
                r.register(ViaModel { from: o, to: o2 });
            }
        }
    }
}

#[allow(dead_code)]
fn _unused(_: &mut dyn Read) {}
