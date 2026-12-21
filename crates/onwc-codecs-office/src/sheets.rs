//! Hojas de cálculo: XLSX, XLS y ODS ↔ CSV/TSV y entre sí.
use crate::{odt_write, zipio};
use calamine::{Data, Reader};
use onwc_core::{csv_options, Converter, Error, Format, Loss, OptionSpec, Options, Result};
use std::io::{BufRead, Cursor, Read, Write};

#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    Empty,
    Text(String),
    Number(f64),
    Bool(bool),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Sheet {
    pub name: String,
    pub rows: Vec<Vec<Cell>>,
}

fn fmt_num(f: f64) -> String {
    if f.fract() == 0.0 && f.abs() < 1e15 {
        format!("{}", f as i64)
    } else {
        format!("{f}")
    }
}

fn from_data(d: &Data) -> Cell {
    match d {
        Data::Empty => Cell::Empty,
        Data::String(s) => Cell::Text(s.clone()),
        Data::Float(f) => Cell::Number(*f),
        Data::Int(i) if i.unsigned_abs() < (1 << 53) => Cell::Number(*i as f64),
        Data::Int(i) => Cell::Text(i.to_string()),
        Data::Bool(b) => Cell::Bool(*b),
        Data::DateTime(dt) => {
            if dt.is_duration() {
                let total = (dt.as_f64() * 86400.0).round() as i64;
                Cell::Text(format!(
                    "{:02}:{:02}:{:02}",
                    total / 3600,
                    total / 60 % 60,
                    total % 60
                ))
            } else {
                let (y, mo, d, h, mi, s, _) = dt.to_ymd_hms_milli();
                if (h, mi, s) == (0, 0, 0) {
                    Cell::Text(format!("{y:04}-{mo:02}-{d:02}"))
                } else {
                    Cell::Text(format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}"))
                }
            }
        }
        Data::DateTimeIso(s) | Data::DurationIso(s) => Cell::Text(s.clone()),
        Data::Error(e) => Cell::Text(format!("{e}")),
    }
}

fn bad(e: impl std::fmt::Display) -> Error {
    Error::Invalid(format!("hoja de cálculo no válida: {e}"))
}

pub fn read_book(bytes: Vec<u8>, only: Option<&str>) -> Result<Vec<Sheet>> {
    let mut wb = calamine::open_workbook_auto_from_rs(Cursor::new(bytes)).map_err(bad)?;
    let names = wb.sheet_names();
    let wanted: Vec<String> = match only {
        None => names.clone(),
        Some(sel) => vec![pick_sheet(&names, sel)?],
    };
    let mut out = Vec::new();
    for name in wanted {
        let range = wb.worksheet_range(&name).map_err(bad)?;
        let (r0, c0) = range
            .start()
            .map_or((0, 0), |(r, c)| (r as usize, c as usize));
        let mut rows: Vec<Vec<Cell>> = vec![Vec::new(); r0];
        for row in range.rows() {
            let mut cells = vec![Cell::Empty; c0];
            cells.extend(row.iter().map(from_data));
            rows.push(cells);
        }
        out.push(Sheet { name, rows });
    }
    Ok(out)
}

fn pick_sheet(names: &[String], sel: &str) -> Result<String> {
    if let Some(n) = names.iter().find(|n| n.as_str() == sel) {
        return Ok(n.clone());
    }
    if let Ok(i) = sel.parse::<usize>() {
        if (1..=names.len()).contains(&i) {
            return Ok(names[i - 1].clone());
        }
    }
    Err(Error::Invalid(format!(
        "no existe la hoja «{sel}»; hojas disponibles: {}",
        names.join(", ")
    )))
}

/// Nombres de las hojas de un libro (para exportar una hoja por archivo).
pub fn sheet_names(bytes: Vec<u8>) -> Result<Vec<String>> {
    let wb = calamine::open_workbook_auto_from_rs(Cursor::new(bytes)).map_err(bad)?;
    Ok(wb.sheet_names())
}

fn cell_text(c: &Cell) -> String {
    match c {
        Cell::Empty => String::new(),
        Cell::Text(s) => s.clone(),
        Cell::Number(n) => fmt_num(*n),
        Cell::Bool(b) => if *b { "TRUE" } else { "FALSE" }.into(),
    }
}

