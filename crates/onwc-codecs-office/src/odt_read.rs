//! ODT → modelo.
use crate::{model::*, xml::*, zipio};
use onwc_core::Result;
use std::collections::HashMap;

#[derive(Default, Clone, Copy)]
struct TextProps {
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
}

#[derive(Default)]
struct Styles {
    text: HashMap<String, TextProps>,
    parent: HashMap<String, String>,
    /// Estilos de lista → ¿ordenada?
    ordered: HashMap<String, bool>,
    starts: HashMap<String, u32>,
}

fn is_mono(attrs: &[(String, String)]) -> bool {
    attr(attrs, "style:font-name")
        .or(attr(attrs, "fo:font-family"))
        .map(|f| {
            let f = f.to_lowercase();
            ["mono", "courier", "consolas"]
                .iter()
                .any(|m| f.contains(m))
        })
        .unwrap_or(false)
}

fn parse_styles(bytes: &[u8], s: &mut Styles) -> Result<()> {
    let mut cur: Option<String> = None;
    let mut list: Option<String> = None;
    for ev in parse(bytes)? {
        match ev {
            Ev::Start(n, a) => match n.as_str() {
                "style:style" => {
                    cur = attr(&a, "style:name").map(str::to_string);
                    if let (Some(c), Some(p)) = (&cur, attr(&a, "style:parent-style-name")) {
                        s.parent.insert(c.clone(), p.to_string());
                    }
                }
                "style:text-properties" => {
                    if let Some(c) = &cur {
                        let e = s.text.entry(c.clone()).or_default();
                        e.bold |= attr(&a, "fo:font-weight") == Some("bold");
                        e.italic |= attr(&a, "fo:font-style") == Some("italic");
                        e.strike |=
                            attr(&a, "style:text-line-through-style").is_some_and(|v| v != "none");
                        e.code |= is_mono(&a);
                    }
                }
                "text:list-style" => list = attr(&a, "style:name").map(str::to_string),
                "text:list-level-style-number" => {
                    if let Some(l) = &list {
                        s.ordered.entry(l.clone()).or_insert(true);
                        if let Some(v) = attr(&a, "text:start-value").and_then(|v| v.parse().ok()) {
                            s.starts.entry(l.clone()).or_insert(v);
                        }
                    }
                }
                "text:list-level-style-bullet" | "text:list-level-style-image" => {
                    if let Some(l) = &list {
                        s.ordered.entry(l.clone()).or_insert(false);
                    }
                }
                _ => {}
            },
            Ev::End(n) => match n.as_str() {
                "style:style" => cur = None,
                "text:list-style" => list = None,
                _ => {}
            },
            _ => {}
        }
    }
    Ok(())
}

fn props_of(s: &Styles, name: &str) -> TextProps {
    let mut p = TextProps::default();
    let mut cur = Some(name.to_string());
    for _ in 0..8 {
        let Some(n) = cur else { break };
        if let Some(t) = s.text.get(&n) {
            p.bold |= t.bold;
            p.italic |= t.italic;
            p.strike |= t.strike;
            p.code |= t.code;
        }
        cur = s.parent.get(&n).cloned();
    }
    p
}

fn chain_has(s: &Styles, name: &str, words: &[&str]) -> bool {
    let mut cur = Some(name.to_string());
    for _ in 0..8 {
        let Some(n) = cur else { break };
        let l = n.to_lowercase();
        if words.iter().any(|w| l.contains(w)) {
            return true;
        }
        cur = s.parent.get(&n).cloned();
    }
    false
}

enum Frame {
    /// Texto en línea: párrafo, encabezado, celda o enlace.
    Inl {
        kind: Inl,
        inl: Vec<Inline>,
    },
    List {
        ordered: bool,
        items: Vec<Vec<Block>>,
        start: u32,
    },
    Item {
        blocks: Vec<Block>,
        start: Option<u32>,
    },
    Table {
        rows: Vec<Vec<Vec<Inline>>>,
        row: Vec<Vec<Inline>>,
    },
    Skip(String, usize),
}

enum Inl {
    Para(String),
    Head(u8),
    Cell,
    Span(TextProps),
    Link(String),
    Note,
}

