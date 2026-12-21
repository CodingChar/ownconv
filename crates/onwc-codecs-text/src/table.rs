//! Tablas: CSV, TSV, JSON, y tablas HTML y Markdown.
use onwc_core::{csv_options, Converter, Error, Format, Loss, OptionSpec, Options, Result};
use std::io::{BufRead, Write};

fn csv_err(e: csv::Error) -> Error {
    match e.kind() {
        csv::ErrorKind::Io(_) => match e.into_kind() {
            csv::ErrorKind::Io(io) => Error::Io(io),
            _ => unreachable!(),
        },
        _ => Error::Invalid(format!("tabla no válida: {e}")),
    }
}

fn reader<'a>(
    f: Format,
    input: &'a mut dyn BufRead,
    opts: &Options,
) -> csv::Reader<&'a mut dyn BufRead> {
    csv::ReaderBuilder::new()
        .delimiter(opts.read_delimiter(f))
        .has_headers(false)
        .flexible(true)
        .from_reader(input)
}

fn writer<'a>(
    f: Format,
    out: &'a mut dyn Write,
    opts: &Options,
) -> Result<csv::Writer<&'a mut dyn Write>> {
    if opts.write_bom(f) {
        out.write_all(b"\xEF\xBB\xBF")?;
    }
    Ok(csv::WriterBuilder::new()
        .delimiter(opts.write_delimiter(f))
        .flexible(true)
        .from_writer(out))
}

/// CSV ↔ TSV, en flujo y sin cargar la tabla en memoria.
pub struct Retabulate {
    from: Format,
    to: Format,
}

impl Retabulate {
    pub fn new(from: Format, to: Format) -> Self {
        Self { from, to }
    }
}

impl Converter for Retabulate {
    fn options(&self) -> &'static [OptionSpec] {
        csv_options(self.from, self.to)
    }
    fn input_format(&self) -> Format {
        self.from
    }
    fn output_format(&self) -> Format {
        self.to
    }
    fn convert(
        &self,
        input: &mut dyn BufRead,
        output: &mut dyn Write,
        opts: &Options,
    ) -> Result<()> {
        let mut rdr = reader(self.from, input, opts);
        let mut wtr = writer(self.to, output, opts)?;
        let mut rec = csv::ByteRecord::new();
        while rdr.read_byte_record(&mut rec).map_err(csv_err)? {
            wtr.write_byte_record(&rec).map_err(csv_err)?;
        }
        wtr.flush()?;
        Ok(())
    }
}

fn json_io(e: serde_json::Error) -> Error {
    Error::Io(e.into())
}

/// Tabla → JSON: matriz de objetos. Todos los valores quedan como texto,
/// para no perder ceros iniciales ni formatos de fecha.
pub struct TableToJson {
    from: Format,
}

impl TableToJson {
    pub fn new(from: Format) -> Self {
        Self { from }
    }
}

impl Converter for TableToJson {
    fn options(&self) -> &'static [OptionSpec] {
        csv_options(self.from, Format::Json)
    }
    fn input_format(&self) -> Format {
        self.from
    }
    fn output_format(&self) -> Format {
        Format::Json
    }
    fn loss(&self) -> Loss {
        Loss::Possible("todos los valores se guardan como texto")
    }
    fn convert(&self, input: &mut dyn BufRead, out: &mut dyn Write, opts: &Options) -> Result<()> {
        let mut rdr = reader(self.from, input, opts);
        let mut records = rdr.records();
        let Some(first) = records.next() else {
            out.write_all(b"[]\n")?;
            return Ok(());
        };
        let header: Vec<String> = first
            .map_err(csv_err)?
            .iter()
            .enumerate()
            .map(|(i, h)| {
                if h.is_empty() {
                    format!("columna{}", i + 1)
                } else {
                    h.to_string()
                }
            })
            .collect();
        let mut used = std::collections::HashSet::new();
        for h in &header {
            if !used.insert(h.as_str()) {
                return Err(Error::Invalid(format!("el encabezado «{h}» está repetido")));
            }
        }
        out.write_all(b"[")?;
        let mut first_row = true;
        let mut checked = header.len();
        for (row, rec) in records.enumerate() {
            let rec = rec.map_err(csv_err)?;
            for i in checked..rec.len() {
                let key = format!("columna{}", i + 1);
                if used.contains(key.as_str()) {
                    return Err(Error::Invalid(format!(
                        "fila {}, columna {}: el encabezado «{key}» está repetido",
                        row + 2,
                        i + 1
                    )));
                }
            }
            checked = checked.max(rec.len());
            out.write_all(if first_row { b"\n  {" } else { b",\n  {" })?;
            first_row = false;
            for i in 0..header.len().max(rec.len()) {
                if i > 0 {
                    out.write_all(b", ")?;
                }
                match header.get(i) {
                    Some(h) => serde_json::to_writer(&mut *out, h),
                    None => serde_json::to_writer(&mut *out, &format!("columna{}", i + 1)),
                }
                .map_err(json_io)?;
                out.write_all(b": ")?;
                serde_json::to_writer(&mut *out, rec.get(i).unwrap_or("")).map_err(json_io)?;
            }
            out.write_all(b"}")?;
        }
        out.write_all(if first_row { b"]\n" } else { b"\n]\n" })?;
        Ok(())
    }
}

