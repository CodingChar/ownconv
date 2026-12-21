//! Modelo de documento → TXT, Markdown y HTML.
use crate::model::*;

// -------------------------------------------------------------------- TXT

fn txt_inl(inl: &[Inline], out: &mut String) {
    for i in inl {
        match i {
            Inline::Text(t) | Inline::Code(t) => out.push_str(t),
            Inline::Bold(c) | Inline::Italic(c) | Inline::Strike(c) => txt_inl(c, out),
            Inline::Link { children, .. } => txt_inl(children, out),
            Inline::Break => out.push('\n'),
        }
    }
}

fn txt_blocks(blocks: &[Block], depth: usize, out: &mut String) {
    for (n, b) in blocks.iter().enumerate() {
        if n > 0 && !out.ends_with("\n\n") {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            if depth == 0 || !matches!(b, Block::List { .. }) {
                out.push('\n');
            }
        }
        match b {
            Block::Heading(_, i) | Block::Para(i) => {
                txt_inl(i, out);
                out.push('\n');
            }
            Block::Code(c) => {
                out.push_str(c);
                out.push('\n');
            }
            Block::Quote(c) => txt_blocks(c, depth, out),
            Block::Rule => out.push_str("----\n"),
            Block::Table(rows) => {
                for r in rows {
                    let cells: Vec<String> = r
                        .iter()
                        .map(|c| {
                            let mut s = String::new();
                            txt_inl(c, &mut s);
                            s.replace('\n', " ")
                        })
                        .collect();
                    out.push_str(&cells.join("\t"));
                    out.push('\n');
                }
            }
            Block::List {
                ordered,
                start,
                items,
            } => {
                for (k, item) in items.iter().enumerate() {
                    let marker = if *ordered {
                        format!("{}. ", *start as usize + k)
                    } else {
                        "- ".into()
                    };
                    out.push_str(&"  ".repeat(depth));
                    out.push_str(&marker);
                    let mut inner = String::new();
                    txt_blocks(item, depth + 1, &mut inner);
                    let inner = inner.trim_end();
                    // La primera línea va tras el marcador; el resto ya lleva sangría
                    // si es una lista anidada, o se sangra aquí.
                    let mut lines = inner.lines();
                    if let Some(f) = lines.next() {
                        out.push_str(f.trim_start());
                    }
                    out.push('\n');
                    for l in lines {
                        if !l.starts_with("  ") && !l.is_empty() {
                            out.push_str(&" ".repeat(marker.len() + depth * 2));
                        }
                        out.push_str(l);
                        out.push('\n');
                    }
                }
            }
        }
    }
}

pub fn to_txt(doc: &Document) -> String {
    let mut s = String::new();
    txt_blocks(&doc.blocks, 0, &mut s);
    let t = s.trim_end().len();
    s.truncate(t);
    if !s.is_empty() {
        s.push('\n');
    }
    s
}

// --------------------------------------------------------------- Markdown

fn md_escape(t: &str) -> String {
    let mut s = String::with_capacity(t.len());
    for c in t.chars() {
        if matches!(c, '\\' | '*' | '_' | '`' | '[' | ']' | '<' | '|') {
            s.push('\\');
        }
        s.push(c);
    }
    s
}

fn md_inl(inl: &[Inline], out: &mut String) {
    for i in inl {
        match i {
            Inline::Text(t) => out.push_str(&md_escape(t)),
            Inline::Code(t) => {
                let fence = if t.contains('`') { "``" } else { "`" };
                let pad = if t.starts_with('`') || t.ends_with('`') {
                    " "
                } else {
                    ""
                };
                out.push_str(&format!("{fence}{pad}{t}{pad}{fence}"));
            }
            Inline::Bold(c) => wrap("**", c, out),
            Inline::Italic(c) => wrap("*", c, out),
            Inline::Strike(c) => wrap("~~", c, out),
            Inline::Link { url, children } => {
                out.push('[');
                md_inl(children, out);
                out.push_str(&format!(
                    "]({})",
                    url.replace(' ', "%20").replace(')', "%29")
                ));
            }
            Inline::Break => out.push_str("  \n"),
        }
    }
}

