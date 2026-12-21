//! HTML → TXT y HTML → Markdown con un analizador propio y tolerante.
//! No ejecuta ni interpreta scripts: solo recorre etiquetas y texto.
use onwc_core::{Converter, Format, Loss, Options, Result};
use std::io::{BufRead, Write};

pub enum Tok {
    Open {
        name: String,
        attrs: Vec<(String, String)>,
    },
    Close(String),
    Text(String),
}

const VOID: &[&str] = &[
    "br", "hr", "img", "input", "meta", "link", "wbr", "col", "area", "base",
];
const RAW: &[&str] = &["script", "style"];

pub fn tokenize(src: &str) -> Vec<Tok> {
    let b = src.as_bytes();
    let mut toks = Vec::new();
    let (mut i, mut text_start) = (0, 0);
    let flush = |toks: &mut Vec<Tok>, from: usize, to: usize| {
        if to > from {
            toks.push(Tok::Text(src[from..to].to_string()));
        }
    };
    while i < b.len() {
        if b[i] != b'<' {
            i += 1;
            continue;
        }
        let rest = &src[i..];
        if rest.starts_with("<!--") {
            flush(&mut toks, text_start, i);
            i = rest.find("-->").map_or(b.len(), |e| i + e + 3);
        } else if rest.starts_with("<!") || rest.starts_with("<?") {
            flush(&mut toks, text_start, i);
            i = rest.find('>').map_or(b.len(), |e| i + e + 1);
        } else if rest[1..].starts_with(|c: char| c.is_ascii_alphabetic())
            || rest[1..].starts_with('/')
                && rest[2..].starts_with(|c: char| c.is_ascii_alphabetic())
        {
            flush(&mut toks, text_start, i);
            let closing = rest.as_bytes()[1] == b'/';
            let mut j = i + if closing { 2 } else { 1 };
            let ns = j;
            while j < b.len() && !b[j].is_ascii_whitespace() && b[j] != b'>' && b[j] != b'/' {
                j += 1;
            }
            let name = src[ns..j].to_ascii_lowercase();
            let mut attrs = Vec::new();
            // Atributos hasta el `>` que cierra la etiqueta.
            loop {
                while j < b.len() && (b[j].is_ascii_whitespace() || b[j] == b'/') {
                    j += 1;
                }
                if j >= b.len() || b[j] == b'>' {
                    j = (j + 1).min(b.len());
                    break;
                }
                let ks = j;
                while j < b.len()
                    && !b[j].is_ascii_whitespace()
                    && !matches!(b[j], b'=' | b'>' | b'/')
                {
                    j += 1;
                }
                let key = src[ks..j].to_ascii_lowercase();
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                let mut val = String::new();
                if j < b.len() && b[j] == b'=' {
                    j += 1;
                    while j < b.len() && b[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < b.len() && (b[j] == b'"' || b[j] == b'\'') {
                        let q = b[j];
                        let vs = j + 1;
                        j = vs;
                        while j < b.len() && b[j] != q {
                            j += 1;
                        }
                        val = src[vs..j].to_string();
                        j = (j + 1).min(b.len());
                    } else {
                        let vs = j;
                        while j < b.len() && !b[j].is_ascii_whitespace() && b[j] != b'>' {
                            j += 1;
                        }
                        val = src[vs..j].to_string();
                    }
                }
                if !key.is_empty() {
                    attrs.push((key, html_escape::decode_html_entities(&val).into_owned()));
                }
            }
            i = j;
            text_start = i;
            if closing {
                toks.push(Tok::Close(name));
            } else {
                let raw = RAW.contains(&name.as_str());
                toks.push(Tok::Open {
                    name: name.clone(),
                    attrs,
                });
                if raw {
                    // Contenido sin analizar hasta el cierre correspondiente.
                    let lower = src[i..].to_ascii_lowercase();
                    let end = lower.find(&format!("</{name}")).map_or(b.len(), |e| i + e);
                    i = end;
                    text_start = i;
                }
            }
            continue;
        } else {
            i += 1;
            continue;
        }
        text_start = i;
    }
    flush(&mut toks, text_start, b.len());
    toks
}

/// Filas de la primera tabla del documento, con el texto visible de cada celda.
pub(crate) fn first_table(src: &str) -> Option<Vec<Vec<String>>> {
    let mut depth = 0;
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut cell: Option<String> = None;
    let mut skip: Option<&str> = None;
    for tok in tokenize(src) {
        match tok {
            Tok::Open { name, .. }
                if skip.is_none()
                    && matches!(name.as_str(), "head" | "title" | "script" | "style") =>
            {
                skip = Some(match name.as_str() {
                    "head" => "head",
                    "title" => "title",
                    "script" => "script",
                    _ => "style",
                });
            }
            Tok::Close(name) if skip == Some(name.as_str()) => skip = None,
            _ if skip.is_some() => {}
            Tok::Open { name, .. } => match name.as_str() {
                "table" => depth += 1,
                "tr" if depth == 1 => rows.push(Vec::new()),
                "td" | "th" if depth == 1 => cell = Some(String::new()),
                "br" if depth >= 1 => {
                    if let Some(c) = cell.as_mut() {
                        c.push('\n');
                    }
                }
                _ => {}
            },
            Tok::Close(name) => match name.as_str() {
                "table" => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(rows);
                    }
                }
                "td" | "th" if depth == 1 => {
                    if let (Some(c), Some(row)) = (cell.take(), rows.last_mut()) {
                        row.push(c.trim().to_string());
                    }
                }
                _ => {}
            },
            Tok::Text(t) => {
                if let Some(c) = cell.as_mut() {
                    let t = html_escape::decode_html_entities(&t);
                    let mut last_space = c.is_empty() || c.ends_with([' ', '\n']);
                    for ch in t.chars() {
                        if ch.is_whitespace() && ch != '\u{a0}' {
                            if !last_space {
                                c.push(' ');
                            }
                            last_space = true;
                        } else {
                            c.push(if ch == '\u{a0}' { ' ' } else { ch });
                            last_space = false;
                        }
                    }
                }
            }
        }
    }
    if depth > 0 {
        Some(rows)
    } else {
        None
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Mode {
    Text,
    Markdown,
}

struct Render {
    mode: Mode,
    out: String,
    skip: Option<(String, usize)>,
    pre: usize,
    code: usize,
    lists: Vec<(bool, u32)>,
    hrefs: Vec<String>,
    quotes: Vec<usize>,
    skip_next_newline: bool,
}

fn ensure_newline(o: &mut String) {
    if !o.is_empty() && !o.ends_with('\n') {
        while o.ends_with(' ') {
            o.pop();
        }
        o.push('\n');
    }
}

fn ensure_blank(o: &mut String) {
    ensure_newline(o);
    if !o.is_empty() && !o.ends_with("\n\n") {
        o.push('\n');
    }
}

fn attr<'a>(attrs: &'a [(String, String)], k: &str) -> &'a str {
    attrs
        .iter()
        .find(|(n, _)| n == k)
        .map_or("", |(_, v)| v.as_str())
}

