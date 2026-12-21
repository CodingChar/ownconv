//! PDF para OwnConv: escritura desde el modelo de documento.
mod fonts;
mod layout;
mod writer;

use onwc_codecs_office::{model::Document, read_document, sheets};
use onwc_core::{Converter, Format, Loss, Options, Registry, Result};
use std::io::{BufRead, Write};

/// Documento o texto con estructura → PDF.
struct DocToPdf {
    from: Format,
}

impl Converter for DocToPdf {
    fn input_format(&self) -> Format {
        self.from
    }
    fn output_format(&self) -> Format {
        Format::Pdf
    }
    fn loss(&self) -> Loss {
        Loss::Possible("el PDF se maqueta con fuentes estándar: se pierden las fuentes y el diseño originales, y los caracteres fuera de Latin-1 aparecen como «?»")
    }
    fn convert(&self, input: &mut dyn BufRead, out: &mut dyn Write, _opts: &Options) -> Result<()> {
        let doc = read_document(self.from, input)?;
        out.write_all(&layout::render(&doc, &layout::Config::default()))?;
        Ok(())
    }
}

/// Hoja de cálculo o tabla → PDF.
struct SheetToPdf {
    from: Format,
}

fn widest(doc: &Document) -> usize {
    doc.blocks
        .iter()
        .filter_map(|b| {
            if let onwc_codecs_office::model::Block::Table(r) = b {
                r.iter().map(Vec::len).max()
            } else {
                None
            }
        })
        .max()
        .unwrap_or(0)
}

impl Converter for SheetToPdf {
    fn input_format(&self) -> Format {
        self.from
    }
    fn output_format(&self) -> Format {
        Format::Pdf
    }
    fn loss(&self) -> Loss {
        Loss::Possible("se imprimen todas las hojas como tablas; se pierden estilos y fórmulas, y las columnas muy anchas se estrechan")
    }
    fn convert(&self, input: &mut dyn BufRead, out: &mut dyn Write, opts: &Options) -> Result<()> {
        let bytes = match self.from {
            Format::Csv | Format::Tsv => {
                // Se pasa por XLSX en memoria para reutilizar la lectura de celdas.
                let conv = onwc_codecs_office::table_to_xlsx(self.from, input)?;
                conv
            }
            _ => {
                let mut v = Vec::new();
                input.read_to_end(&mut v)?;
                v
            }
        };
        let book = sheets::read_book(bytes, opts.sheet.as_deref())?;
        let doc = sheets::book_to_document(&book);
        let cfg = layout::Config {
            landscape: widest(&doc) > 6,
            ..Default::default()
        };
        out.write_all(&layout::render(&doc, &cfg))?;
        Ok(())
    }
}

/// Registra las conversiones a PDF.
pub fn register_all(r: &mut Registry) {
    for f in [
        Format::Txt,
        Format::Markdown,
        Format::Html,
        Format::Rtf,
        Format::Docx,
        Format::Odt,
    ] {
        r.register(DocToPdf { from: f });
    }
    for f in [
        Format::Csv,
        Format::Tsv,
        Format::Xlsx,
        Format::Xls,
        Format::Ods,
    ] {
        r.register(SheetToPdf { from: f });
    }
}
