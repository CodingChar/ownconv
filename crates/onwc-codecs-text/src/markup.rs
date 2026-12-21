//! TXT ↔ Markdown ↔ HTML.
use onwc_core::{Converter, Format, Loss, Options, Result};
use pulldown_cmark::{html, CowStr, Event, Options as MdOptions, Parser, Tag, TagEnd};
use std::io::{BufRead, Write};

/// TXT → Markdown: conserva los párrafos y los saltos de línea internos.
/// Las marcas ya escritas (`#`, `-`, `[x](y)`) se reconocen como Markdown.
pub struct TxtToMarkdown;

impl Converter for TxtToMarkdown {
    fn input_format(&self) -> Format {
        Format::Txt
    }
    fn output_format(&self) -> Format {
        Format::Markdown
    }
    fn convert(&self, input: &mut dyn BufRead, out: &mut dyn Write, _opts: &Options) -> Result<()> {
        let mut prev: Option<String> = None;
        let mut line = String::new();
        loop {
            line.clear();
            let n = input.read_line(&mut line)?;
            let cur = line.trim_end_matches(['\n', '\r']);
            if let Some(p) = prev.take() {
                let hard = n > 0 && !p.trim().is_empty() && !cur.trim().is_empty();
                out.write_all(p.as_bytes())?;
                out.write_all(if hard && !p.ends_with("  ") {
                    b"  \n"
                } else {
                    b"\n"
                })?;
            }
            if n == 0 {
                return Ok(());
            }
            prev = Some(cur.to_string());
        }
    }
}

fn read_all(input: &mut dyn BufRead) -> Result<String> {
    let mut s = String::new();
    input.read_to_string(&mut s)?;
    Ok(s)
}

fn ensure_newline(out: &mut String) {
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
}

fn ensure_blank(out: &mut String) {
    ensure_newline(out);
    if !out.is_empty() && !out.ends_with("\n\n") {
        out.push('\n');
    }
}

/// Markdown → TXT: solo el contenido visible, sin marcas.
pub struct MarkdownToTxt;

impl Converter for MarkdownToTxt {
    fn input_format(&self) -> Format {
        Format::Markdown
    }
    fn output_format(&self) -> Format {
        Format::Txt
    }
    fn loss(&self) -> Loss {
        Loss::Possible("se pierden el formato, los enlaces y las imágenes")
    }
    fn convert(&self, input: &mut dyn BufRead, out: &mut dyn Write, _opts: &Options) -> Result<()> {
        let src = read_all(input)?;
        let mut o = String::new();
        let mut lists: Vec<Option<u64>> = Vec::new();
        for ev in Parser::new_ext(&src, parser_options()) {
            let sep = |o: &mut String, lists: &Vec<Option<u64>>| {
                if lists.is_empty() {
                    ensure_blank(o)
                } else {
                    ensure_newline(o)
                }
            };
            match ev {
                Event::Text(t) | Event::Code(t) => o.push_str(&t),
                Event::SoftBreak | Event::HardBreak => o.push('\n'),
                Event::Rule => {
                    sep(&mut o, &lists);
                    o.push_str("----");
                }
                Event::TaskListMarker(done) => o.push_str(if done { "[x] " } else { "[ ] " }),
                Event::Start(tag) => match tag {
                    Tag::List(start) => {
                        sep(&mut o, &lists);
                        lists.push(start);
                    }
                    Tag::Item => {
                        ensure_newline(&mut o);
                        o.push_str(&"  ".repeat(lists.len().saturating_sub(1)));
                        match lists.last_mut() {
                            Some(Some(n)) => {
                                o.push_str(&format!("{n}. "));
                                *n += 1;
                            }
                            _ => o.push_str("- "),
                        }
                    }
                    Tag::Paragraph
                    | Tag::Heading { .. }
                    | Tag::BlockQuote(_)
                    | Tag::CodeBlock(_)
                    | Tag::Table(_) => sep(&mut o, &lists),
                    Tag::TableHead | Tag::TableRow => ensure_newline(&mut o),
                    _ => {}
                },
                Event::End(end) => match end {
                    TagEnd::List(_) => {
                        lists.pop();
                    }
                    TagEnd::TableCell => o.push('\t'),
                    TagEnd::TableHead | TagEnd::TableRow => {
                        while o.ends_with('\t') {
                            o.pop();
                        }
                        o.push('\n');
                    }
                    TagEnd::CodeBlock => ensure_newline(&mut o),
                    _ => {}
                },
                _ => {}
            }
        }
        let trimmed = o.trim_end();
        if !trimmed.is_empty() {
            out.write_all(trimmed.as_bytes())?;
            out.write_all(b"\n")?;
        }
        Ok(())
    }
}

