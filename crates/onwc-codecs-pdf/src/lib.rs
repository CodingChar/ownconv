//! PDF para OwnConv: escritura desde el modelo de documento.
mod fonts;
mod layout;
mod read;
mod writer;

use onwc_codecs_office::{model::Document, read_document, sheets};
use onwc_core::{Converter, Format, Loss, OptionKind, OptionSpec, Options, Registry, Result};
use std::io::{BufRead, Write};

/// Tamaño del papel de los PDF que se crean.
pub const OPT_PAGE_SIZE: OptionSpec = OptionSpec {
    key: "pdf.page_size",
    label: "Tamaño del papel",
    kind: OptionKind::Choice(&["a4", "a5", "a3", "letter", "legal"]),
    default: "a4",
};
/// Orientación del papel; «auto» es vertical, salvo en tablas anchas.
pub const OPT_ORIENTATION: OptionSpec = OptionSpec {
    key: "pdf.orientation",
    label: "Orientación",
    kind: OptionKind::Choice(&["auto", "vertical", "horizontal"]),
    default: "auto",
};
/// Margen de la página.
pub const OPT_MARGIN: OptionSpec = OptionSpec {
    key: "pdf.margin_mm",
    label: "Margen en mm (0 = automático)",
    kind: OptionKind::Int { min: 0, max: 40 },
    default: "0",
};
/// Tamaño de la letra del texto base.
pub const OPT_FONT_SIZE: OptionSpec = OptionSpec {
    key: "pdf.font_size",
    label: "Tamaño de letra (puntos)",
    kind: OptionKind::Int { min: 6, max: 24 },
    default: "11",
};
static PDF_OPTIONS: [OptionSpec; 4] = [OPT_PAGE_SIZE, OPT_ORIENTATION, OPT_MARGIN, OPT_FONT_SIZE];

const MM_TO_PT: f32 = 72.0 / 25.4;

