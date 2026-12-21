//! PDF para OwnConv: escritura desde el modelo de documento.
mod fonts;
mod layout;
mod read;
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
                onwc_codecs_office::table_to_xlsx(self.from, input)?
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

/// PDF con texto → documento (TXT, Markdown, HTML, RTF, DOCX, ODT).
struct PdfToDoc {
    to: Format,
}

impl Converter for PdfToDoc {
    fn input_format(&self) -> Format {
        Format::Pdf
    }
    /// Solo tiene sentido leer un PDF original: así no hay rutas absurdas como PNG → PDF → TXT.
    fn chainable(&self) -> bool {
        false
    }
    fn output_format(&self) -> Format {
        self.to
    }
    fn loss(&self) -> Loss {
        Loss::Possible(
            "el texto se reconstruye por posiciones: revisar párrafos, listas, columnas y tablas",
        )
    }
    fn convert(&self, input: &mut dyn BufRead, out: &mut dyn Write, _opts: &Options) -> Result<()> {
        let mut bytes = Vec::new();
        input.read_to_end(&mut bytes)?;
        let a = read::analyse(&bytes)?;
        onwc_codecs_office::write_document(self.to, &a.doc, out)
    }
}

/// PDF con tablas → CSV/TSV (una tabla, la indicada con --sheet) o XLSX/ODS (una hoja por tabla).
struct PdfToTables {
    to: Format,
}

impl Converter for PdfToTables {
    fn input_format(&self) -> Format {
        Format::Pdf
    }
    fn output_format(&self) -> Format {
        self.to
    }
    fn chainable(&self) -> bool {
        false
    }
    fn loss(&self) -> Loss {
        Loss::Possible(
            "las tablas se reconocen por la posición del texto: revisar filas y columnas",
        )
    }
    fn convert(&self, input: &mut dyn BufRead, out: &mut dyn Write, opts: &Options) -> Result<()> {
        let mut bytes = Vec::new();
        input.read_to_end(&mut bytes)?;
        let a = read::analyse(&bytes)?;
        if a.tables.is_empty() {
            return Err(onwc_core::Error::Invalid(
                "no se reconoció ninguna tabla en el PDF".into(),
            ));
        }
        match self.to {
            Format::Csv | Format::Tsv => {
                let n: usize = opts
                    .sheet
                    .as_deref()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(1);
                let t = a.tables.get(n.saturating_sub(1)).ok_or_else(|| {
                    onwc_core::Error::Invalid(format!(
                        "el PDF tiene {} tablas; --sheet {n} no existe",
                        a.tables.len()
                    ))
                })?;
                let delim = if self.to == Format::Tsv { b'\t' } else { b',' };
                onwc_codecs_office::sheets::write_delimited(t, delim, out)
            }
            _ => {
                let sheets: Vec<sheets::Sheet> = a
                    .tables
                    .iter()
                    .enumerate()
                    .map(|(k, t)| sheets::Sheet {
                        name: format!("Tabla{}", k + 1),
                        rows: t
                            .iter()
                            .map(|r| r.iter().map(|c| sheets::infer(c)).collect())
                            .collect(),
                    })
                    .collect();
                let bytes = if self.to == Format::Xlsx {
                    sheets::write_xlsx(&sheets)?
                } else {
                    sheets::write_ods(&sheets)?
                };
                out.write_all(&bytes)?;
                Ok(())
            }
        }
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
        Format::Pptx,
        Format::Odp,
        Format::Doc,
        Format::Ppt,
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
    for f in [
        Format::Txt,
        Format::Markdown,
        Format::Html,
        Format::Rtf,
        Format::Docx,
        Format::Odt,
    ] {
        r.register(PdfToDoc { to: f });
    }
    for f in [Format::Csv, Format::Tsv, Format::Xlsx, Format::Ods] {
        r.register(PdfToTables { to: f });
    }
}
