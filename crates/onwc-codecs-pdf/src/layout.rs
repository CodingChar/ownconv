//! Maquetación del modelo de documento en páginas PDF.
use crate::fonts::{self, Font};
use crate::writer::{self, Meta, Page};
use onwc_codecs_office::model::*;

#[derive(Clone)]
struct Style {
    font: Font,
    size: f32,
    strike: bool,
    link: Option<String>,
    color: f32, // gris: 0 negro … 1 blanco
}

enum Tok {
    Word(String, Style, f32),
    Space(Style, f32),
    Newline,
}

struct Item {
    text: String,
    style: Style,
    width: f32,
}

struct Line {
    items: Vec<Item>,
    width: f32,
    height: f32,
}

pub struct Config {
    pub landscape: bool,
    pub base_size: f32,
    /// Ancho y alto del papel en vertical, en puntos (1 pt = 1/72 de pulgada).
    pub paper: (f32, f32),
    /// Margen en puntos; sin valor, el predeterminado de cada orientación.
    pub margin: Option<f32>,
}

/// A4 en vertical.
pub const A4: (f32, f32) = (595.28, 841.89);

impl Default for Config {
    fn default() -> Self {
        Self {
            landscape: false,
            base_size: 11.0,
            paper: A4,
            margin: None,
        }
    }
}

fn flatten(inl: &[Inline], base: &Style, out: &mut Vec<Tok>) {
    for i in inl {
        match i {
            Inline::Text(t) => push_text(t, base, out),
            Inline::Code(t) => {
                let s = Style {
                    font: Font::Mono,
                    size: base.size * 0.9,
                    ..base.clone()
                };
                push_text(t, &s, out)
            }
            Inline::Bold(c) => {
                let bold =
                    matches!(base.font, Font::Bold | Font::BoldItalic) || base.font == Font::Bold;
                let italic = matches!(base.font, Font::Italic | Font::BoldItalic);
                let s = if base.font == Font::Mono {
                    base.clone()
                } else {
                    Style {
                        font: Font::with(true, italic),
                        ..base.clone()
                    }
                };
                let _ = bold;
                flatten(c, &s, out)
            }
            Inline::Italic(c) => {
                let bold = matches!(base.font, Font::Bold | Font::BoldItalic);
                let s = if base.font == Font::Mono {
                    base.clone()
                } else {
                    Style {
                        font: Font::with(bold, true),
                        ..base.clone()
                    }
                };
                flatten(c, &s, out)
            }
            Inline::Strike(c) => flatten(
                c,
                &Style {
                    strike: true,
                    ..base.clone()
                },
                out,
            ),
            Inline::Break => out.push(Tok::Newline),
            Inline::Link { url, children } => {
                let s = Style {
                    link: Some(url.clone()),
                    color: 0.0,
                    ..base.clone()
                };
                flatten(children, &s, out)
            }
        }
    }
}

fn push_text(t: &str, st: &Style, out: &mut Vec<Tok>) {
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut Vec<Tok>| {
        if !word.is_empty() {
            let w = fonts::text_width(st.font, word) * st.size;
            out.push(Tok::Word(std::mem::take(word), st.clone(), w));
        }
    };
    for c in t.replace("\r\n", "\n").chars() {
        match c {
            '\n' => {
                flush(&mut word, out);
                out.push(Tok::Newline);
            }
            c if c != '\t' && c.is_control() => {}
            c if !fonts::encodable(c) => word.push('?'),
            '\t' => {
                flush(&mut word, out);
                out.push(Tok::Space(
                    st.clone(),
                    fonts::width(st.font, ' ') as f32 / 1000.0 * st.size * 4.0,
                ));
            }
            ' ' | '\u{a0}' => {
                flush(&mut word, out);
                out.push(Tok::Space(
                    st.clone(),
                    fonts::width(st.font, ' ') as f32 / 1000.0 * st.size,
                ));
            }
            c => word.push(c),
        }
    }
    flush(&mut word, out);
}