/// Un texto es número solo si se escribe de forma canónica; así «007» o «1e5» siguen siendo texto.
pub fn infer(s: &str) -> Cell {
    if s.is_empty() {
        return Cell::Empty;
    }
    let body = s.strip_prefix('-').unwrap_or(s);
    let (int, frac) = body
        .split_once('.')
        .map_or((body, None), |(a, b)| (a, Some(b)));
    let int_ok = !int.is_empty()
        && int.bytes().all(|b| b.is_ascii_digit())
        && (int == "0" || !int.starts_with('0'));
    let frac_ok = frac.is_none_or(|f| !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit()));
    let digits = int.len() + frac.map_or(0, str::len);
    if int_ok && frac_ok && digits <= 15 && s != "-0" {
        if let Ok(n) = s.parse::<f64>() {
            return Cell::Number(n);
        }
    }
    Cell::Text(s.to_string())
}

fn read_bytes(input: &mut dyn BufRead) -> Result<Vec<u8>> {
    let mut v = Vec::new();
    input.read_to_end(&mut v)?;
    Ok(v)
}

// ------------------------------------------------------------- escritores

fn sheet_name(raw: &str, used: &[String]) -> String {
    let mut n: String = raw
        .chars()
        .map(|c| if "[]:*?/\\".contains(c) { '_' } else { c })
        .collect();
    n = n.trim_matches('\'').chars().take(31).collect();
    if n.trim().is_empty() {
        n = "Hoja".into();
    }
    let mut cand = n.clone();
    let mut k = 2;
    while used.iter().any(|u| u.eq_ignore_ascii_case(&cand)) {
        let suffix = format!(" ({k})");
        cand = format!(
            "{}{suffix}",
            n.chars()
                .take(31 - suffix.chars().count())
                .collect::<String>()
        );
        k += 1;
    }
    cand
}

fn xlsx_row(ws: &mut rust_xlsxwriter::Worksheet, r: u32, row: &[Cell]) -> Result<()> {
    for (c, cell) in row.iter().enumerate() {
        let c = c as u16;
        match cell {
            Cell::Empty => {}
            Cell::Text(s) => {
                // XLSX limita las celdas a 32 767 caracteres.
                if s.chars().count() > 32_767 {
                    return Err(Error::Invalid(
                        "una celda excede los 32 767 caracteres que admite XLSX".into(),
                    ));
                }
                ws.write_string(r, c, crate::model::xml_clean(s))
                    .map_err(bad)?;
            }
            Cell::Number(n) => {
                ws.write_number(r, c, *n).map_err(bad)?;
            }
            Cell::Bool(b) => {
                ws.write_boolean(r, c, *b).map_err(bad)?;
            }
        }
    }
    Ok(())
}

/// Una sola hoja desde un iterador de filas, en modo de memoria constante de `rust_xlsxwriter`
/// (las filas se vuelcan a un temporal al escribirlas).
pub fn write_xlsx_stream<I>(name: &str, rows: I) -> Result<Vec<u8>>
where
    I: Iterator<Item = Result<Vec<Cell>>>,
{
    let mut wb = rust_xlsxwriter::Workbook::new();
    let ws = wb.add_worksheet_with_constant_memory().map_err(bad)?;
    ws.set_name(name).map_err(bad)?;
    let too_big = || Error::Invalid(format!("la hoja «{name}» excede el tamaño máximo de XLSX"));
    for (r, row) in rows.enumerate() {
        let row = row?;
        if r >= 1_048_576 || row.len() > 16_384 {
            return Err(too_big());
        }
        xlsx_row(ws, r as u32, &row)?;
    }
    wb.save_to_buffer().map_err(bad)
}

pub fn write_xlsx(sheets: &[Sheet]) -> Result<Vec<u8>> {
    use rust_xlsxwriter::Workbook;
    let mut wb = Workbook::new();
    let mut used: Vec<String> = Vec::new();
    let empty = [Sheet {
        name: "Hoja1".into(),
        rows: vec![],
    }];
    let sheets = if sheets.is_empty() {
        &empty[..]
    } else {
        sheets
    };
    for sh in sheets {
        let name = sheet_name(&sh.name, &used);
        used.push(name.clone());
        let ws = wb.add_worksheet();
        ws.set_name(&name).map_err(bad)?;
        if sh.rows.len() > 1_048_576 || sh.rows.iter().any(|r| r.len() > 16_384) {
            return Err(Error::Invalid(format!(
                "la hoja «{}» excede el tamaño máximo de XLSX",
                sh.name
            )));
        }
        for (r, row) in sh.rows.iter().enumerate() {
            xlsx_row(ws, r as u32, row)?;
        }
    }
    wb.save_to_buffer().map_err(bad)
}

const ODS_HEAD: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<office:document-content xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\" xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\" office:version=\"1.3\"><office:body><office:spreadsheet>";
const ODS_TAIL: &str = "</office:spreadsheet></office:body></office:document-content>";