/// JSON → tabla, cuando cada registro corresponde a una fila.
pub struct JsonToTable {
    to: Format,
}

impl JsonToTable {
    pub fn new(to: Format) -> Self {
        Self { to }
    }
}

impl Converter for JsonToTable {
    fn options(&self) -> &'static [OptionSpec] {
        csv_options(Format::Json, self.to)
    }
    fn input_format(&self) -> Format {
        Format::Json
    }
    fn output_format(&self) -> Format {
        self.to
    }
    fn loss(&self) -> Loss {
        Loss::Possible("se pierden los tipos (números, booleanos y nulos pasan a texto)")
    }
    fn convert(&self, input: &mut dyn BufRead, out: &mut dyn Write, opts: &Options) -> Result<()> {
        use serde_json::Value;
        let value: Value = serde_json::from_reader(input)
            .map_err(|e| Error::Invalid(format!("JSON no válido: {e}")))?;
        let rows = match value {
            Value::Array(a) => a,
            obj @ Value::Object(_) => vec![obj],
            _ => return Err(Error::Invalid("se esperaba una lista de objetos".into())),
        };
        let mut header: Vec<String> = Vec::new();
        for (n, row) in rows.iter().enumerate() {
            let Value::Object(map) = row else {
                return Err(Error::Invalid(format!(
                    "el registro {} no es un objeto",
                    n + 1
                )));
            };
            for k in map.keys() {
                if !header.contains(k) {
                    header.push(k.clone());
                }
            }
        }
        let mut wtr = writer(self.to, out, opts)?;
        if header.is_empty() {
            return Ok(());
        }
        wtr.write_record(&header).map_err(csv_err)?;
        for (n, row) in rows.iter().enumerate() {
            let Value::Object(map) = row else {
                unreachable!()
            };
            let mut cells = Vec::with_capacity(header.len());
            for h in &header {
                cells.push(match map.get(h) {
                    None | Some(Value::Null) => String::new(),
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Bool(b)) => b.to_string(),
                    Some(Value::Number(x)) => x.to_string(),
                    Some(_) => {
                        return Err(Error::Invalid(format!(
                            "el registro {} tiene valores anidados en «{h}»; \
                             decida cómo repartirlos entre filas o tablas",
                            n + 1
                        )))
                    }
                });
            }
            wtr.write_record(&cells).map_err(csv_err)?;
        }
        wtr.flush()?;
        Ok(())
    }
}

pub(crate) fn write_rows(
    f: Format,
    rows: &[Vec<String>],
    out: &mut dyn Write,
    opts: &Options,
) -> Result<()> {
    let mut wtr = writer(f, out, opts)?;
    for r in rows {
        wtr.write_record(r).map_err(csv_err)?;
    }
    wtr.flush()?;
    Ok(())
}

fn read_rows(f: Format, input: &mut dyn BufRead, opts: &Options) -> Result<Vec<Vec<String>>> {
    let mut rdr = reader(f, input, opts);
    let mut rows = Vec::new();
    for rec in rdr.records() {
        rows.push(rec.map_err(csv_err)?.iter().map(str::to_string).collect());
    }
    Ok(rows)
}

/// Tabla → `<table>` HTML (la primera fila es el encabezado).
pub struct TableToHtml {
    from: Format,
}

impl TableToHtml {
    pub fn new(from: Format) -> Self {
        Self { from }
    }
}

impl Converter for TableToHtml {
    fn options(&self) -> &'static [OptionSpec] {
        csv_options(self.from, Format::Html)
    }
    fn input_format(&self) -> Format {
        self.from
    }
    fn output_format(&self) -> Format {
        Format::Html
    }
    fn loss(&self) -> Loss {
        Loss::Possible("se pierde el cálculo automático y los estilos")
    }
    fn convert(&self, input: &mut dyn BufRead, out: &mut dyn Write, opts: &Options) -> Result<()> {
        out.write_all(
            b"<!DOCTYPE html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n\
              <title>Tabla</title>\n</head>\n<body>\n<table>\n",
        )?;
        let mut rdr = reader(self.from, input, opts);
        for (i, rec) in rdr.records().enumerate() {
            let rec = rec.map_err(csv_err)?;
            let (tag, pre, post) = if i == 0 {
                ("th", "<thead>\n", "</thead>\n<tbody>\n")
            } else {
                ("td", "", "")
            };
            out.write_all(pre.as_bytes())?;
            out.write_all(b"<tr>")?;
            for cell in rec.iter() {
                write!(out, "<{tag}>{}</{tag}>", html_escape::encode_text(cell))?;
            }
            out.write_all(b"</tr>\n")?;
            out.write_all(post.as_bytes())?;
        }
        out.write_all(b"</tbody>\n</table>\n</body>\n</html>\n")?;
        Ok(())
    }
}