/// Maquetación pedida por las opciones; `auto_landscape` decide la orientación en «auto».
fn layout_config(opts: &Options, auto_landscape: bool) -> layout::Config {
    let paper = match opts
        .text(OPT_PAGE_SIZE.key, "a4")
        .to_ascii_lowercase()
        .as_str()
    {
        "a5" => (419.53, 595.28),
        "a3" => (841.89, 1190.55),
        "letter" => (612.0, 792.0),
        "legal" => (612.0, 1008.0),
        _ => layout::A4,
    };
    let landscape = match opts
        .text(OPT_ORIENTATION.key, "auto")
        .to_ascii_lowercase()
        .as_str()
    {
        "vertical" => false,
        "horizontal" => true,
        _ => auto_landscape,
    };
    let margin = opts.int(OPT_MARGIN.key, 0).clamp(0, 40);
    layout::Config {
        landscape,
        base_size: opts.int(OPT_FONT_SIZE.key, 11).clamp(6, 24) as f32,
        paper,
        margin: (margin > 0).then_some(margin as f32 * MM_TO_PT),
    }
}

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
    fn options(&self) -> &'static [OptionSpec] {
        &PDF_OPTIONS
    }
    fn convert(&self, input: &mut dyn BufRead, out: &mut dyn Write, opts: &Options) -> Result<()> {
        let doc = read_document(self.from, input)?;
        out.write_all(&layout::render(&doc, &layout_config(opts, false)))?;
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
    fn options(&self) -> &'static [OptionSpec] {
        const CSV_PDF: &[OptionSpec] = &[
            OPT_PAGE_SIZE,
            OPT_ORIENTATION,
            OPT_MARGIN,
            OPT_FONT_SIZE,
            onwc_core::OPT_CSV_INPUT_DELIMITER,
        ];
        if self.from == Format::Csv {
            CSV_PDF
        } else {
            &PDF_OPTIONS
        }
    }
    fn convert(&self, input: &mut dyn BufRead, out: &mut dyn Write, opts: &Options) -> Result<()> {
        let bytes = match self.from {
            Format::Csv | Format::Tsv => {
                // Se pasa por XLSX en memoria para reutilizar la lectura de celdas.
                sheets::table_to_xlsx_with_options(self.from, input, opts)?
            }
            _ => {
                let mut v = Vec::new();
                input.read_to_end(&mut v)?;
                v
            }
        };
        let book = sheets::read_book(bytes, opts.sheet.as_deref())?;
        let doc = sheets::book_to_document(&book);
        let cfg = layout_config(opts, widest(&doc) > 6);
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
    fn options(&self) -> &'static [OptionSpec] {
        onwc_core::csv_options(Format::Pdf, self.to)
    }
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
                onwc_codecs_office::sheets::write_delimited(t, self.to, out, opts)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn media_box(pdf: &[u8]) -> (f32, f32) {
        let t = String::from_utf8_lossy(pdf);
        let i = t.find("/MediaBox [0 0 ").expect("MediaBox") + "/MediaBox [0 0 ".len();
        let mut it = t[i..].split([' ', ']']);
        (
            it.next().unwrap().parse().unwrap(),
            it.next().unwrap().parse().unwrap(),
        )
    }

    fn make(from: Format, text: &str, opts: &Options) -> Vec<u8> {
        let reg = {
            let mut r = Registry::new();
            onwc_codecs_office::register_all(&mut r);
            register_all(&mut r);
            r
        };
        let route = reg.route(from, Format::Pdf).unwrap();
        route.validate_options(opts).unwrap();
        let mut out = Vec::new();
        onwc_core::pipeline::run(
            &route,
            &mut std::io::Cursor::new(text.to_string()),
            &mut out,
            opts,
        )
        .unwrap();
        out
    }

    fn with(pairs: &[(&str, &str)]) -> Options {
        let mut o = Options::default();
        for (k, v) in pairs {
            o.set(k, v);
        }
        o
    }

    #[test]
    fn separador_csv_se_aplica_antes_de_maquetar() {
        let opts = with(&[("csv.input_delimiter", ";")]);
        let pdf = make(Format::Csv, "a;b;c;d;e;f;g\n1;2;3;4;5;6;7\n", &opts);
        let (w, h) = media_box(&pdf);
        assert!(w > h, "siete columnas activan orientación horizontal");
    }

    #[test]
    fn el_papel_y_la_orientacion_se_aplican() {
        let md = "# Título\n\nTexto de prueba.\n";
        assert_eq!(
            media_box(&make(Format::Markdown, md, &Options::default())),
            (595.28, 841.89)
        );
        let casos = [
            ("letter", "auto", (612.0, 792.0)),
            ("legal", "vertical", (612.0, 1008.0)),
            ("a5", "horizontal", (595.28, 419.53)),
            ("a3", "auto", (841.89, 1190.55)),
            ("A4", "Horizontal", (841.89, 595.28)),
        ];
        for (size, orient, want) in casos {
            let o = with(&[("pdf.page_size", size), ("pdf.orientation", orient)]);
            assert_eq!(
                media_box(&make(Format::Markdown, md, &o)),
                want,
                "{size} {orient}"
            );
        }
    }

    #[test]
    fn margen_y_letra_cambian_el_numero_de_paginas_y_se_validan() {
        let largo = "palabra ".repeat(6000);
        let md = format!("# T\n\n{largo}\n");
        let pages = |o: &Options| {
            String::from_utf8_lossy(&make(Format::Markdown, &md, o))
                .matches("/Type /Page ")
                .count()
        };
        let base = pages(&Options::default());
        let grande = pages(&with(&[("pdf.font_size", "20")]));
        let margenes = pages(&with(&[("pdf.margin_mm", "40")]));
        let chico = pages(&with(&[("pdf.font_size", "7"), ("pdf.margin_mm", "5")]));
        assert!(
            grande > base && margenes > base && chico < base,
            "{base} {grande} {margenes} {chico}"
        );
        // Un margen enorme en un papel pequeño no deja el texto sin ancho.
        let o = with(&[("pdf.page_size", "a5"), ("pdf.margin_mm", "40")]);
        assert!(make(Format::Markdown, "hola mundo", &o).starts_with(b"%PDF"));
        // Valores fuera de rango o desconocidos se rechazan antes de convertir.
        let reg_opts = [
            ("pdf.page_size", "a0"),
            ("pdf.margin_mm", "99"),
            ("pdf.font_size", "2"),
            ("pdf.orientation", "diagonal"),
        ];
        for (k, v) in reg_opts {
            let spec = PDF_OPTIONS.iter().find(|s| s.key == k).unwrap();
            assert!(spec.validate(v).is_err(), "{k}={v}");
        }
    }
}