fn ods_cell(cell: &Cell, w: &mut dyn Write, buf: &mut String) -> Result<()> {
    buf.clear();
    match cell {
        Cell::Empty => buf.push_str("<table:table-cell/>"),
        Cell::Text(s) => {
            buf.push_str("<table:table-cell office:value-type=\"string\"><text:p>");
            odt_write::text(s, buf);
            buf.push_str("</text:p></table:table-cell>");
        }
        Cell::Number(n) => {
            let v = fmt_num(*n);
            buf.push_str(&format!("<table:table-cell office:value-type=\"float\" office:value=\"{v}\"><text:p>{v}</text:p></table:table-cell>"));
        }
        Cell::Bool(b) => buf.push_str(&format!(
            "<table:table-cell office:value-type=\"boolean\" office:boolean-value=\"{0}\"><text:p>{1}</text:p></table:table-cell>",
            b,
            if *b { "TRUE" } else { "FALSE" }
        )),
    }
    w.write_all(buf.as_bytes())?;
    Ok(())
}

/// Escribe una hoja ODS fila a fila, sin guardarla entera en memoria.
fn ods_sheet<I>(w: &mut dyn Write, name: &str, cols: Option<usize>, rows: I) -> Result<()>
where
    I: Iterator<Item = Result<Vec<Cell>>>,
{
    write!(w, "<table:table table:name=\"{}\">", odt_write::esc(name))?;
    if let Some(c) = cols {
        write!(
            w,
            "<table:table-column table:number-columns-repeated=\"{}\"/>",
            c.max(1)
        )?;
    }
    let mut buf = String::new();
    for row in rows {
        w.write_all(b"<table:table-row>")?;
        for cell in row? {
            ods_cell(&cell, w, &mut buf)?;
        }
        w.write_all(b"</table:table-row>")?;
    }
    w.write_all(b"</table:table>")?;
    Ok(())
}

fn ods_package(content: impl FnOnce(&mut dyn Write) -> Result<()>) -> Result<Vec<u8>> {
    let manifest = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<manifest:manifest xmlns:manifest=\"urn:oasis:names:tc:opendocument:xmlns:manifest:1.0\" manifest:version=\"1.3\"><manifest:file-entry manifest:full-path=\"/\" manifest:version=\"1.3\" manifest:media-type=\"application/vnd.oasis.opendocument.spreadsheet\"/><manifest:file-entry manifest:full-path=\"content.xml\" manifest:media-type=\"text/xml\"/></manifest:manifest>";
    let mut z = zipio::Builder::new();
    z.add_stored(
        "mimetype",
        b"application/vnd.oasis.opendocument.spreadsheet",
    )?;
    z.add("META-INF/manifest.xml", manifest.as_bytes())?;
    z.add_streaming("content.xml", |w| {
        w.write_all(ODS_HEAD.as_bytes())?;
        content(w)?;
        w.write_all(ODS_TAIL.as_bytes())?;
        Ok(())
    })?;
    z.finish()
}

pub fn write_ods(sheets: &[Sheet]) -> Result<Vec<u8>> {
    let empty = [Sheet {
        name: "Hoja1".into(),
        rows: vec![],
    }];
    let sheets = if sheets.is_empty() {
        &empty[..]
    } else {
        sheets
    };
    ods_package(|w| {
        let mut used: Vec<String> = Vec::new();
        for sh in sheets {
            let name = sheet_name(&sh.name, &used);
            used.push(name.clone());
            let cols = sh.rows.iter().map(Vec::len).max().unwrap_or(1);
            ods_sheet(w, &name, Some(cols), sh.rows.iter().map(|r| Ok(r.clone())))?;
        }
        Ok(())
    })
}

// -------------------------------------------------------------- conversores

/// Escribe filas de texto como CSV o TSV.
pub fn write_delimited(
    rows: &[Vec<String>],
    to: Format,
    out: &mut dyn Write,
    opts: &Options,
) -> Result<()> {
    if opts.write_bom(to) {
        out.write_all(b"\xEF\xBB\xBF")?;
    }
    let mut w = csv::WriterBuilder::new()
        .delimiter(opts.write_delimiter(to))
        .flexible(true)
        .from_writer(out);
    for r in rows {
        w.write_record(r)
            .map_err(|e| Error::Invalid(e.to_string()))?;
    }
    w.flush()?;
    Ok(())
}

/// XLSX, XLS u ODS → CSV o TSV (una hoja).
pub struct SheetToTable {
    pub from: Format,
    pub to: Format,
}