fn safe_href(h: &str) -> bool {
    let u: String = h
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_lowercase();
    !h.is_empty()
        && !["javascript:", "vbscript:", "data:"]
            .iter()
            .any(|p| u.starts_with(p))
}

const PARA: &[&str] = &[
    "p",
    "pre",
    "blockquote",
    "table",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
];
const LINE: &[&str] = &[
    "div",
    "section",
    "article",
    "header",
    "footer",
    "main",
    "nav",
    "aside",
    "li",
    "tr",
    "dl",
    "dt",
    "dd",
    "figure",
    "figcaption",
    "form",
    "address",
    "details",
    "summary",
    "thead",
    "tbody",
    "tfoot",
    "body",
    "html",
];

impl Render {
    fn md(&self) -> bool {
        self.mode == Mode::Markdown
    }

    fn at_line_start(&self) -> bool {
        self.out.is_empty() || self.out.ends_with('\n')
    }

    fn text(&mut self, raw: &str) {
        let s = html_escape::decode_html_entities(raw);
        let s = s.as_ref();
        if self.pre > 0 {
            let s = if self.skip_next_newline {
                s.strip_prefix("\r\n")
                    .or_else(|| s.strip_prefix('\n'))
                    .unwrap_or(s)
            } else {
                s
            };
            self.skip_next_newline = false;
            self.out.push_str(&s.replace("\r\n", "\n"));
            return;
        }
        for c in s.chars() {
            if c == '\u{a0}' {
                self.out.push(' ');
            } else if c.is_whitespace() {
                if !self.at_line_start() && !self.out.ends_with(' ') {
                    self.out.push(' ');
                }
            } else {
                if self.md()
                    && self.code == 0
                    && matches!(c, '\\' | '*' | '_' | '`' | '[' | ']' | '<')
                {
                    self.out.push('\\');
                }
                self.out.push(c);
            }
        }
    }