pub fn read(bytes: Vec<u8>) -> Result<Document> {
    let mut z = zipio::open(bytes)?;
    let content = zipio::entry(&mut z, "content.xml")?
        .ok_or_else(|| onwc_core::Error::Invalid("el ODT no contiene content.xml".into()))?;
    let mut styles = Styles::default();
    if let Some(b) = zipio::entry(&mut z, "styles.xml")? {
        parse_styles(&b, &mut styles)?;
    }
    parse_styles(&content, &mut styles)?;

    let mut blocks: Vec<Block> = Vec::new();
    let mut code: Vec<String> = Vec::new();
    let mut st: Vec<Frame> = Vec::new();

    // Añade un bloque al contenedor actual (elemento de lista o raíz).
    fn emit(st: &mut [Frame], blocks: &mut Vec<Block>, b: Block) {
        for f in st.iter_mut().rev() {
            match f {
                Frame::Item { blocks: bl, .. } => return bl.push(b),
                Frame::Inl { .. } | Frame::Table { .. } | Frame::List { .. } | Frame::Skip(..) => {}
            }
        }
        blocks.push(b);
    }
    fn push_inl(st: &mut [Frame], i: Inline) {
        if let Some(Frame::Inl { inl, .. }) = st.last_mut() {
            inl.push(i);
        }
    }
    fn in_note(st: &[Frame]) -> bool {
        st.iter().any(|f| {
            matches!(
                f,
                Frame::Inl {
                    kind: Inl::Note,
                    ..
                }
            )
        })
    }

    for ev in parse(&content)? {
        if let Some(Frame::Skip(name, depth)) = st.last_mut() {
            match &ev {
                Ev::Start(n, _) if n == name => *depth += 1,
                Ev::End(n) if n == name => {
                    *depth -= 1;
                    if *depth == 0 {
                        st.pop();
                    }
                }
                _ => {}
            }
            continue;
        }
        match ev {
            Ev::Start(n, a) => match n.as_str() {
                "text:p" | "text:h" => {
                    let style = attr(&a, "text:style-name").unwrap_or("").to_string();
                    let kind = if n == "text:h" {
                        Inl::Head(
                            attr(&a, "text:outline-level")
                                .and_then(|v| v.parse().ok())
                                .unwrap_or(1),
                        )
                    } else {
                        Inl::Para(style)
                    };
                    st.push(Frame::Inl {
                        kind,
                        inl: Vec::new(),
                    });
                }
                "text:span" => {
                    let p = props_of(&styles, attr(&a, "text:style-name").unwrap_or(""));
                    st.push(Frame::Inl {
                        kind: Inl::Span(p),
                        inl: Vec::new(),
                    });
                }
                "text:a" => {
                    let url = attr(&a, "xlink:href").unwrap_or("").to_string();
                    st.push(Frame::Inl {
                        kind: Inl::Link(url),
                        inl: Vec::new(),
                    });
                }
                "text:note" => st.push(Frame::Inl {
                    kind: Inl::Note,
                    inl: Vec::new(),
                }),
                "table:table-cell" | "table:covered-table-cell" => st.push(Frame::Inl {
                    kind: Inl::Cell,
                    inl: Vec::new(),
                }),
                "text:line-break" => push_inl(&mut st, Inline::Break),
                "text:tab" => push_inl(&mut st, Inline::Text("\t".into())),
                "text:s" => {
                    let c: usize = attr(&a, "text:c").and_then(|v| v.parse().ok()).unwrap_or(1);
                    push_inl(&mut st, Inline::Text(" ".repeat(c.min(1000))))
                }
                "text:list" => {
                    let sn = attr(&a, "text:style-name");
                    let ordered = sn
                        .and_then(|s| styles.ordered.get(s))
                        .copied()
                        .unwrap_or(false);
                    let start = sn.and_then(|s| styles.starts.get(s)).copied().unwrap_or(1);
                    st.push(Frame::List {
                        ordered,
                        items: Vec::new(),
                        start,
                    });
                }
                "text:list-item" | "text:list-header" => st.push(Frame::Item {
                    blocks: Vec::new(),
                    start: attr(&a, "text:start-value").and_then(|v| v.parse().ok()),
                }),
                "table:table" => st.push(Frame::Table {
                    rows: Vec::new(),
                    row: Vec::new(),
                }),
                "draw:image" | "draw:object" | "office:annotation" | "text:bookmark" => {}
                "text:tracked-changes"
                | "office:scripts"
                | "office:font-face-decls"
                | "office:automatic-styles" => st.push(Frame::Skip(n.clone(), 1)),
                _ => {}
            },
            Ev::Text(t) => {
                if let Some(Frame::Inl { kind, inl }) = st.last_mut() {
                    if !matches!(kind, Inl::Note) {
                        inl.push(Inline::Text(t));
                    }
                }
            }
            Ev::End(n) => match n.as_str() {
                "text:span" | "text:a" | "text:note" => {
                    if let Some(Frame::Inl { kind, inl }) = st.pop() {
                        let note = matches!(kind, Inl::Note);
                        let item = match kind {
                            Inl::Span(p) if p.code => Some(Inline::Code(plain(&inl))),
                            Inl::Span(p) => {
                                let mut x = inl;
                                if p.strike {
                                    x = vec![Inline::Strike(x)];
                                }
                                if p.italic {
                                    x = vec![Inline::Italic(x)];
                                }
                                if p.bold {
                                    x = vec![Inline::Bold(x)];
                                }
                                for i in x {
                                    push_inl(&mut st, i);
                                }
                                None
                            }
                            Inl::Link(url) if safe_url(&url) => {
                                Some(Inline::Link { url, children: inl })
                            }
                            Inl::Link(_) => {
                                for i in inl {
                                    push_inl(&mut st, i);
                                }
                                None
                            }
                            _ => None,
                        };
                        if let (Some(i), false) = (item, note) {
                            push_inl(&mut st, i);
                        }
                    }
                }
                "text:p" | "text:h" => {
                    let Some(Frame::Inl { kind, inl }) = st.pop() else {
                        continue;
                    };
                    // Los párrafos dentro de una celda o nota se aplanan.
                    if let Some(Frame::Inl {
                        kind: Inl::Cell,
                        inl: cell,
                    }) = st.last_mut()
                    {
                        if !cell.is_empty() {
                            cell.push(Inline::Break);
                        }
                        cell.extend(inl);
                        continue;
                    }
                    if in_note(&st) {
                        continue;
                    }
                    match kind {
                        Inl::Head(l) => {
                            flush_code(&mut code, &mut st, &mut blocks);
                            emit(&mut st, &mut blocks, Block::Heading(l.clamp(1, 6), inl));
                        }
                        Inl::Para(style) => {
                            if chain_has(&styles, &style, &["preformatted", "source_20", "code"]) {
                                code.push(plain(&inl));
                                continue;
                            }
                            flush_code(&mut code, &mut st, &mut blocks);
                            let b = if chain_has(&styles, &style, &["quotation", "block_20_quote"])
                            {
                                Block::Quote(vec![Block::Para(inl)])
                            } else if chain_has(&styles, &style, &["horizontal_20_line"])
                                && plain(&inl).is_empty()
                            {
                                Block::Rule
                            } else {
                                Block::Para(inl)
                            };
                            emit(&mut st, &mut blocks, b);
                        }
                        _ => {}
                    }
                }
                "table:table-cell" | "table:covered-table-cell" => {
                    if let Some(Frame::Inl {
                        kind: Inl::Cell,
                        inl,
                    }) = st.pop()
                    {
                        if let Some(Frame::Table { row, .. }) = st.last_mut() {
                            row.push(inl);
                        }
                    }
                }
                "table:table-row" => {
                    if let Some(Frame::Table { rows, row }) = st.last_mut() {
                        rows.push(std::mem::take(row));
                    }
                }
                "table:table" => {
                    if let Some(Frame::Table { rows, .. }) = st.pop() {
                        flush_code(&mut code, &mut st, &mut blocks);
                        // Tabla anidada en una celda: se aplana a texto.
                        if let Some(Frame::Inl {
                            kind: Inl::Cell,
                            inl,
                        }) = st.last_mut()
                        {
                            for r in rows {
                                if !inl.is_empty() {
                                    inl.push(Inline::Break);
                                }
                                inl.push(Inline::Text(
                                    r.iter().map(|c| plain(c)).collect::<Vec<_>>().join(" | "),
                                ));
                            }
                        } else {
                            emit(&mut st, &mut blocks, Block::Table(rows));
                        }
                    }
                }
                "text:list-item" | "text:list-header" => {
                    if let Some(Frame::Item { blocks: bl, start }) = st.pop() {
                        if let Some(Frame::List {
                            items, start: s, ..
                        }) = st.last_mut()
                        {
                            if items.is_empty() {
                                if let Some(v) = start {
                                    *s = v;
                                }
                            }
                            items.push(bl);
                        }
                    }
                }
                "text:list" => {
                    if let Some(Frame::List {
                        ordered,
                        items,
                        start,
                    }) = st.pop()
                    {
                        flush_code(&mut code, &mut st, &mut blocks);
                        emit(
                            &mut st,
                            &mut blocks,
                            Block::List {
                                ordered,
                                start,
                                items,
                            },
                        );
                    }
                }
                _ => {}
            },
        }
    }
    flush_code(&mut code, &mut st, &mut blocks);
    Ok(Document { blocks }.tidy())
}

fn flush_code(code: &mut Vec<String>, st: &mut [Frame], blocks: &mut Vec<Block>) {
    if code.is_empty() {
        return;
    }
    let b = Block::Code(std::mem::take(code).join("\n"));
    for f in st.iter_mut().rev() {
        if let Frame::Item { blocks: bl, .. } = f {
            return bl.push(b);
        }
    }
    blocks.push(b);
}
