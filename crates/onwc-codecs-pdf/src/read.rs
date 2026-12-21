//! PDF con texto → modelo de documento y tablas, por análisis de posiciones.
//! No hay OCR: un PDF escaneado (solo imágenes) se informa como tal.
use onwc_codecs_office::model::*;
use onwc_core::{Error, Result};
use pdf_extract::{ColorSpace, MediaBox, OutputDev, OutputError, Path, Transform};

#[derive(Clone)]
struct Glyph {
    x: f64,
    end: f64,
    y: f64, // hacia abajo
    size: f64,
    text: String,
}

#[derive(Default)]
struct Collector {
    pages: Vec<(f64, Vec<Glyph>)>, // (alto de página, glifos)
    height: f64,
}

impl OutputDev for Collector {
    fn begin_page(
        &mut self,
        _n: u32,
        mb: &MediaBox,
        _: Option<(f64, f64, f64, f64)>,
    ) -> std::result::Result<(), OutputError> {
        self.height = mb.ury - mb.lly;
        self.pages.push((self.height, Vec::new()));
        Ok(())
    }
    fn end_page(&mut self) -> std::result::Result<(), OutputError> {
        Ok(())
    }
    fn output_character(
        &mut self,
        trm: &Transform,
        width: f64,
        _sp: f64,
        fs: f64,
        ch: &str,
    ) -> std::result::Result<(), OutputError> {
        let vx = fs * trm.m11 + fs * trm.m21;
        let vy = fs * trm.m12 + fs * trm.m22;
        let size = (vx * vy).abs().sqrt().max(0.1);
        let g = Glyph {
            x: trm.m31,
            end: trm.m31 + width * size,
            y: self.height - trm.m32,
            size,
            text: ch.to_string(),
        };
        if let Some((_, v)) = self.pages.last_mut() {
            v.push(g);
        }
        Ok(())
    }
    fn begin_word(&mut self) -> std::result::Result<(), OutputError> {
        Ok(())
    }
    fn end_word(&mut self) -> std::result::Result<(), OutputError> {
        Ok(())
    }
    fn end_line(&mut self) -> std::result::Result<(), OutputError> {
        Ok(())
    }
    fn stroke(
        &mut self,
        _: &Transform,
        _: &ColorSpace,
        _: &[f64],
        _: &Path,
    ) -> std::result::Result<(), OutputError> {
        Ok(())
    }
    fn fill(
        &mut self,
        _: &Transform,
        _: &ColorSpace,
        _: &[f64],
        _: &Path,
    ) -> std::result::Result<(), OutputError> {
        Ok(())
    }
}

struct Seg {
    x: f64,
    end: f64,
    text: String,
}

struct Line {
    y: f64,
    x: f64,
    size: f64,
    segs: Vec<Seg>,
    page_h: f64,
    page: usize,
}

impl Line {
    fn text(&self) -> String {
        let mut s = String::new();
        for (i, seg) in self.segs.iter().enumerate() {
            if i > 0 {
                s.push(' ');
            }
            s.push_str(&seg.text);
        }
        s
    }
}

fn fix_ligatures(s: &str) -> String {
    s.replace('ﬁ', "fi")
        .replace('ﬂ', "fl")
        .replace('ﬀ', "ff")
        .replace('ﬃ', "ffi")
        .replace('ﬄ', "ffl")
}

