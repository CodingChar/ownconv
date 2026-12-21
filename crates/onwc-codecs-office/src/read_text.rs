//! TXT, Markdown y HTML → modelo de documento.
use crate::model::*;
use onwc_codecs_text::htmltok::{tokenize, Tok};
use pulldown_cmark::{Event, Parser, Tag};

pub fn from_txt(src: &str) -> Document {
    let mut blocks = Vec::new();
    let mut para: Vec<Inline> = Vec::new();
    for line in src.lines() {
        if line.trim().is_empty() {
            if !para.is_empty() {
                blocks.push(Block::Para(std::mem::take(&mut para)));
            }
        } else {
            if !para.is_empty() {
                para.push(Inline::Break);
            }
            para.push(Inline::Text(line.trim_end().to_string()));
        }
    }
    if !para.is_empty() {
        blocks.push(Block::Para(para));
    }
    Document { blocks }
}

// ---------------------------------------------------------------- Markdown

enum Kind {
    Root,
    Para,
    Head(u8),
    Quote,
    List(bool, u32),
    Item,
    Code,
    Table,
    Row,
    Cell,
    Bold,
    Italic,
    Strike,
    Link(String),
}

struct Frame {
    kind: Kind,
    blocks: Vec<Block>,
    inl: Vec<Inline>,
    items: Vec<Vec<Block>>,
    rows: Vec<Vec<Vec<Inline>>>,
    row: Vec<Vec<Inline>>,
    text: String,
}

impl Frame {
    fn new(kind: Kind) -> Self {
        Self {
            kind,
            blocks: vec![],
            inl: vec![],
            items: vec![],
            rows: vec![],
            row: vec![],
            text: String::new(),
        }
    }
    /// Texto suelto (listas compactas) pasa a ser un párrafo.
    fn flush(&mut self) {
        if !self.inl.is_empty() {
            self.blocks.push(Block::Para(std::mem::take(&mut self.inl)));
        }
    }
}

pub fn from_markdown(src: &str) -> Document {
    let mut st: Vec<Frame> = vec![Frame::new(Kind::Root)];
    for ev in Parser::new_ext(src, onwc_codecs_text::markdown_options()) {
        match ev {
            Event::Start(tag) => {
                if let Some(top) = st.last_mut() {
                    if !matches!(
                        tag,
                        Tag::Emphasis
                            | Tag::Strong
                            | Tag::Strikethrough
                            | Tag::Link { .. }
                            | Tag::Image { .. }
                    ) {
                        top.flush();
                    }
                }
                let k = match tag {
                    Tag::Paragraph => Kind::Para,
                    Tag::Heading { level, .. } => Kind::Head(level as u8),
                    Tag::BlockQuote(_) => Kind::Quote,
                    Tag::List(s) => Kind::List(s.is_some(), s.unwrap_or(1) as u32),
                    Tag::Item => Kind::Item,
                    Tag::CodeBlock(_) => Kind::Code,
                    Tag::Table(_) => Kind::Table,
                    Tag::TableHead | Tag::TableRow => Kind::Row,
                    Tag::TableCell => Kind::Cell,
                    Tag::Emphasis => Kind::Italic,
                    Tag::Strong => Kind::Bold,
                    Tag::Strikethrough => Kind::Strike,
                    Tag::Link { dest_url, .. } => Kind::Link(dest_url.to_string()),
                    Tag::Image { .. } => Kind::Italic,
                    _ => Kind::Quote, // contenedores no modelados: su contenido se conserva
                };
                st.push(Frame::new(k));
            }
            Event::End(_) => {
                if st.len() < 2 {
                    continue;
                }
                let mut f = st.pop().unwrap();
                if matches!(f.kind, Kind::Quote | Kind::Item) {
                    f.flush();
                }
                let parent = st.last_mut().unwrap();
                match f.kind {
                    Kind::Para => parent.blocks.push(Block::Para(f.inl)),
                    Kind::Head(n) => parent.blocks.push(Block::Heading(n, f.inl)),
                    Kind::Quote => parent.blocks.push(Block::Quote(f.blocks)),
                    Kind::List(ordered, start) => parent.blocks.push(Block::List {
                        ordered,
                        start,
                        items: f.items,
                    }),
                    Kind::Item => parent.items.push(f.blocks),
                    Kind::Code => parent
                        .blocks
                        .push(Block::Code(f.text.trim_end_matches('\n').to_string())),
                    Kind::Table => parent.blocks.push(Block::Table(f.rows)),
                    Kind::Row => parent.rows.push(f.row),
                    Kind::Cell => parent.row.push(f.inl),
                    Kind::Bold => parent.inl.push(Inline::Bold(f.inl)),
                    Kind::Italic => parent.inl.push(Inline::Italic(f.inl)),
                    Kind::Strike => parent.inl.push(Inline::Strike(f.inl)),
                    Kind::Link(url) => {
                        if safe_url(&url) {
                            parent.inl.push(Inline::Link {
                                url,
                                children: f.inl,
                            })
                        } else {
                            parent.inl.extend(f.inl)
                        }
                    }
                    Kind::Root => {}
                }
            }
            Event::Text(t) => {
                let top = st.last_mut().unwrap();
                if matches!(top.kind, Kind::Code) {
                    top.text.push_str(&t);
                } else {
                    top.inl.push(Inline::Text(t.to_string()));
                }
            }
            Event::Code(t) => st.last_mut().unwrap().inl.push(Inline::Code(t.to_string())),
            Event::SoftBreak => st.last_mut().unwrap().inl.push(Inline::Text(" ".into())),
            Event::HardBreak => st.last_mut().unwrap().inl.push(Inline::Break),
            Event::Rule => {
                let top = st.last_mut().unwrap();
                top.flush();
                top.blocks.push(Block::Rule);
            }
            Event::TaskListMarker(done) => st
                .last_mut()
                .unwrap()
                .inl
                .push(Inline::Text(if done { "☑ " } else { "☐ " }.into())),
            Event::Html(h) | Event::InlineHtml(h) => {
                let l = h.trim().to_ascii_lowercase();
                if l.starts_with("<br") {
                    st.last_mut().unwrap().inl.push(Inline::Break);
                } else {
                    // El HTML en bruto se conserva como texto literal.
                    st.last_mut().unwrap().inl.push(Inline::Text(h.to_string()));
                }
            }
            _ => {}
        }
    }
    let mut root = st.swap_remove(0);
    root.flush();
    Document {
        blocks: root.blocks,
    }
    .tidy()
}