/// El énfasis no puede abrirse o cerrarse junto a un espacio en Markdown.
fn wrap(mark: &str, c: &[Inline], out: &mut String) {
    let mut inner = String::new();
    md_inl(c, &mut inner);
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        out.push_str(&inner);
        return;
    }
    let lead = &inner[..inner.len() - inner.trim_start().len()];
    let trail = &inner[inner.trim_end().len()..];
    out.push_str(lead);
    out.push_str(mark);
    out.push_str(trimmed);
    out.push_str(mark);
    out.push_str(trail);
}

fn md_line_start_escape(s: String) -> String {
    let t = s.trim_start();
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    let needs =
        t.starts_with(['#', '>', '-', '+']) || (digits > 0 && t[digits..].starts_with(['.', ')']));
    if needs {
        let pad = s.len() - t.len();
        format!("{}\\{t}", &s[..pad])
    } else {
        s
    }
}

fn md_blocks(blocks: &[Block], out: &mut String, tight: bool) {
    for (n, b) in blocks.iter().enumerate() {
        let nested = tight
            && matches!(b, Block::List { .. })
            && matches!(blocks[..n].last(), Some(Block::Para(_)));
        if n > 0 && !nested {
            out.push('\n');
        }
        match b {
            Block::Heading(l, i) => {
                out.push_str(&"#".repeat(*l as usize));
                out.push(' ');
                md_inl(i, out);
                out.push('\n');
            }
            Block::Para(i) => {
                let mut s = String::new();
                md_inl(i, &mut s);
                out.push_str(&md_line_start_escape(s));
                out.push('\n');
            }
            Block::Code(c) => {
                let longest = c.split(|ch| ch != '`').map(str::len).max().unwrap_or(0);
                let fence = "`".repeat((longest + 1).max(3));
                out.push_str(&format!("{fence}\n{c}\n{fence}\n"));
            }
            Block::Quote(c) => {
                let mut inner = String::new();
                md_blocks(c, &mut inner, false);
                for l in inner.trim_end().lines() {
                    out.push_str(&if l.is_empty() {
                        ">\n".to_string()
                    } else {
                        format!("> {l}\n")
                    });
                }
            }
            Block::Rule => out.push_str("---\n"),
            Block::Table(rows) => {
                let width = rows.iter().map(Vec::len).max().unwrap_or(0);
                for (r, row) in rows.iter().enumerate() {
                    out.push('|');
                    for c in 0..width {
                        let mut s = String::new();
                        if let Some(cell) = row.get(c) {
                            md_inl(cell, &mut s);
                        }
                        out.push_str(&format!(
                            " {} |",
                            s.replace("  \n", "<br>").replace('\n', "<br>")
                        ));
                    }
                    out.push('\n');
                    if r == 0 {
                        out.push('|');
                        out.push_str(&" --- |".repeat(width));
                        out.push('\n');
                    }
                }
            }
            Block::List {
                ordered,
                start,
                items,
            } => {
                for (k, item) in items.iter().enumerate() {
                    let marker = if *ordered {
                        format!("{}. ", *start as usize + k)
                    } else {
                        "- ".into()
                    };
                    let mut inner = String::new();
                    md_blocks(item, &mut inner, true);
                    let pad = " ".repeat(marker.len());
                    for (li, l) in inner.trim_end().lines().enumerate() {
                        if li == 0 {
                            out.push_str(&marker);
                        } else if !l.is_empty() {
                            out.push_str(&pad);
                        }
                        out.push_str(l);
                        out.push('\n');
                    }
                }
            }
        }
    }
}

pub fn to_markdown(doc: &Document) -> String {
    let mut s = String::new();
    md_blocks(&doc.blocks, &mut s, false);
    let t = s.trim_end().len();
    s.truncate(t);
    if !s.is_empty() {
        s.push('\n');
    }
    s
}

// ------------------------------------------------------------------- HTML

fn esc(t: &str) -> String {
    html_escape::encode_text(t).into_owned()
}

fn html_inl(inl: &[Inline], out: &mut String) {
    for i in inl {
        match i {
            Inline::Text(t) => out.push_str(&esc(t)),
            Inline::Code(t) => out.push_str(&format!("<code>{}</code>", esc(t))),
            Inline::Bold(c) => tag("strong", c, out),
            Inline::Italic(c) => tag("em", c, out),
            Inline::Strike(c) => tag("del", c, out),
            Inline::Link { url, children } => {
                if safe_url(url) {
                    out.push_str(&format!(
                        "<a href=\"{}\">",
                        html_escape::encode_double_quoted_attribute(url)
                    ));
                    html_inl(children, out);
                    out.push_str("</a>");
                } else {
                    html_inl(children, out);
                }
            }
            Inline::Break => out.push_str("<br>\n"),
        }
    }
}

