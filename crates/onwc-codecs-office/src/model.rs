//! Modelo común de documentos de texto. Cada formato solo necesita un lector
//! y un escritor de este modelo, no una conversión por cada pareja.

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Document {
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Heading(u8, Vec<Inline>),
    Para(Vec<Inline>),
    List {
        ordered: bool,
        start: u32,
        items: Vec<Vec<Block>>,
    },
    Code(String),
    Quote(Vec<Block>),
    /// Filas de celdas; la primera fila es el encabezado.
    Table(Vec<Vec<Vec<Inline>>>),
    Rule,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Inline {
    Text(String),
    Bold(Vec<Inline>),
    Italic(Vec<Inline>),
    Strike(Vec<Inline>),
    Code(String),
    Link { url: String, children: Vec<Inline> },
    Break,
}

pub fn plain(inl: &[Inline]) -> String {
    let mut s = String::new();
    for i in inl {
        match i {
            Inline::Text(t) | Inline::Code(t) => s.push_str(t),
            Inline::Bold(c) | Inline::Italic(c) | Inline::Strike(c) => s.push_str(&plain(c)),
            Inline::Link { children, .. } => s.push_str(&plain(children)),
            Inline::Break => s.push('\n'),
        }
    }
    s
}

/// Los enlaces con esquemas que ejecutan código se anulan en todo el modelo.
pub fn safe_url(url: &str) -> bool {
    let u: String = url
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_lowercase();
    !u.is_empty()
        && !["javascript:", "vbscript:", "data:"]
            .iter()
            .any(|p| u.starts_with(p))
}

fn trim_edges(inl: &mut Vec<Inline>) {
    while matches!(inl.first(), Some(Inline::Break)) {
        inl.remove(0);
    }
    while matches!(inl.last(), Some(Inline::Break)) {
        inl.pop();
    }
    if let Some(Inline::Text(t)) = inl.first_mut() {
        *t = t.trim_start().to_string();
    }
    if let Some(Inline::Text(t)) = inl.last_mut() {
        *t = t.trim_end().to_string();
    }
}

fn is_blank(inl: &[Inline]) -> bool {
    inl.iter().all(|i| match i {
        Inline::Text(t) => t.trim().is_empty(),
        Inline::Break => true,
        Inline::Bold(c) | Inline::Italic(c) | Inline::Strike(c) => is_blank(c),
        Inline::Link { children, .. } => is_blank(children),
        Inline::Code(t) => t.trim().is_empty(),
    })
}

/// Une textos contiguos y quita huecos en los bordes de los párrafos.
pub fn merge_inlines(inl: Vec<Inline>) -> Vec<Inline> {
    let mut out: Vec<Inline> = Vec::with_capacity(inl.len());
    for i in inl {
        let i = match i {
            Inline::Bold(c) => Inline::Bold(merge_inlines(c)),
            Inline::Italic(c) => Inline::Italic(merge_inlines(c)),
            Inline::Strike(c) => Inline::Strike(merge_inlines(c)),
            Inline::Link { url, children } => Inline::Link {
                url,
                children: merge_inlines(children),
            },
            other => other,
        };
        match (out.last_mut(), i) {
            (Some(Inline::Text(a)), Inline::Text(b)) => a.push_str(&b),
            (Some(Inline::Code(a)), Inline::Code(b)) => a.push_str(&b),
            (_, i) => out.push(i),
        }
    }
    out
}

impl Document {
    /// Limpia el resultado de un lector: sin párrafos vacíos y con bordes recortados.
    pub fn tidy(mut self) -> Self {
        self.blocks = tidy_blocks(self.blocks);
        self
    }
}

/// Un párrafo formado solo por código en línea (con espacios sueltos) es una línea de bloque de código.
fn code_line(inl: &[Inline]) -> Option<String> {
    let merged = merge_inlines(inl.to_vec());
    let mut has_code = false;
    for i in &merged {
        match i {
            Inline::Code(_) => has_code = true,
            Inline::Text(t) if t.trim().is_empty() => {}
            _ => return None,
        }
    }
    has_code.then(|| plain(&merged))
}

fn unwrap_bold(inl: Vec<Inline>) -> Vec<Inline> {
    match <[Inline; 1]>::try_from(inl) {
        Ok([Inline::Bold(inner)]) => inner,
        Ok(one) => one.into(),
        Err(many) => many,
    }
}

fn tidy_blocks(blocks: Vec<Block>) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::with_capacity(blocks.len());
    for b in blocks {
        if let Block::Para(i) = &b {
            if let Some(line) = code_line(i) {
                match out.last_mut() {
                    Some(Block::Code(c)) => {
                        c.push('\n');
                        c.push_str(&line);
                    }
                    _ => out.push(Block::Code(line)),
                }
                continue;
            }
        }
        match b {
            Block::Para(i) => {
                let mut i = merge_inlines(i);
                trim_edges(&mut i);
                if !is_blank(&i) {
                    out.push(Block::Para(i));
                }
            }
            Block::Heading(n, i) => {
                let mut i = unwrap_bold(merge_inlines(i));
                trim_edges(&mut i);
                if !is_blank(&i) {
                    out.push(Block::Heading(n.clamp(1, 6), i));
                }
            }
            Block::List {
                ordered,
                start,
                items,
            } => {
                let mut merged: Vec<Vec<Block>> = Vec::new();
                for item in items.into_iter().map(tidy_blocks).filter(|i| !i.is_empty()) {
                    // Un elemento que solo contiene una sublista pertenece al elemento anterior.
                    match (merged.last_mut(), item.as_slice()) {
                        (Some(prev), [Block::List { .. }]) => prev.extend(item),
                        _ => merged.push(item),
                    }
                }
                let items = merged;
                if items.is_empty() {
                    continue;
                }
                // Una lista cuyo único elemento es otra lista es una sublista de la anterior.
                if let ([only], Some(Block::List { items: prev, .. })) =
                    (items.as_slice(), out.last_mut())
                {
                    if let [Block::List { .. }] = only.as_slice() {
                        if let Some(last) = prev.last_mut() {
                            last.extend(only.clone());
                            continue;
                        }
                    }
                }
                out.push(Block::List {
                    ordered,
                    start,
                    items,
                });
            }
            Block::Quote(c) => {
                let c = tidy_blocks(c);
                if !c.is_empty() {
                    out.push(Block::Quote(c));
                }
            }
            Block::Table(rows) => {
                let rows: Vec<Vec<Vec<Inline>>> = rows
                    .into_iter()
                    .map(|r| {
                        r.into_iter()
                            .map(|c| {
                                let mut c = merge_inlines(c);
                                trim_edges(&mut c);
                                c
                            })
                            .collect()
                    })
                    .filter(|r: &Vec<_>| !r.is_empty())
                    .collect();
                let mut rows = rows;
                // Si toda la primera fila está en negrita, es el estilo del encabezado.
                if rows.first().is_some_and(|r| {
                    !r.is_empty() && r.iter().all(|c| matches!(c.as_slice(), [Inline::Bold(_)]))
                }) {
                    rows[0] = std::mem::take(&mut rows[0])
                        .into_iter()
                        .map(unwrap_bold)
                        .collect();
                }
                if !rows.is_empty() {
                    out.push(Block::Table(rows));
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// Elimina caracteres que no son válidos en XML 1.0.
pub fn xml_clean(s: &str) -> String {
    s.chars()
        .filter(|&c| {
            matches!(c, '\t' | '\n' | '\r') || (c >= ' ' && c != '\u{FFFE}' && c != '\u{FFFF}')
        })
        .collect()
}