    fn open(&mut self, name: &str, attrs: &[(String, String)]) {
        let md = self.md();
        match name {
            "head" | "title" | "template" | "script" | "style" => {
                self.skip = Some((name.to_string(), 1));
            }
            "br" => {
                if !self.at_line_start() {
                    self.out.push_str(if md { "  \n" } else { "\n" });
                }
            }
            "hr" => {
                ensure_blank(&mut self.out);
                self.out.push_str(if md { "---\n\n" } else { "----\n\n" });
            }
            "img" => {
                let alt = attr(attrs, "alt").to_string();
                let src = attr(attrs, "src");
                if md && safe_href(src) {
                    self.out.push_str(&format!("![{alt}]({src})"));
                } else {
                    self.out.push_str(&alt);
                }
            }
            "ul" | "ol" => {
                if self.lists.is_empty() {
                    ensure_blank(&mut self.out);
                } else {
                    ensure_newline(&mut self.out);
                }
                let start = attr(attrs, "start").parse().unwrap_or(1);
                self.lists.push((name == "ol", start));
            }
            "li" => {
                ensure_newline(&mut self.out);
                self.out
                    .push_str(&"  ".repeat(self.lists.len().saturating_sub(1)));
                match self.lists.last_mut() {
                    Some((true, n)) => {
                        self.out.push_str(&format!("{n}. "));
                        *n += 1;
                    }
                    _ => self.out.push_str("- "),
                }
            }
            "pre" => {
                ensure_blank(&mut self.out);
                if md {
                    self.out.push_str("```\n");
                }
                self.pre += 1;
                self.skip_next_newline = true;
            }
            "blockquote" => {
                ensure_blank(&mut self.out);
                self.quotes.push(self.out.len());
            }
            "code" | "tt" | "kbd" if self.pre == 0 => {
                if md {
                    self.out.push('`');
                }
                self.code += 1;
            }
            "strong" | "b" if md => self.out.push_str("**"),
            "em" | "i" if md => self.out.push('*'),
            "del" | "s" | "strike" if md => self.out.push_str("~~"),
            "a" => {
                self.hrefs.push(attr(attrs, "href").to_string());
                if md {
                    self.out.push('[');
                }
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                ensure_blank(&mut self.out);
                if md {
                    let level = (name.as_bytes()[1] - b'0') as usize;
                    self.out.push_str(&"#".repeat(level));
                    self.out.push(' ');
                }
            }
            n if PARA.contains(&n) => ensure_blank(&mut self.out),
            n if LINE.contains(&n) => ensure_newline(&mut self.out),
            _ => {}
        }
    }