impl Converter for SheetToTable {
    fn options(&self) -> &'static [OptionSpec] {
        csv_options(Format::Xlsx, self.to)
    }
    fn input_format(&self) -> Format {
        self.from
    }
    fn output_format(&self) -> Format {
        self.to
    }
    fn loss(&self) -> Loss {
        Loss::Possible("solo se exporta una hoja (--sheet o --all-sheets); se pierden gráficos, estilos y fórmulas")
    }
    fn convert(&self, input: &mut dyn BufRead, out: &mut dyn Write, opts: &Options) -> Result<()> {
        let mut book = Workbook::open(read_bytes(input)?)?;
        let names = book.names();
        let name = match &opts.sheet {
            Some(s) => pick_sheet(&names, s)?,
            None => names
                .into_iter()
                .next()
                .ok_or_else(|| Error::Invalid("el libro no tiene hojas".into()))?,
        };
        book.export(&name, self.to, out, opts)
    }
}

/// Mantiene un único libro abierto y libera el rango de cada hoja al terminar.
pub struct Workbook(calamine::Sheets<Cursor<Vec<u8>>>);

impl Workbook {
    pub fn open(bytes: Vec<u8>) -> Result<Self> {
        calamine::open_workbook_auto_from_rs(Cursor::new(bytes))
            .map(Self)
            .map_err(bad)
    }

    pub fn names(&self) -> Vec<String> {
        self.0.sheet_names()
    }

    pub fn export(
        &mut self,
        name: &str,
        to: Format,
        out: &mut dyn Write,
        opts: &Options,
    ) -> Result<()> {
        let range = self.0.worksheet_range(name).map_err(bad)?;
        if opts.write_bom(to) {
            out.write_all(b"\xEF\xBB\xBF")?;
        }
        let mut w = csv::WriterBuilder::new()
            .delimiter(opts.write_delimiter(to))
            .flexible(true)
            .from_writer(out);
        let (r0, c0) = range.start().unwrap_or_default();
        for _ in 0..r0 {
            w.write_record(std::iter::empty::<&str>()).map_err(bad)?;
        }
        for row in range.rows() {
            let cells = row.iter().map(|v| cell_text(&from_data(v)));
            w.write_record((0..c0).map(|_| String::new()).chain(cells))
                .map_err(bad)?;
        }
        w.flush()?;
        Ok(())
    }
}

/// CSV o TSV → XLSX u ODS.
pub struct TableToSheet {
    pub from: Format,
    pub to: Format,
}

impl Converter for TableToSheet {
    fn options(&self) -> &'static [OptionSpec] {
        csv_options(self.from, Format::Xlsx)
    }
    fn input_format(&self) -> Format {
        self.from
    }
    fn output_format(&self) -> Format {
        self.to
    }
    fn convert(&self, input: &mut dyn BufRead, out: &mut dyn Write, opts: &Options) -> Result<()> {
        let mut rdr = csv::ReaderBuilder::new()
            .delimiter(opts.read_delimiter(self.from))
            .has_headers(false)
            .flexible(true)
            .from_reader(input);
        let rows = rdr.records().map(|rec| {
            let rec = rec.map_err(|e| Error::Invalid(format!("tabla no válida: {e}")))?;
            Ok(rec.iter().map(infer).collect::<Vec<Cell>>())
        });
        // Las filas pasan una a una al escritor: la memoria no crece con el tamaño de la tabla.
        let bytes = if self.to == Format::Xlsx {
            write_xlsx_stream("Hoja1", rows)?
        } else {
            ods_package(|w| ods_sheet(w, "Hoja1", None, rows))?
        };
        out.write_all(&bytes)?;
        Ok(())
    }
}

/// Entre formatos de libro: conserva todas las hojas y los valores.
pub struct BookToBook {
    pub from: Format,
    pub to: Format,
}

impl Converter for BookToBook {
    fn input_format(&self) -> Format {
        self.from
    }
    fn output_format(&self) -> Format {
        self.to
    }
    fn loss(&self) -> Loss {
        Loss::Possible(
            "se guardan los valores de las fórmulas; se pierden estilos, gráficos y macros",
        )
    }
    fn convert(&self, input: &mut dyn BufRead, out: &mut dyn Write, _opts: &Options) -> Result<()> {
        let sheets = read_book(read_bytes(input)?, None)?;
        let bytes = if self.to == Format::Xlsx {
            write_xlsx(&sheets)?
        } else {
            write_ods(&sheets)?
        };
        out.write_all(&bytes)?;
        Ok(())
    }
}

/// Libro → HTML con una tabla por hoja.
pub struct BookToHtml {
    pub from: Format,
}