pub fn parser_options() -> MdOptions {
    MdOptions::ENABLE_TABLES
        | MdOptions::ENABLE_STRIKETHROUGH
        | MdOptions::ENABLE_TASKLISTS
        | MdOptions::ENABLE_FOOTNOTES
}

fn page(title: &str, body: &str) -> String {
    format!(
        "<!DOCTYPE html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n<title>{}</title>\n\
         </head>\n<body>\n{body}</body>\n</html>\n",
        html_escape::encode_text(title)
    )
}

fn unsafe_url(url: &str) -> bool {
    let u: String = url
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_lowercase();
    ["javascript:", "vbscript:", "data:"]
        .iter()
        .any(|p| u.starts_with(p))
}

/// Markdown → HTML. El HTML en bruto se muestra como texto y los enlaces
/// `javascript:` se anulan, de modo que abrir el resultado nunca ejecuta código.
pub struct MarkdownToHtml;

impl Converter for MarkdownToHtml {
    fn input_format(&self) -> Format {
        Format::Markdown
    }
    fn output_format(&self) -> Format {
        Format::Html
    }
    fn convert(&self, input: &mut dyn BufRead, out: &mut dyn Write, _opts: &Options) -> Result<()> {
        let src = read_all(input)?;
        let mut title = String::new();
        let mut in_h = false;
        let events: Vec<Event> = Parser::new_ext(&src, parser_options())
            .map(|ev| match ev {
                Event::Html(h) | Event::InlineHtml(h) => Event::Text(h),
                Event::Start(Tag::Link {
                    link_type,
                    dest_url,
                    title,
                    id,
                }) => {
                    let dest_url = if unsafe_url(&dest_url) {
                        CowStr::from("")
                    } else {
                        dest_url
                    };
                    Event::Start(Tag::Link {
                        link_type,
                        dest_url,
                        title,
                        id,
                    })
                }
                Event::Start(Tag::Image {
                    link_type,
                    dest_url,
                    title,
                    id,
                }) => {
                    let dest_url = if unsafe_url(&dest_url) {
                        CowStr::from("")
                    } else {
                        dest_url
                    };
                    Event::Start(Tag::Image {
                        link_type,
                        dest_url,
                        title,
                        id,
                    })
                }
                other => other,
            })
            .inspect(|ev| match ev {
                Event::Start(Tag::Heading { .. }) if title.is_empty() => in_h = true,
                Event::End(TagEnd::Heading(_)) => in_h = false,
                Event::Text(t) | Event::Code(t) if in_h => title.push_str(t),
                _ => {}
            })
            .collect();
        let mut body = String::new();
        html::push_html(&mut body, events.into_iter());
        let title = if title.is_empty() {
            "Documento"
        } else {
            title.as_str()
        };
        out.write_all(page(title, &body).as_bytes())?;
        Ok(())
    }
}

/// Primera tabla de un Markdown → CSV o TSV.
pub struct MarkdownTableToTable {
    to: Format,
}

impl MarkdownTableToTable {
    pub fn new(to: Format) -> Self {
        Self { to }
    }
}

impl Converter for MarkdownTableToTable {
    fn options(&self) -> &'static [onwc_core::OptionSpec] {
        onwc_core::csv_options(Format::Markdown, self.to)
    }
    fn input_format(&self) -> Format {
        Format::Markdown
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
        let src = read_all(input)?;
        let mut rows: Vec<Vec<String>> = Vec::new();
        let (mut in_table, mut done) = (false, false);
        for ev in Parser::new_ext(&src, parser_options()) {
            if done {
                break;
            }
            match ev {
                Event::Start(Tag::Table(_)) => in_table = true,
                Event::End(TagEnd::Table) => done = in_table,
                Event::Start(Tag::TableHead | Tag::TableRow) if in_table => rows.push(Vec::new()),
                Event::Start(Tag::TableCell) if in_table => {
                    if let Some(r) = rows.last_mut() {
                        r.push(String::new());
                    }
                }
                Event::Text(t) | Event::Code(t) if in_table => {
                    if let Some(c) = rows.last_mut().and_then(|r| r.last_mut()) {
                        c.push_str(&t);
                    }
                }
                Event::InlineHtml(h) | Event::Html(h)
                    if in_table
                        && h.trim_start_matches('<')
                            .to_ascii_lowercase()
                            .starts_with("br") =>
                {
                    if let Some(c) = rows.last_mut().and_then(|r| r.last_mut()) {
                        c.push('\n');
                    }
                }
                _ => {}
            }
        }
        if !done {
            return Err(onwc_core::Error::Invalid(
                "el Markdown no contiene ninguna tabla".into(),
            ));
        }
        crate::table::write_rows(self.to, &rows, out, opts)
    }
}