/// Ajuste de línea voraz; las palabras más largas que la línea se parten por caracteres.
fn wrap(toks: &[Tok], width: f32, min_height: f32) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    let mut cur = Line {
        items: vec![],
        width: 0.0,
        height: min_height,
    };
    let mut pending_space: Option<(Style, f32)> = None;
    let finish = |cur: &mut Line, lines: &mut Vec<Line>| {
        let done = std::mem::replace(
            cur,
            Line {
                items: vec![],
                width: 0.0,
                height: min_height,
            },
        );
        lines.push(done);
    };
    for t in toks {
        match t {
            Tok::Newline => {
                pending_space = None;
                finish(&mut cur, &mut lines);
            }
            Tok::Space(s, w) => {
                if !cur.items.is_empty() {
                    pending_space = Some((s.clone(), *w));
                }
            }
            Tok::Word(text, s, w) => {
                let sp = pending_space.take();
                let sp_w = sp.as_ref().map_or(0.0, |x| x.1);
                if !cur.items.is_empty() && cur.width + sp_w + w > width {
                    finish(&mut cur, &mut lines);
                } else if let Some((ss, sw)) = sp {
                    cur.items.push(Item {
                        text: " ".into(),
                        style: ss,
                        width: sw,
                    });
                    cur.width += sw;
                }
                if *w <= width {
                    cur.width += w;
                    cur.height = cur.height.max(s.size * 1.35);
                    cur.items.push(Item {
                        text: text.clone(),
                        style: s.clone(),
                        width: *w,
                    });
                } else {
                    // Palabra demasiado larga: se parte por caracteres.
                    for ch in text.chars() {
                        let cw = fonts::width(s.font, ch) as f32 / 1000.0 * s.size;
                        if cur.width + cw > width && !cur.items.is_empty() {
                            finish(&mut cur, &mut lines);
                        }
                        cur.width += cw;
                        cur.height = cur.height.max(s.size * 1.35);
                        cur.items.push(Item {
                            text: ch.to_string(),
                            style: s.clone(),
                            width: cw,
                        });
                    }
                }
            }
        }
    }
    if !cur.items.is_empty() || lines.is_empty() {
        lines.push(cur);
    }
    lines
}

fn one_line_width(toks: &[Tok]) -> f32 {
    let mut best = 0.0f32;
    let mut cur = 0.0;
    for t in toks {
        match t {
            Tok::Word(_, _, w) | Tok::Space(_, w) => cur += w,
            Tok::Newline => {
                best = best.max(cur);
                cur = 0.0;
            }
        }
    }
    best.max(cur)
}

fn longest_word(toks: &[Tok]) -> f32 {
    toks.iter().fold(0.0, |m, t| {
        if let Tok::Word(_, _, w) = t {
            m.max(*w)
        } else {
            m
        }
    })
}

struct Painter {
    pages: Vec<Page>,
    content: String,
    links: Vec<(f32, f32, f32, f32, String)>,
    h: f32,
    margin: f32,
    y: f32,
    marker: Option<(String, f32, Style)>,
    bars: Vec<f32>,
}

impl Painter {
    fn bottom(&self) -> f32 {
        self.margin + 8.0
    }

    fn new_page(&mut self) {
        let page = Page {
            content: std::mem::take(&mut self.content),
            links: std::mem::take(&mut self.links),
        };
        self.pages.push(page);
        self.y = self.h - self.margin;
    }

    fn at_top(&self) -> bool {
        (self.y - (self.h - self.margin)).abs() < 0.01
    }

    fn ensure(&mut self, h: f32) {
        if self.y - h < self.bottom() && !self.at_top() {
            self.new_page();
        }
    }

    fn gray(v: f32) -> String {
        format!("{v:.2} {v:.2} {v:.2}")
    }

    fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, gray: f32) {
        self.content.push_str(&format!(
            "{} rg {x:.2} {y:.2} {w:.2} {h:.2} re f\n",
            Self::gray(gray)
        ));
    }

    fn stroke_rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        self.content.push_str(&format!(
            "0.55 0.55 0.55 RG 0.5 w {x:.2} {y:.2} {w:.2} {h:.2} re S\n"
        ));
    }

    fn hline(&mut self, x1: f32, x2: f32, y: f32, width: f32, gray: f32) {
        self.content.push_str(&format!(
            "{} RG {width:.2} w {x1:.2} {y:.2} m {x2:.2} {y:.2} l S\n",
            Self::gray(gray)
        ));
    }

    /// Dibuja una línea cuyo borde superior está en `top`; devuelve nada.
    fn draw_line_at(&mut self, x: f32, top: f32, line: &Line) {
        let max_size = line
            .items
            .iter()
            .map(|i| i.style.size)
            .fold(0.0, f32::max)
            .max(1.0);
        let base = top - max_size * 0.98 - (line.height - max_size * 1.35) / 2.0;
        let mut cx = x;
        if let Some((m, mx, st)) = self.marker.take() {
            let bytes = fonts::encode(&m);
            self.content.push_str(&format!(
                "BT /{} {:.2} Tf {} rg {:.2} {base:.2} Td <{}> Tj ET\n",
                st.font.resource(),
                st.size,
                Self::gray(st.color),
                mx,
                hex(&bytes)
            ));
        }
        let mut i = 0;
        while i < line.items.len() {
            let it = &line.items[i];
            // Agrupa elementos contiguos con el mismo estilo.
            let mut text = it.text.clone();
            let mut w = it.width;
            let mut j = i + 1;
            while j < line.items.len() && same(&line.items[j].style, &it.style) {
                text.push_str(&line.items[j].text);
                w += line.items[j].width;
                j += 1;
            }
            let st = &it.style;
            let link = st.link.is_some();
            let color = if link {
                "0.02 0.39 0.76".to_string()
            } else {
                Self::gray(st.color)
            };
            self.content.push_str(&format!(
                "BT /{} {:.2} Tf {color} rg {cx:.2} {base:.2} Td <{}> Tj ET\n",
                st.font.resource(),
                st.size,
                hex(&fonts::encode(&text))
            ));
            if st.strike {
                self.hline(cx, cx + w, base + st.size * 0.3, 0.6, st.color);
            }
            if let Some(url) = &st.link {
                self.content.push_str(&format!(
                    "0.02 0.39 0.76 RG 0.5 w {cx:.2} {:.2} m {:.2} {:.2} l S\n",
                    base - 1.5,
                    cx + w,
                    base - 1.5
                ));
                self.links.push((
                    cx,
                    base - st.size * 0.22,
                    cx + w,
                    base + st.size * 0.8,
                    url.clone(),
                ));
            }
            cx += w;
            i = j;
        }
        let bars = self.bars.clone();
        for bx in bars {
            self.fill_rect(bx, top - line.height, 2.0, line.height, 0.75);
        }
    }

    fn lines(&mut self, x: f32, lines: &[Line]) {
        for l in lines {
            self.ensure(l.height);
            let top = self.y;
            self.draw_line_at(x, top, l);
            self.y -= l.height;
        }
    }
}