// -------------------------------------------------------------------- HTML

const INLINE_FLOW: &[&str] = &[
    "a", "b", "strong", "i", "em", "u", "code", "tt", "kbd", "samp", "span", "del", "s", "strike",
    "small", "big", "sup", "sub", "mark", "abbr", "cite", "q", "font", "label", "var", "time",
];

struct Html<'a> {
    toks: &'a [Tok],
    pos: usize,
}

fn attr<'a>(attrs: &'a [(String, String)], k: &str) -> &'a str {
    attrs
        .iter()
        .find(|(n, _)| n == k)
        .map_or("", |(_, v)| v.as_str())
}

fn collapse(raw: &str, prev_space: bool) -> String {
    let s = html_escape::decode_html_entities(raw);
    let mut out = String::with_capacity(s.len());
    let mut last = prev_space;
    for c in s.chars() {
        if c == '\u{a0}' {
            out.push(' ');
            last = false;
        } else if c.is_whitespace() {
            if !last {
                out.push(' ');
            }
            last = true;
        } else {
            out.push(c);
            last = false;
        }
    }
    out
}

impl Html<'_> {
    fn ends_space(inl: &[Inline]) -> bool {
        match inl.last() {
            None | Some(Inline::Break) => true,
            Some(Inline::Text(t)) => t.ends_with(' '),
            _ => false,
        }
    }

    /// Texto y formato en línea hasta el cierre de `stop`.
    fn inline(&mut self, stop: &str) -> Vec<Inline> {
        let mut out = Vec::new();
        let mut depth = 0usize;
        while self.pos < self.toks.len() {
            let tok = &self.toks[self.pos];
            self.pos += 1;
            match tok {
                Tok::Text(t) => {
                    let s = collapse(t, Self::ends_space(&out));
                    if !s.is_empty() {
                        out.push(Inline::Text(s));
                    }
                }
                Tok::Close(n) if n == stop => {
                    if depth == 0 {
                        return out;
                    }
                    depth -= 1;
                }
                Tok::Close(_) => {}
                Tok::Open { name, attrs } => {
                    if name == stop {
                        depth += 1;
                    }
                    match name.as_str() {
                        "br" => out.push(Inline::Break),
                        "img" => {
                            let alt = attr(attrs, "alt");
                            if !alt.is_empty() {
                                out.push(Inline::Text(alt.to_string()));
                            }
                        }
                        "script" | "style" => self.skip(name),
                        "b" | "strong" => out.push(Inline::Bold(self.inline(name))),
                        "i" | "em" | "cite" | "var" => out.push(Inline::Italic(self.inline(name))),
                        "del" | "s" | "strike" => out.push(Inline::Strike(self.inline(name))),
                        "code" | "tt" | "kbd" | "samp" => {
                            let c = self.inline(name);
                            out.push(Inline::Code(plain(&c)));
                        }
                        "a" => {
                            let url = attr(attrs, "href").to_string();
                            let c = self.inline(name);
                            if safe_url(&url) {
                                out.push(Inline::Link { url, children: c });
                            } else {
                                out.extend(c);
                            }
                        }
                        n if INLINE_FLOW.contains(&n) => out.extend(self.inline(n)),
                        _ => {}
                    }
                }
            }
        }
        out
    }

    fn skip(&mut self, name: &str) {
        let mut depth = 1;
        while self.pos < self.toks.len() && depth > 0 {
            match &self.toks[self.pos] {
                Tok::Open { name: n, .. } if n == name => depth += 1,
                Tok::Close(n) if n == name => depth -= 1,
                _ => {}
            }
            self.pos += 1;
        }
    }

    fn raw_text(&mut self, stop: &str) -> String {
        let mut s = String::new();
        while self.pos < self.toks.len() {
            match &self.toks[self.pos] {
                Tok::Close(n) if n == stop => {
                    self.pos += 1;
                    break;
                }
                Tok::Text(t) => s.push_str(&html_escape::decode_html_entities(t)),
                Tok::Open { name, .. } if name == "br" => s.push('\n'),
                _ => {}
            }
            self.pos += 1;
        }
        s.strip_prefix('\n')
            .unwrap_or(&s)
            .trim_end_matches('\n')
            .to_string()
    }

    fn table(&mut self) -> Block {
        let mut rows: Vec<Vec<Vec<Inline>>> = Vec::new();
        let mut depth = 1;
        while self.pos < self.toks.len() {
            let tok = &self.toks[self.pos];
            self.pos += 1;
            match tok {
                Tok::Open { name, .. } => match name.as_str() {
                    "table" => depth += 1,
                    "tr" => rows.push(Vec::new()),
                    "td" | "th" => {
                        let c = self.inline(name);
                        if let Some(r) = rows.last_mut() {
                            r.push(c);
                        } else {
                            rows.push(vec![c]);
                        }
                    }
                    _ => {}
                },
                Tok::Close(n) if n == "table" => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
        Block::Table(rows)
    }

    /// Bloques hasta el cierre de `stop` (o el final del documento).
    fn blocks(&mut self, stop: Option<&str>) -> Vec<Block> {
        let mut out = Vec::new();
        let mut inl: Vec<Inline> = Vec::new();
        let mut depth = 0usize;
        macro_rules! flush {
            () => {
                if !inl.is_empty() {
                    out.push(Block::Para(std::mem::take(&mut inl)));
                }
            };
        }
        while self.pos < self.toks.len() {
            let tok = &self.toks[self.pos];
            self.pos += 1;
            match tok {
                Tok::Text(t) => {
                    let s = collapse(t, Self::ends_space(&inl));
                    if !s.is_empty() {
                        inl.push(Inline::Text(s));
                    }
                }
                Tok::Close(n) => {
                    if Some(n.as_str()) == stop {
                        if depth == 0 {
                            flush!();
                            return out;
                        }
                        depth -= 1;
                    }
                    if !INLINE_FLOW.contains(&n.as_str()) {
                        flush!();
                    }
                }
                Tok::Open { name, attrs } => {
                    if Some(name.as_str()) == stop {
                        depth += 1;
                    }
                    let n = name.as_str();
                    match n {
                        "head" | "title" | "script" | "style" | "template" => self.skip(n),
                        "br" => inl.push(Inline::Break),
                        "img" => {
                            let alt = attr(attrs, "alt");
                            if !alt.is_empty() {
                                inl.push(Inline::Text(alt.to_string()));
                            }
                        }
                        "hr" => {
                            flush!();
                            out.push(Block::Rule);
                        }
                        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                            flush!();
                            let c = self.inline(n);
                            out.push(Block::Heading(n.as_bytes()[1] - b'0', c));
                        }
                        "p" => {
                            flush!();
                            let c = self.inline("p");
                            out.push(Block::Para(c));
                        }
                        "pre" => {
                            flush!();
                            out.push(Block::Code(self.raw_text("pre")));
                        }
                        "blockquote" => {
                            flush!();
                            let b = self.blocks(Some("blockquote"));
                            out.push(Block::Quote(b));
                        }
                        "ul" | "ol" => {
                            flush!();
                            let start = attr(attrs, "start").parse().unwrap_or(1);
                            let mut items = Vec::new();
                            // Hijos directos: <li>; el resto se ignora.
                            let mut d = 0usize;
                            while self.pos < self.toks.len() {
                                let t = &self.toks[self.pos];
                                self.pos += 1;
                                match t {
                                    Tok::Open { name: m, .. } if m == "li" && d == 0 => {
                                        items.push(self.blocks(Some("li")))
                                    }
                                    Tok::Open { name: m, .. } if m == n => d += 1,
                                    Tok::Close(m) if m == n => {
                                        if d == 0 {
                                            break;
                                        }
                                        d -= 1;
                                    }
                                    _ => {}
                                }
                            }
                            out.push(Block::List {
                                ordered: n == "ol",
                                start,
                                items,
                            });
                        }
                        "table" => {
                            flush!();
                            out.push(self.table());
                        }
                        "b" | "strong" => inl.push(Inline::Bold(self.inline(n))),
                        "i" | "em" | "cite" | "var" => inl.push(Inline::Italic(self.inline(n))),
                        "del" | "s" | "strike" => inl.push(Inline::Strike(self.inline(n))),
                        "code" | "tt" | "kbd" | "samp" => {
                            let c = self.inline(n);
                            inl.push(Inline::Code(plain(&c)));
                        }
                        "a" => {
                            let url = attr(attrs, "href").to_string();
                            let c = self.inline("a");
                            if safe_url(&url) {
                                inl.push(Inline::Link { url, children: c });
                            } else {
                                inl.extend(c);
                            }
                        }
                        m if INLINE_FLOW.contains(&m) => inl.extend(self.inline(m)),
                        _ => flush!(), // contenedores transparentes: div, section, ...
                    }
                }
            }
        }
        flush!();
        out
    }
}