    fn close(&mut self, name: &str) {
        let md = self.md();
        match name {
            "ul" | "ol" => {
                self.lists.pop();
                if self.lists.is_empty() {
                    ensure_blank(&mut self.out);
                }
            }
            "pre" => {
                if self.pre > 0 {
                    self.pre -= 1;
                }
                ensure_newline(&mut self.out);
                if md {
                    self.out.push_str("```\n");
                }
                ensure_blank(&mut self.out);
            }
            "blockquote" => {
                ensure_newline(&mut self.out);
                if let Some(start) = self.quotes.pop() {
                    if md && start <= self.out.len() {
                        let quoted: String = self.out[start..]
                            .lines()
                            .map(|l| {
                                if l.is_empty() {
                                    ">\n".to_string()
                                } else {
                                    format!("> {l}\n")
                                }
                            })
                            .collect();
                        self.out.truncate(start);
                        self.out.push_str(&quoted);
                    }
                }
                ensure_blank(&mut self.out);
            }
            "code" | "tt" | "kbd" if self.code > 0 => {
                self.code -= 1;
                if md {
                    self.out.push('`');
                }
            }
            "strong" | "b" if md => self.out.push_str("**"),
            "em" | "i" if md => self.out.push('*'),
            "del" | "s" | "strike" if md => self.out.push_str("~~"),
            "a" => {
                let href = self.hrefs.pop().unwrap_or_default();
                if md && safe_href(&href) {
                    self.out.push_str(&format!("]({href})"));
                } else if md {
                    self.out.push(']');
                }
            }
            "td" | "th" => self.out.push_str(if md { " | " } else { "\t" }),
            "tr" => {
                while self.out.ends_with(' ') || self.out.ends_with('|') || self.out.ends_with('\t')
                {
                    self.out.pop();
                }
                ensure_newline(&mut self.out);
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => ensure_blank(&mut self.out),
            n if PARA.contains(&n) => ensure_blank(&mut self.out),
            n if LINE.contains(&n) => ensure_newline(&mut self.out),
            _ => {}
        }
    }
}

fn render(src: &str, mode: Mode) -> String {
    let mut r = Render {
        mode,
        out: String::new(),
        skip: None,
        pre: 0,
        code: 0,
        lists: Vec::new(),
        hrefs: Vec::new(),
        quotes: Vec::new(),
        skip_next_newline: false,
    };
    for tok in tokenize(src) {
        if let Some((name, depth)) = r.skip.as_mut() {
            match &tok {
                Tok::Open { name: n, .. } if n == name => *depth += 1,
                Tok::Close(n) if n == name => {
                    *depth -= 1;
                    if *depth == 0 {
                        r.skip = None;
                    }
                }
                _ => {}
            }
            continue;
        }
        match tok {
            Tok::Text(t) => r.text(&t),
            Tok::Open { name, attrs } => {
                r.open(&name, &attrs);
                if VOID.contains(&name.as_str()) && r.skip.is_none() {
                    // Las etiquetas vacías no tienen cierre.
                }
            }
            Tok::Close(name) => {
                if !VOID.contains(&name.as_str()) {
                    r.close(&name);
                }
            }
        }
    }
    // Normaliza: sin espacios finales de línea y como máximo una línea en blanco seguida.
    let mut result = String::with_capacity(r.out.len());
    let mut blank = 0;
    for line in r.out.split('\n') {
        let l = if line.ends_with("  ") && r.mode == Mode::Markdown && !line.trim().is_empty() {
            line
        } else {
            line.trim_end()
        };
        if l.is_empty() {
            blank += 1;
            if blank > 1 || result.is_empty() {
                continue;
            }
        } else {
            blank = 0;
        }
        result.push_str(l);
        result.push('\n');
    }
    let t = result.trim_end().len();
    result.truncate(t);
    if !result.is_empty() {
        result.push('\n');
    }
    result
}

fn read_all(input: &mut dyn BufRead) -> Result<String> {
    let mut s = String::new();
    input.read_to_string(&mut s)?;
    Ok(s)
}

/// HTML → TXT: texto visible con párrafos, listas y tablas simples.
pub struct HtmlToTxt;

impl Converter for HtmlToTxt {
    fn input_format(&self) -> Format {
        Format::Html
    }
    fn output_format(&self) -> Format {
        Format::Txt
    }
    fn loss(&self) -> Loss {
        Loss::Possible("se pierden el diseño, los estilos, los enlaces y las imágenes")
    }
    fn convert(&self, input: &mut dyn BufRead, out: &mut dyn Write, _opts: &Options) -> Result<()> {
        out.write_all(render(&read_all(input)?, Mode::Text).as_bytes())?;
        Ok(())
    }
}

/// HTML → Markdown: títulos, énfasis, enlaces, listas y bloques de código.
pub struct HtmlToMarkdown;

impl Converter for HtmlToMarkdown {
    fn input_format(&self) -> Format {
        Format::Html
    }
    fn output_format(&self) -> Format {
        Format::Markdown
    }
    fn loss(&self) -> Loss {
        Loss::Possible("se pierden los estilos y las tablas pasan a filas de texto")
    }
    fn convert(&self, input: &mut dyn BufRead, out: &mut dyn Write, _opts: &Options) -> Result<()> {
        out.write_all(render(&read_all(input)?, Mode::Markdown).as_bytes())?;
        Ok(())
    }
}

/// Primera tabla de un HTML → CSV o TSV.
pub struct HtmlTableToTable {
    to: Format,
}

impl HtmlTableToTable {
    pub fn new(to: Format) -> Self {
        Self { to }
    }
}

impl Converter for HtmlTableToTable {
    fn options(&self) -> &'static [onwc_core::OptionSpec] {
        onwc_core::csv_options(Format::Html, self.to)
    }
    fn input_format(&self) -> Format {
        Format::Html
    }
    fn output_format(&self) -> Format {
        self.to
    }
    fn chainable(&self) -> bool {
        false
    }
    fn loss(&self) -> Loss {
        Loss::Possible("solo se extrae la primera tabla; se pierde el resto del documento")
    }
    fn convert(&self, input: &mut dyn BufRead, out: &mut dyn Write, opts: &Options) -> Result<()> {
        let rows = first_table(&read_all(input)?)
            .ok_or_else(|| onwc_core::Error::Invalid("el HTML no contiene ninguna tabla".into()))?;
        crate::table::write_rows(self.to, &rows, out, opts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run_str;

    const DOC: &str = r#"<!DOCTYPE html><html><head><title>No sale</title>
<style>p{color:red}</style></head><body>
<h1>Hola &ntilde;and&uacute;</h1>
<p>Un <b>texto</b> con <a href="http://x.org/a?b=1&amp;c=2">enlace</a> y <code>codigo</code>.<br>Otra   línea</p>
<script>alert("no")</script>
<ul><li>uno</li><li>dos<ul><li>sub</li></ul></li></ul>
<ol><li>a</li><li>b</li></ol>
<pre>
  x = 1
  y = 2</pre>
<blockquote><p>cita</p></blockquote>
<table><tr><th>a</th><th>b</th></tr><tr><td>1</td><td>2</td></tr></table>
<!-- comentario -->
<p>5 &lt; 6 &amp; &euro;</p>
</body></html>"#;

    #[test]
    fn html_a_txt() {
        assert_eq!(
            run_str(&HtmlToTxt, DOC),
            "Hola ñandú\n\nUn texto con enlace y codigo.\nOtra línea\n\n- uno\n- dos\n  - sub\n\n\
             1. a\n2. b\n\n  x = 1\n  y = 2\n\ncita\n\na\tb\n1\t2\n\n5 < 6 & €\n"
        );
    }

    #[test]
    fn html_a_markdown() {
        let md = run_str(&HtmlToMarkdown, DOC);
        assert!(md.starts_with("# Hola ñandú\n\nUn **texto** con [enlace](http://x.org/a?b=1&c=2) y `codigo`.  \nOtra línea\n"));
        assert!(md.contains("- dos\n  - sub\n"));
        assert!(md.contains("```\n  x = 1\n  y = 2\n```\n"));
        assert!(md.contains("> cita\n"));
        assert!(!md.contains("No sale") && !md.contains("alert"));
        assert!(md.ends_with("5 \\< 6 & €\n"));
    }

    #[test]
    fn primera_tabla() {
        let t = first_table("<p>x</p><table><tr><th>a</th><th>b&amp;c</th></tr><tr><td>1<br>2</td><td> <i>x</i>  y </td></tr></table><table><tr><td>otra</td></tr></table>").unwrap();
        assert_eq!(t, vec![vec!["a", "b&c"], vec!["1\n2", "x y"]]);
        assert!(first_table("<p>nada</p>").is_none());
        let csv = run_str(
            &HtmlTableToTable::new(Format::Csv),
            "<table><tr><td>a,b</td><td>c</td></tr></table>",
        );
        assert_eq!(csv, "\"a,b\",c\n");
    }

    #[test]
    fn enlaces_peligrosos_se_descartan() {
        let md = run_str(&HtmlToMarkdown, r#"<a href="JavaScript:alert(1)">x</a>"#);
        assert_eq!(md, "[x]\n");
    }

    #[test]
    fn html_roto_no_falla() {
        for s in [
            "<",
            "<p",
            "<a href=\"x",
            "<!--",
            "<script>sin cierre",
            "</p></div>texto",
            "a < b",
        ] {
            let _ = run_str(&HtmlToTxt, s);
            let _ = run_str(&HtmlToMarkdown, s);
        }
        assert_eq!(run_str(&HtmlToTxt, "a < b"), "a < b\n");
    }
}