fn same(a: &Style, b: &Style) -> bool {
    a.font == b.font
        && a.size == b.size
        && a.strike == b.strike
        && a.link == b.link
        && a.color == b.color
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

struct Ctx {
    base: Style,
    depth: usize,
}

fn tokens(inl: &[Inline], st: &Style) -> Vec<Tok> {
    let mut t = Vec::new();
    flatten(inl, st, &mut t);
    t
}

fn block(p: &mut Painter, b: &Block, x: f32, w: f32, cx: &Ctx) {
    let base = &cx.base;
    match b {
        Block::Heading(n, inl) => {
            let size = [22.0, 18.0, 15.0, 13.0, 12.0, 11.0][(*n as usize).clamp(1, 6) - 1]
                * base.size
                / 11.0;
            let st = Style {
                font: Font::Bold,
                size,
                ..base.clone()
            };
            if !p.at_top() {
                p.y -= size * 0.7;
            }
            let lines = wrap(&tokens(inl, &st), w, size * 1.3);
            p.ensure(lines.first().map_or(0.0, |l| l.height) + base.size * 2.7);
            p.lines(x, &lines);
            p.y -= size * 0.3;
        }
        Block::Para(inl) => {
            let lines = wrap(&tokens(inl, base), w, base.size * 1.35);
            p.lines(x, &lines);
            p.y -= if cx.depth == 0 { 6.0 } else { 2.0 };
        }
        Block::Code(code) => {
            let size = base.size * 0.85;
            let st = Style {
                font: Font::Mono,
                size,
                ..base.clone()
            };
            let per = ((w - 8.0) / (size * 0.6)).floor().max(1.0) as usize;
            let lh = size * 1.35;
            let mut all: Vec<String> = Vec::new();
            for l in code.replace("\r\n", "\n").split('\n') {
                let chars: Vec<char> = fonts::clean(&l.replace('\t', "    ")).chars().collect();
                if chars.is_empty() {
                    all.push(String::new());
                }
                for chunk in chars.chunks(per) {
                    all.push(chunk.iter().collect());
                }
            }
            p.y -= 2.0;
            for l in all {
                p.ensure(lh);
                let top = p.y;
                p.fill_rect(x - 2.0, top - lh, w + 4.0, lh, 0.94);
                let line = Line {
                    width: l.chars().count() as f32 * size * 0.6,
                    height: lh,
                    items: vec![Item {
                        width: l.chars().count() as f32 * size * 0.6,
                        text: l,
                        style: st.clone(),
                    }],
                };
                if !line.items[0].text.is_empty() {
                    p.draw_line_at(x + 2.0, top, &line);
                }
                p.y -= lh;
            }
            p.y -= 6.0;
        }
        Block::Quote(inner) => {
            p.bars.push(x + 2.0);
            let st = Style {
                font: Font::Italic,
                color: 0.3,
                ..base.clone()
            };
            let c = Ctx {
                base: st,
                depth: cx.depth,
            };
            for b in inner {
                block(p, b, x + 14.0, w - 14.0, &c);
            }
            p.bars.pop();
        }
        Block::Rule => {
            p.ensure(12.0);
            p.y -= 6.0;
            let y = p.y;
            p.hline(x, x + w, y, 0.8, 0.6);
            p.y -= 6.0;
        }
        Block::List {
            ordered,
            start,
            items,
        } => {
            for (k, item) in items.iter().enumerate() {
                let marker = if *ordered {
                    format!("{}.", *start as usize + k)
                } else if cx.depth == 0 {
                    "•".to_string()
                } else {
                    "–".to_string()
                };
                let mw = fonts::text_width(base.font, &marker) * base.size;
                let indent = (mw + 8.0).max(18.0);
                p.marker = Some((marker, x + indent - mw - 5.0, base.clone()));
                let c = Ctx {
                    base: base.clone(),
                    depth: cx.depth + 1,
                };
                if item.is_empty() {
                    p.ensure(base.size * 1.35);
                    p.marker = None;
                    p.y -= base.size * 1.35;
                }
                for b in item {
                    block(p, b, x + indent, w - indent, &c);
                }
                p.marker = None;
            }
            p.y -= if cx.depth == 0 { 4.0 } else { 0.0 };
        }
        Block::Table(rows) => table(p, rows, x, w, cx),
    }
}

fn table(p: &mut Painter, rows: &[Vec<Vec<Inline>>], x: f32, w: f32, cx: &Ctx) {
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    if cols == 0 {
        return;
    }
    let pad = 4.0;
    let size = if cols > 6 {
        cx.base.size.min(8.5)
    } else {
        cx.base.size.min(10.0)
    };
    let lh = size * 1.35;
    let cells: Vec<Vec<Vec<Tok>>> = rows
        .iter()
        .enumerate()
        .map(|(r, row)| {
            (0..cols)
                .map(|c| {
                    let st = Style {
                        font: if r == 0 { Font::Bold } else { Font::Regular },
                        size,
                        ..cx.base.clone()
                    };
                    row.get(c).map(|i| tokens(i, &st)).unwrap_or_default()
                })
                .collect()
        })
        .collect();
    let mut natural = vec![0.0f32; cols];
    let mut minimum = vec![0.0f32; cols];
    for row in &cells {
        for (c, toks) in row.iter().enumerate() {
            natural[c] = natural[c].max(one_line_width(toks) + 2.0 * pad);
            minimum[c] = minimum[c].max(longest_word(toks) + 2.0 * pad);
        }
    }
    for c in 0..cols {
        minimum[c] = minimum[c].min(natural[c]);
    }
    let widths: Vec<f32> = if natural.iter().sum::<f32>() <= w {
        let scale = w / natural.iter().sum::<f32>();
        natural.iter().map(|n| n * scale).collect()
    } else if minimum.iter().sum::<f32>() >= w {
        let s: f32 = minimum.iter().sum();
        minimum.iter().map(|m| m * w / s).collect()
    } else {
        let spare = w - minimum.iter().sum::<f32>();
        let extra: Vec<f32> = (0..cols).map(|c| natural[c] - minimum[c]).collect();
        let total: f32 = extra.iter().sum::<f32>().max(0.001);
        (0..cols)
            .map(|c| minimum[c] + spare * extra[c] / total)
            .collect()
    };
    let wrapped: Vec<Vec<Vec<Line>>> = cells
        .iter()
        .map(|row| {
            row.iter()
                .enumerate()
                .map(|(c, t)| wrap(t, (widths[c] - 2.0 * pad).max(4.0), lh))
                .collect()
        })
        .collect();

    p.y -= 2.0;
    for (r, row) in wrapped.iter().enumerate() {
        let n = row.iter().map(Vec::len).max().unwrap_or(1);
        let mut start = 0;
        while start < n {
            let room = ((p.y - p.bottom() - 2.0 * pad) / lh).floor() as i64;
            if room < 1 && !p.at_top() {
                p.new_page();
                // Se repite el encabezado en la página nueva.
                if r > 0 {
                    draw_row(p, &wrapped[0], 0, 1, x, &widths, pad, lh, true);
                }
                continue;
            }
            let take = (room.max(1) as usize).min(n - start);
            draw_row(p, row, start, take, x, &widths, pad, lh, r == 0);
            start += take;
        }
    }
    p.y -= 8.0;
}

#[allow(clippy::too_many_arguments)]
fn draw_row(
    p: &mut Painter,
    row: &[Vec<Line>],
    start: usize,
    take: usize,
    x: f32,
    widths: &[f32],
    pad: f32,
    lh: f32,
    header: bool,
) {
    let total_h = take as f32 * lh + 2.0 * pad;
    let top = p.y;
    let mut cx = x;
    for (c, cell) in row.iter().enumerate() {
        if header {
            p.fill_rect(cx, top - total_h, widths[c], total_h, 0.9);
        }
        p.stroke_rect(cx, top - total_h, widths[c], total_h);
        for (k, line) in cell.iter().skip(start).take(take).enumerate() {
            let ltop = top - pad - k as f32 * lh;
            p.draw_line_at(cx + pad, ltop, line);
        }
        cx += widths[c];
    }
    p.y -= total_h;
}

/// Maqueta un documento y devuelve los bytes del PDF.
pub fn render(doc: &Document, cfg: &Config) -> Vec<u8> {
    let (pw, ph) = cfg.paper;
    let (w, h) = if cfg.landscape { (ph, pw) } else { (pw, ph) };
    // Nunca se deja un texto más estrecho de ~150 pt, aunque se pida un margen enorme.
    let margin = cfg
        .margin
        .unwrap_or(if cfg.landscape { 40.0 } else { 62.0 })
        .clamp(0.0, ((w - 150.0) / 2.0).max(0.0));
    let mut p = Painter {
        pages: Vec::new(),
        content: String::new(),
        links: Vec::new(),
        h,
        margin,
        y: h - margin,
        marker: None,
        bars: Vec::new(),
    };
    let base = Style {
        font: Font::Regular,
        size: cfg.base_size,
        strike: false,
        link: None,
        color: 0.0,
    };
    let cx = Ctx { base, depth: 0 };
    for b in &doc.blocks {
        block(&mut p, b, margin, w - 2.0 * margin, &cx);
    }
    let last = Page {
        content: std::mem::take(&mut p.content),
        links: std::mem::take(&mut p.links),
    };
    p.pages.push(last);
    let n = p.pages.len();
    for (i, page) in p.pages.iter_mut().enumerate() {
        let label = format!("{} / {n}", i + 1);
        let tw = fonts::text_width(Font::Regular, &label) * 9.0;
        page.content.push_str(&format!(
            "BT /F1 9 Tf 0.45 0.45 0.45 rg {:.2} {:.2} Td <{}> Tj ET\n",
            (w - tw) / 2.0,
            margin * 0.5,
            hex(&fonts::encode(&label))
        ));
    }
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
    writer::write(&p.pages, (w, h), &Meta { title })
}

#[cfg(test)]
mod tests {
    use super::*;
    use onwc_codecs_office::read_text::from_markdown;

    #[test]
    fn genera_pdf_valido_y_pagina() {
        let mut md =
            String::from("# Título\n\nTexto con **negrita** y [enlace](http://x.org).\n\n");
        for i in 0..120 {
            md.push_str(&format!("Párrafo {i} con bastante texto para que se rompa la línea y ocupe varias líneas en la página de prueba, ñandú € ¿qué?\n\n"));
        }
        md.push_str("| a | b |\n| - | - |\n| 1 | 2 |\n\n```\ncodigo\n```\n");
        let pdf = render(&from_markdown(&md), &Config::default());
        assert!(pdf.starts_with(b"%PDF-1.4"));
        assert!(pdf.ends_with(b"%%EOF\n"));
        let s = String::from_utf8_lossy(&pdf);
        let pages = s.matches("/Type /Page ").count();
        assert!(pages >= 3, "{pages}");
        assert!(s.contains("/URI (http://x.org)"));
    }

    #[test]
    fn tabla_de_referencias_cruzadas_correcta() {
        let pdf = render(
            &from_markdown("# T\n\nhola\n\n[x](http://a.b)\n"),
            &Config::default(),
        );
        let text = String::from_utf8_lossy(&pdf).into_owned();
        let sx = text.rfind("startxref\n").unwrap();
        let xref_off: usize = text[sx + 10..].lines().next().unwrap().parse().unwrap();
        assert!(pdf[xref_off..].starts_with(b"xref\n"));
        let tail = String::from_utf8_lossy(&pdf[xref_off..]).into_owned();
        let entries: Vec<&str> = tail
            .lines()
            .skip(3)
            .take_while(|l| l.ends_with(" n "))
            .collect();
        assert!(entries.len() > 8);
        for (i, e) in entries.iter().enumerate() {
            let off: usize = e[..10].parse().unwrap();
            let expect = format!("{} 0 obj", i + 1);
            assert!(
                pdf[off..].starts_with(expect.as_bytes()),
                "objeto {}",
                i + 1
            );
        }
    }
}