fn build_lines(pages: &[(f64, Vec<Glyph>)]) -> Vec<Line> {
    let mut out = Vec::new();
    for (pn, (ph, glyphs)) in pages.iter().enumerate() {
        let mut gs: Vec<&Glyph> = glyphs
            .iter()
            .filter(|g| !g.text.trim().is_empty() || g.size > 0.0)
            .collect();
        gs.sort_by(|a, b| a.y.partial_cmp(&b.y).unwrap_or(std::cmp::Ordering::Equal));
        // Agrupa en líneas por coordenada vertical.
        let mut rows: Vec<Vec<&Glyph>> = Vec::new();
        for g in gs {
            match rows.last_mut() {
                Some(r) if (g.y - r[0].y).abs() <= g.size.max(r[0].size) * 0.45 => r.push(g),
                _ => rows.push(vec![g]),
            }
        }
        for mut r in rows {
            r.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal));
            let size = r.iter().map(|g| g.size).sum::<f64>() / r.len() as f64;
            let mut segs: Vec<Seg> = Vec::new();
            for g in r.iter() {
                let t = fix_ligatures(&g.text);
                match segs.last_mut() {
                    Some(s) if g.x - s.end <= size * 0.6 => {
                        // Mismo segmento: un hueco mediano es un espacio entre palabras.
                        if g.x - s.end > size * 0.12 && !s.text.ends_with(' ') && t != " " {
                            s.text.push(' ');
                        }
                        if t == " " && s.text.ends_with(' ') {
                            continue;
                        }
                        s.text.push_str(&t);
                        s.end = s.end.max(g.end);
                    }
                    _ => {
                        if t.trim().is_empty() {
                            continue;
                        }
                        segs.push(Seg {
                            x: g.x,
                            end: g.end,
                            text: t,
                        });
                    }
                }
            }
            for s in segs.iter_mut() {
                s.text = s.text.trim().to_string();
            }
            segs.retain(|s| !s.text.is_empty());
            if segs.is_empty() {
                continue;
            }
            let y = r.iter().map(|g| g.y).sum::<f64>() / r.len() as f64;
            out.push(Line {
                y,
                x: segs[0].x,
                size,
                segs,
                page_h: *ph,
                page: pn,
            });
        }
    }
    out
}

fn is_page_number(t: &str) -> bool {
    let t = t.trim();
    let digits = |s: &str| !s.is_empty() && s.len() <= 4 && s.bytes().all(|b| b.is_ascii_digit());
    match t.split_once('/') {
        Some((a, b)) => digits(a.trim()) && digits(b.trim()),
        None => {
            digits(t)
                || t.strip_prefix("Página ").is_some_and(digits)
                || t.strip_prefix("Page ").is_some_and(digits)
        }
    }
}

/// Línea cuyo primer segmento es solo el marcador de una lista (viñeta o número).
fn is_marker_line(l: &Line) -> bool {
    l.segs.len() >= 2
        && l.segs[0].text.chars().count() <= 4
        && list_marker(&format!("{} x", l.segs[0].text)).is_some()
}

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    v.get(v.len() / 2).copied().unwrap_or(11.0)
}

fn list_marker(t: &str) -> Option<(bool, u32, &str)> {
    let mut chars = t.chars();
    let c = chars.next()?;
    if matches!(c, '•' | '·' | '▪' | '◦' | '‣' | '○' | '●' | '■')
        || ((c == '-' || c == '–' || c == '*') && t[c.len_utf8()..].starts_with(' '))
    {
        let rest = t[c.len_utf8()..].trim_start();
        if !rest.is_empty() {
            return Some((false, 1, rest));
        }
    }
    let digits: String = t.chars().take_while(char::is_ascii_digit).collect();
    if !digits.is_empty() && digits.len() <= 3 {
        let rest = &t[digits.len()..];
        if let Some(r) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            return Some((true, digits.parse().ok()?, r.trim_start()));
        }
    }
    None
}

/// Resultado del análisis: bloques de texto y tablas, en orden.
pub struct Analysis {
    pub doc: Document,
    pub tables: Vec<Vec<Vec<String>>>,
}