/// Tabla → tabla Markdown (la primera fila es el encabezado).
pub struct TableToMarkdown {
    from: Format,
}

impl TableToMarkdown {
    pub fn new(from: Format) -> Self {
        Self { from }
    }
}

fn md_cell(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('|', "\\|")
        .replace("\r\n", "<br>")
        .replace(['\n', '\r'], "<br>")
}

impl Converter for TableToMarkdown {
    fn options(&self) -> &'static [OptionSpec] {
        csv_options(self.from, Format::Markdown)
    }
    fn input_format(&self) -> Format {
        self.from
    }
    fn output_format(&self) -> Format {
        Format::Markdown
    }
    fn loss(&self) -> Loss {
        Loss::Possible("se pierde el cálculo automático y los estilos")
    }
    fn convert(&self, input: &mut dyn BufRead, out: &mut dyn Write, opts: &Options) -> Result<()> {
        let rows = read_rows(self.from, input, opts)?;
        let width = rows.iter().map(Vec::len).max().unwrap_or(0);
        if width == 0 {
            return Ok(());
        }
        for (i, row) in rows.iter().enumerate() {
            out.write_all(b"|")?;
            for c in 0..width {
                write!(out, " {} |", md_cell(row.get(c).map_or("", String::as_str)))?;
            }
            out.write_all(b"\n")?;
            if i == 0 {
                out.write_all(b"|")?;
                for _ in 0..width {
                    out.write_all(b" --- |")?;
                }
                out.write_all(b"\n")?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run_str;

    #[test]
    fn csv_tsv_ida_y_vuelta_con_celdas_complicadas() {
        let csv = "a,b\n\"x,y\",\"l1\nl2\"\n007,\"dice \"\"hola\"\"\"\n";
        let tsv = run_str(&Retabulate::new(Format::Csv, Format::Tsv), csv);
        assert!(tsv.starts_with("a\tb\n"));
        let back = run_str(&Retabulate::new(Format::Tsv, Format::Csv), &tsv);
        assert_eq!(back, csv);
    }

    #[test]
    fn tabla_a_json_conserva_ceros_y_orden() {
        let j = run_str(
            &TableToJson::new(Format::Csv),
            "id,nombre\n007,Ana\n8,\"Luis\"\n",
        );
        let v: serde_json::Value = serde_json::from_str(&j).unwrap();
        assert_eq!(v[0]["id"], "007");
        assert_eq!(v[1]["nombre"], "Luis");
        assert!(j.find("\"id\"").unwrap() < j.find("\"nombre\"").unwrap());
        assert_eq!(run_str(&TableToJson::new(Format::Csv), ""), "[]\n");
    }

    #[test]
    fn encabezado_generado_no_pisa_una_columna_existente() {
        let mut out = Vec::new();
        let e = TableToJson::new(Format::Csv)
            .convert(
                &mut "columna2\nuno,dos\n".as_bytes(),
                &mut out,
                &Options::default(),
            )
            .unwrap_err();
        assert!(e.to_string().contains("fila 2, columna 2"));
    }

    #[test]
    fn encabezados_repetidos_son_error() {
        let mut out = Vec::new();
        let e = TableToJson::new(Format::Csv)
            .convert(&mut "a,a\n1,2\n".as_bytes(), &mut out, &Options::default())
            .unwrap_err();
        assert!(e.to_string().contains("repetido"));
    }

    #[test]
    fn json_a_tabla_y_anidados() {
        let csv = run_str(
            &JsonToTable::new(Format::Csv),
            r#"[{"a":1,"b":"x"},{"a":true,"c":null,"b":"y,z"}]"#,
        );
        assert_eq!(csv, "a,b,c\n1,x,\ntrue,\"y,z\",\n");
        let mut out = Vec::new();
        let e = JsonToTable::new(Format::Csv)
            .convert(
                &mut r#"[{"a":[1,2]}]"#.as_bytes(),
                &mut out,
                &Options::default(),
            )
            .unwrap_err();
        assert!(e.to_string().contains("anidados"));
    }

    #[test]
    fn tablas_html_y_markdown_escapan() {
        let h = run_str(&TableToHtml::new(Format::Csv), "t\n<b>&\n");
        assert!(h.contains("<th>t</th>") && h.contains("<td>&lt;b&gt;&amp;</td>"));
        let m = run_str(&TableToMarkdown::new(Format::Csv), "a,b\nx|y\n1,2,3\n");
        assert_eq!(
            m,
            "| a | b |  |\n| --- | --- | --- |\n| x\\|y |  |  |\n| 1 | 2 | 3 |\n"
        );
    }
}