fn tag(name: &str, c: &[Inline], out: &mut String) {
    out.push_str(&format!("<{name}>"));
    html_inl(c, out);
    out.push_str(&format!("</{name}>"));
}

fn html_blocks(blocks: &[Block], out: &mut String) {
    for b in blocks {
        match b {
            Block::Heading(l, i) => {
                out.push_str(&format!("<h{l}>"));
                html_inl(i, out);
                out.push_str(&format!("</h{l}>\n"));
            }
            Block::Para(i) => {
                out.push_str("<p>");
                html_inl(i, out);
                out.push_str("</p>\n");
            }
            Block::Code(c) => out.push_str(&format!("<pre><code>{}</code></pre>\n", esc(c))),
            Block::Quote(c) => {
                out.push_str("<blockquote>\n");
                html_blocks(c, out);
                out.push_str("</blockquote>\n");
            }
            Block::Rule => out.push_str("<hr>\n"),
            Block::Table(rows) => {
                out.push_str("<table>\n");
                for (r, row) in rows.iter().enumerate() {
                    out.push_str("<tr>");
                    for cell in row {
                        let t = if r == 0 { "th" } else { "td" };
                        out.push_str(&format!("<{t}>"));
                        html_inl(cell, out);
                        out.push_str(&format!("</{t}>"));
                    }
                    out.push_str("</tr>\n");
                }
                out.push_str("</table>\n");
            }
            Block::List {
                ordered,
                start,
                items,
            } => {
                let t = if *ordered { "ol" } else { "ul" };
                if *ordered && *start != 1 {
                    out.push_str(&format!("<ol start=\"{start}\">\n"));
                } else {
                    out.push_str(&format!("<{t}>\n"));
                }
                for item in items {
                    out.push_str("<li>");
                    // Un único párrafo se muestra sin etiqueta <p>.
                    match item.as_slice() {
                        [Block::Para(i)] => html_inl(i, out),
                        _ => {
                            out.push('\n');
                            html_blocks(item, out);
                        }
                    }
                    out.push_str("</li>\n");
                }
                out.push_str(&format!("</{t}>\n"));
            }
        }
    }
}

pub fn to_html(doc: &Document) -> String {
    let title = doc
        .blocks
        .iter()
        .find_map(|b| {
            if let Block::Heading(_, i) = b {
                Some(plain(i))
            } else {
                None
            }
        })
        .unwrap_or_else(|| "Documento".into());
    let mut body = String::new();
    html_blocks(&doc.blocks, &mut body);
    format!(
        "<!DOCTYPE html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n<title>{}</title>\n</head>\n<body>\n{body}</body>\n</html>\n",
        esc(&title)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::read_text::*;

    const MD: &str = "# Título\n\nHola **negrita** y *cursiva* con [enlace](http://x.org).\n\n- uno\n- dos\n  - sub\n\n1. a\n2. b\n\n> cita\n\n```\ncodigo\n```\n\n| a | b |\n| --- | --- |\n| 1 | 2 |\n\n---\n";

    #[test]
    fn markdown_ida_y_vuelta_por_el_modelo() {
        assert_eq!(to_markdown(&from_markdown(MD)), MD);
    }

    #[test]
    fn txt_visible() {
        assert_eq!(
            to_txt(&from_markdown(MD)),
            "Título\n\nHola negrita y cursiva con enlace.\n\n- uno\n- dos\n  - sub\n\n1. a\n2. b\n\ncita\n\ncodigo\n\na\tb\n1\t2\n\n----\n"
        );
    }

    #[test]
    fn html_ida_y_vuelta() {
        let doc = from_markdown(MD);
        let h = to_html(&doc);
        assert!(h.contains("<title>Título</title>") && h.contains("<strong>negrita</strong>"));
        assert_eq!(from_html(&h), doc);
    }

    #[test]
    fn escapes_markdown_en_inicio_de_linea() {
        let d = Document {
            blocks: vec![Block::Para(vec![Inline::Text("# no es título".into())])],
        };
        assert_eq!(to_markdown(&d), "\\# no es título\n");
        assert_eq!(from_markdown(&to_markdown(&d)), d);
    }
}