pub fn analyse(bytes: &[u8]) -> Result<Analysis> {
    let doc = pdf_extract::Document::load_mem(bytes)
        .map_err(|e| Error::Invalid(format!("PDF no válido: {e}")))?;
    let mut doc = doc;
    if doc.is_encrypted() && doc.decrypt("").is_err() {
        return Err(Error::Invalid(
            "el PDF está protegido con contraseña".into(),
        ));
    }
    let mut c = Collector::default();
    pdf_extract::output_doc(&doc, &mut c)
        .map_err(|e| Error::Invalid(format!("no se pudo leer el PDF: {e}")))?;
    if c.pages
        .iter()
        .all(|(_, g)| g.iter().all(|g| g.text.trim().is_empty()))
    {
        return Err(Error::Invalid("el PDF no contiene texto seleccionable (parece un escaneo); hace falta OCR, que aún no está disponible".into()));
    }
    let mut lines = build_lines(&c.pages);
    // Fuera números de página, y encabezados o pies que se repiten.
    let npages = c.pages.len();
    let key = |l: &Line| {
        l.text()
            .chars()
            .map(|ch| if ch.is_ascii_digit() { '#' } else { ch })
            .collect::<String>()
    };
    let mut counts: std::collections::HashMap<(String, bool), usize> =
        std::collections::HashMap::new();
    for l in &lines {
        let top = l.y < l.page_h * 0.1;
        let bottom = l.y > l.page_h * 0.9;
        if top || bottom {
            *counts.entry((key(l), top)).or_default() += 1;
        }
    }
    lines.retain(|l| {
        let top = l.y < l.page_h * 0.1;
        let bottom = l.y > l.page_h * 0.9;
        if bottom && is_page_number(&l.text()) {
            return false;
        }
        !((top || bottom)
            && npages >= 3
            && counts.get(&(key(l), top)).is_some_and(|n| *n * 2 > npages))
    });
    let mut sizes: Vec<f64> = lines.iter().map(|l| l.size).collect();
    let body = median(&mut sizes);
    let mut heading_sizes: Vec<f64> = lines
        .iter()
        .filter(|l| l.size >= body * 1.2 && l.text().chars().count() < 140)
        .map(|l| (l.size * 2.0).round() / 2.0)
        .collect();
    heading_sizes.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
    heading_sizes.dedup();

    let mut blocks: Vec<Block> = Vec::new();
    let mut tables: Vec<Vec<Vec<String>>> = Vec::new();
    let mut i = 0;
    let mut para: Vec<String> = Vec::new();
    let mut para_last: Option<(f64, usize, f64)> = None; // y, página, x
    let mut list: Vec<(bool, u32, String, f64)> = Vec::new();

    let flush_para = |para: &mut Vec<String>, blocks: &mut Vec<Block>| {
        if para.is_empty() {
            return;
        }
        let mut s = String::new();
        for l in para.drain(..) {
            if s.ends_with('-') && l.chars().next().is_some_and(char::is_lowercase) && s.len() > 1 {
                s.pop();
                s.push_str(&l);
            } else {
                if !s.is_empty() {
                    s.push(' ');
                }
                s.push_str(&l);
            }
        }
        blocks.push(Block::Para(vec![Inline::Text(s)]));
    };
    let flush_list = |list: &mut Vec<(bool, u32, String, f64)>, blocks: &mut Vec<Block>| {
        if list.is_empty() {
            return;
        }
        // Niveles según la sangría (x) de cada marcador.
        let mut xs: Vec<f64> = Vec::new();
        for it in list.iter() {
            if !xs.iter().any(|x| (x - it.3).abs() < 4.0) {
                xs.push(it.3);
            }
        }
        xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let items: Vec<(usize, bool, u32, String)> = list
            .drain(..)
            .map(|(o, n, t, x)| {
                (
                    xs.iter().position(|v| (v - x).abs() < 4.0).unwrap_or(0),
                    o,
                    n,
                    t,
                )
            })
            .collect();
        fn build(items: &[(usize, bool, u32, String)], i: &mut usize, lvl: usize) -> Block {
            let (ordered, start) = (items[*i].1, items[*i].2);
            let mut out: Vec<Vec<Block>> = Vec::new();
            while *i < items.len() && items[*i].0 >= lvl {
                if items[*i].0 > lvl {
                    let nested = build(items, i, items[*i].0);
                    match out.last_mut() {
                        Some(l) => l.push(nested),
                        None => out.push(vec![nested]),
                    }
                } else {
                    if items[*i].1 != ordered && !out.is_empty() {
                        break;
                    }
                    out.push(vec![Block::Para(vec![Inline::Text(items[*i].3.clone())])]);
                    *i += 1;
                }
            }
            Block::List {
                ordered,
                start,
                items: out,
            }
        }
        let mut i = 0;
        while i < items.len() {
            let lvl = items[i].0;
            blocks.push(build(&items, &mut i, lvl));
        }
    };

    while i < lines.len() {
        // ¿Empieza una tabla? Líneas consecutivas con varios segmentos alineados.
        if lines[i].segs.len() >= 2 && !is_marker_line(&lines[i]) {
            let mut j = i;
            while j < lines.len()
                && lines[j].segs.len() >= 2
                && !is_marker_line(&lines[j])
                && lines[j].page == lines[i].page
                && (j == i || (lines[j].y - lines[j - 1].y) < lines[j].size * 2.6)
            {
                j += 1;
            }
            if j - i >= 2 {
                let mut cols: Vec<f64> = Vec::new();
                for l in &lines[i..j] {
                    for s in &l.segs {
                        if !cols.iter().any(|c| (c - s.x).abs() < 3.0) {
                            cols.push(s.x);
                        }
                    }
                }
                cols.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                if cols.len() >= 2 && cols.len() <= 40 {
                    let mut rows: Vec<Vec<String>> = Vec::new();
                    for l in &lines[i..j] {
                        let mut row = vec![String::new(); cols.len()];
                        for s in &l.segs {
                            let k = cols.iter().rposition(|c| *c <= s.x + 3.0).unwrap_or(0);
                            if !row[k].is_empty() {
                                row[k].push(' ');
                            }
                            row[k].push_str(&s.text);
                        }
                        rows.push(row);
                    }
                    flush_para(&mut para, &mut blocks);
                    flush_list(&mut list, &mut blocks);
                    para_last = None;
                    blocks.push(Block::Table(
                        rows.iter()
                            .map(|r| r.iter().map(|c| vec![Inline::Text(c.clone())]).collect())
                            .collect(),
                    ));
                    tables.push(rows);
                    i = j;
                    continue;
                }
            }
        }
        let l = &lines[i];
        let text = l.text();
        let hs = (l.size * 2.0).round() / 2.0;
        if l.size >= body * 1.2 && text.chars().count() < 140 {
            if let Some(rank) = heading_sizes.iter().position(|s| (*s - hs).abs() < 0.01) {
                flush_para(&mut para, &mut blocks);
                flush_list(&mut list, &mut blocks);
                para_last = None;
                // Los títulos de varias líneas con el mismo tamaño se unen.
                let mut t = text;
                while i + 1 < lines.len()
                    && ((lines[i + 1].size * 2.0).round() / 2.0 - hs).abs() < 0.01
                    && lines[i + 1].page == lines[i].page
                    && lines[i + 1].y - lines[i].y < lines[i].size * 1.8
                {
                    i += 1;
                    t.push(' ');
                    t.push_str(&lines[i].text());
                }
                blocks.push(Block::Heading(
                    (rank + 1).min(3) as u8,
                    vec![Inline::Text(t)],
                ));
                i += 1;
                continue;
            }
        }
        if let Some((ordered, n, rest)) = list_marker(&text) {
            flush_para(&mut para, &mut blocks);
            list.push((ordered, n, rest.to_string(), l.x));
            para_last = Some((l.y, l.page, l.x));
            i += 1;
            continue;
        }
        // Continuación de un elemento de lista: más a la derecha que el marcador y pegada.
        if let (false, Some((py, pp, px))) = (list.is_empty(), para_last) {
            if pp == l.page && l.y - py < l.size * 1.5 && l.x > px - 1.0 {
                if let Some(last) = list.last_mut() {
                    last.2.push(' ');
                    last.2.push_str(&text);
                }
                para_last = Some((l.y, l.page, px));
                i += 1;
                continue;
            }
        }
        flush_list(&mut list, &mut blocks);
        let new_para = match para_last {
            Some((py, pp, _)) => {
                pp != l.page && false || (pp == l.page && l.y - py > l.size * 1.75)
            }
            None => true,
        };
        if new_para {
            flush_para(&mut para, &mut blocks);
        }
        para.push(text);
        para_last = Some((l.y, l.page, l.x));
        i += 1;
    }
    flush_para(&mut para, &mut blocks);
    flush_list(&mut list, &mut blocks);
    Ok(Analysis {
        doc: Document { blocks }.tidy(),
        tables,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{render, Config};
    use onwc_codecs_office::read_text::from_markdown;

    const MD: &str = "# Título ñ\n\nPrimer párrafo con texto suficiente. Sigue una segunda frase para que ocupe más de una línea en la página de prueba y se envuelva correctamente.\n\n## Sección\n\n- uno\n- dos\n  - sub\n\n1. a\n2. b\n\n| x | y |\n| --- | --- |\n| 1 | dos palabras |\n| 2 | tres |\n\nFinal.\n";

    #[test]
    fn nuestro_pdf_se_lee_de_vuelta() {
        let a = analyse(&render(&from_markdown(MD), &Config::default())).unwrap();
        let kinds: Vec<&str> = a
            .doc
            .blocks
            .iter()
            .map(|b| match b {
                Block::Heading(1, _) => "h1",
                Block::Heading(2, _) => "h2",
                Block::Para(_) => "p",
                Block::List { ordered: false, .. } => "ul",
                Block::List { ordered: true, .. } => "ol",
                Block::Table(_) => "t",
                _ => "?",
            })
            .collect();
        assert_eq!(kinds, ["h1", "p", "h2", "ul", "ol", "t", "p"]);
        assert_eq!(
            a.tables,
            vec![vec![
                vec!["x", "y"],
                vec!["1", "dos palabras"],
                vec!["2", "tres"]
            ]]
        );
        let Block::Heading(_, t) = &a.doc.blocks[0] else {
            panic!()
        };
        assert_eq!(plain(t), "Título ñ");
    }

    #[test]
    fn varias_paginas_sin_numeros_de_pagina() {
        let mut md = String::new();
        for i in 0..90 {
            md.push_str(&format!("Párrafo número {i} con algo de texto.\n\n"));
        }
        let a = analyse(&render(&from_markdown(&md), &Config::default())).unwrap();
        let text = onwc_codecs_office::render::to_txt(&a.doc);
        assert!(text.contains("Párrafo número 0 ") && text.contains("Párrafo número 89 "));
        assert!(!text.contains("1 / "), "{text}");
    }

    #[test]
    fn sin_texto_se_informa_como_escaneo() {
        let pdf = crate::writer::write(
            &[crate::writer::Page {
                content: String::new(),
                links: vec![],
            }],
            (595.0, 842.0),
            &crate::writer::Meta { title: "x".into() },
        );
        let e = analyse(&pdf).err().expect("debe fallar");
        assert!(e.to_string().contains("OCR"), "{e}");
    }

    #[test]
    fn basura_y_pdf_truncado_dan_error_no_panico() {
        assert!(analyse(b"no es un pdf").is_err());
        let pdf = render(&from_markdown(MD), &Config::default());
        for cut in [10, 100, pdf.len() / 2, pdf.len() - 20] {
            let _ = analyse(&pdf[..cut]);
        }
    }
}