impl Converter for BookToHtml {
    fn input_format(&self) -> Format {
        self.from
    }
    fn output_format(&self) -> Format {
        Format::Html
    }
    fn loss(&self) -> Loss {
        Loss::Possible("se pierden estilos, fórmulas y gráficos")
    }
    fn convert(&self, input: &mut dyn BufRead, out: &mut dyn Write, _opts: &Options) -> Result<()> {
        let sheets = read_book(read_bytes(input)?, None)?;
        let mut s = String::from("<!DOCTYPE html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n<title>Hoja de cálculo</title>\n</head>\n<body>\n");
        for sh in &sheets {
            s.push_str(&format!(
                "<h2>{}</h2>\n<table>\n",
                html_escape::encode_text(&sh.name)
            ));
            for row in &sh.rows {
                s.push_str("<tr>");
                for c in row {
                    s.push_str(&format!(
                        "<td>{}</td>",
                        html_escape::encode_text(&cell_text(c))
                    ));
                }
                s.push_str("</tr>\n");
            }
            s.push_str("</table>\n");
        }
        s.push_str("</body>\n</html>\n");
        out.write_all(s.as_bytes())?;
        Ok(())
    }
}

#[allow(dead_code)]
fn _read(_: &mut dyn Read) {}

/// CSV o TSV → bytes de un XLSX (para reutilizar la lectura de celdas).
pub fn table_to_xlsx(from: Format, input: &mut dyn BufRead) -> Result<Vec<u8>> {
    table_to_xlsx_with_options(from, input, &Options::default())
}

pub fn table_to_xlsx_with_options(
    from: Format,
    input: &mut dyn BufRead,
    opts: &Options,
) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    TableToSheet {
        from,
        to: Format::Xlsx,
    }
    .convert(input, &mut out, opts)?;
    Ok(out)
}

/// Libro → documento: un título por hoja (si hay varias) y una tabla con su contenido.
pub fn book_to_document(sheets: &[Sheet]) -> crate::model::Document {
    use crate::model::{Block, Document, Inline};
    let mut blocks = Vec::new();
    for sh in sheets {
        if sheets.len() > 1 {
            blocks.push(Block::Heading(2, vec![Inline::Text(sh.name.clone())]));
        }
        let rows: Vec<Vec<Vec<Inline>>> = sh
            .rows
            .iter()
            .map(|r| r.iter().map(|c| vec![Inline::Text(cell_text(c))]).collect())
            .collect();
        if !rows.is_empty() {
            blocks.push(Block::Table(rows));
        }
    }
    Document { blocks }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inferencia_de_numeros() {
        assert_eq!(infer("12"), Cell::Number(12.0));
        assert_eq!(infer("-3.5"), Cell::Number(-3.5));
        assert_eq!(infer("0.25"), Cell::Number(0.25));
        for t in [
            "007",
            "1e5",
            "+1",
            "1,5",
            "1.",
            ".5",
            "0x10",
            "1234567890123456",
            " 1",
            "-0",
            "NaN",
            "inf",
            "",
        ] {
            assert!(!matches!(infer(t), Cell::Number(_)), "{t}");
        }
    }

    #[test]
    fn varias_hojas_en_ambos_formatos() {
        let t = |s: &str| Cell::Text(s.into());
        let book = vec![
            Sheet {
                name: "Ventas".into(),
                rows: vec![
                    vec![t("a"), Cell::Number(1.5)],
                    vec![Cell::Empty, Cell::Bool(true)],
                ],
            },
            Sheet {
                name: "Ventas".into(),
                rows: vec![vec![t("otra")]],
            },
        ];
        for bytes in [write_xlsx(&book).unwrap(), write_ods(&book).unwrap()] {
            let names = sheet_names(bytes.clone()).unwrap();
            assert_eq!(names, ["Ventas", "Ventas (2)"]);
            let all = read_book(bytes.clone(), None).unwrap();
            assert_eq!(all[0].rows[0], vec![t("a"), Cell::Number(1.5)]);
            assert_eq!(all[0].rows[1], vec![Cell::Empty, Cell::Bool(true)]);
            let second = read_book(bytes.clone(), Some("2")).unwrap();
            assert_eq!(second[0].rows, vec![vec![t("otra")]]);
            assert!(read_book(bytes, Some("9")).is_err());
        }
    }

    #[test]
    fn nombres_de_hoja_validos_y_unicos() {
        let used = vec!["Datos".to_string()];
        assert_eq!(sheet_name("da:tos", &[]), "da_tos");
        assert_eq!(sheet_name("DATOS", &used), "DATOS (2)");
        assert_eq!(sheet_name("'", &[]), "Hoja");
        assert_eq!(sheet_name(&"x".repeat(40), &[]).chars().count(), 31);
    }
}