/// TXT → HTML: párrafos separados por líneas en blanco y `<br>` internos.
pub struct TxtToHtml;

impl Converter for TxtToHtml {
    fn input_format(&self) -> Format {
        Format::Txt
    }
    fn output_format(&self) -> Format {
        Format::Html
    }
    fn convert(&self, input: &mut dyn BufRead, out: &mut dyn Write, _opts: &Options) -> Result<()> {
        let src = read_all(input)?;
        let mut body = String::new();
        let mut para: Vec<&str> = Vec::new();
        let mut title = None;
        let flush = |para: &mut Vec<&str>, body: &mut String| {
            if para.is_empty() {
                return;
            }
            let lines: Vec<_> = para
                .iter()
                .map(|l| html_escape::encode_text(l.trim_end()))
                .collect();
            body.push_str(&format!("<p>{}</p>\n", lines.join("<br>\n")));
            para.clear();
        };
        for line in src.lines() {
            if line.trim().is_empty() {
                flush(&mut para, &mut body);
            } else {
                title.get_or_insert_with(|| line.trim().chars().take(80).collect::<String>());
                para.push(line);
            }
        }
        flush(&mut para, &mut body);
        out.write_all(page(title.as_deref().unwrap_or("Documento"), &body).as_bytes())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run_str;

    #[test]
    fn txt_a_markdown_conserva_saltos() {
        assert_eq!(
            run_str(&TxtToMarkdown, "uno\ndos\n\ntres\n"),
            "uno  \ndos\n\ntres\n"
        );
        assert_eq!(run_str(&TxtToMarkdown, "sin final"), "sin final\n");
        assert_eq!(run_str(&TxtToMarkdown, "a\r\nb\r\n"), "a  \nb\n");
    }

    #[test]
    fn markdown_a_txt_visible() {
        let md = "# Título\n\nHola **mundo** y [enlace](http://x).\n\n- uno\n- dos\n  - sub\n\n1. a\n2. b\n\n```\ncódigo\n```\n";
        assert_eq!(
            run_str(&MarkdownToTxt, md),
            "Título\n\nHola mundo y enlace.\n\n- uno\n- dos\n  - sub\n\n1. a\n2. b\n\ncódigo\n"
        );
        let t = run_str(&MarkdownToTxt, "| a | b |\n| - | - |\n| 1 | 2 |\n");
        assert_eq!(t, "a\tb\n1\t2\n");
    }

    #[test]
    fn markdown_a_html_es_seguro() {
        let h = run_str(
            &MarkdownToHtml,
            "# Hola ñ\n\n<script>alert(1)</script>\n\n[x](javascript:alert(1))\n",
        );
        assert!(h.contains("<title>Hola ñ</title>"));
        assert!(!h.contains("<script>"));
        assert!(h.contains("&lt;script&gt;"));
        assert!(!h.contains("javascript:"));
    }

    #[test]
    fn tabla_markdown_a_csv_ida_y_vuelta() {
        use crate::table::TableToMarkdown;
        let csv = "a,b\nx|y,\"l1\nl2\"\n1,\n";
        let md = run_str(&TableToMarkdown::new(Format::Csv), csv);
        assert_eq!(run_str(&MarkdownTableToTable::new(Format::Csv), &md), csv);
    }

    #[test]
    fn txt_a_html_escapa_y_separa() {
        let h = run_str(&TxtToHtml, "a <b>\nsegunda\n\n\nc & d\n");
        assert!(h.contains("<p>a &lt;b&gt;<br>\nsegunda</p>\n<p>c &amp; d</p>"));
    }
}