pub fn from_html(src: &str) -> Document {
    let toks = tokenize(src);
    let mut p = Html {
        toks: &toks,
        pos: 0,
    };
    Document {
        blocks: p.blocks(None),
    }
    .tidy()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_a_modelo() {
        let d = from_markdown("# T\n\nHola **negrita** y [l](http://x)\n\n- a\n- b\n\n1. uno\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n```\ncod\n```\n");
        assert_eq!(d.blocks.len(), 6);
        assert!(matches!(&d.blocks[0], Block::Heading(1, _)));
        let Block::List {
            ordered: false,
            items,
            ..
        } = &d.blocks[2]
        else {
            panic!()
        };
        assert_eq!(items.len(), 2);
        let Block::Table(rows) = &d.blocks[4] else {
            panic!()
        };
        assert_eq!(rows.len(), 2);
        assert_eq!(d.blocks[5], Block::Code("cod".into()));
    }

    #[test]
    fn html_a_modelo() {
        let d = from_html("<h2>T</h2><div>suelto <b>x</b></div><ul><li>a<ul><li>b</li></ul></li></ul><pre>\nx\n y</pre><a href=\"javascript:1\">z</a>");
        assert!(matches!(&d.blocks[0], Block::Heading(2, _)));
        assert_eq!(
            d.blocks[1],
            Block::Para(vec![
                Inline::Text("suelto ".into()),
                Inline::Bold(vec![Inline::Text("x".into())])
            ])
        );
        let Block::List { items, .. } = &d.blocks[2] else {
            panic!()
        };
        assert!(matches!(&items[0][1], Block::List { .. }));
        assert_eq!(d.blocks[3], Block::Code("x\n y".into()));
        assert_eq!(d.blocks[4], Block::Para(vec![Inline::Text("z".into())]));
    }

    #[test]
    fn txt_a_modelo() {
        let d = from_txt("a\nb\n\nc\n");
        assert_eq!(d.blocks.len(), 2);
    }
}
