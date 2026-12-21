//! Presentaciones PPTX y ODP → modelo. Cada diapositiva es un título, su contenido,
//! las notas del orador como cita, y una regla horizontal entre diapositivas.
use crate::{model::*, xml::*, zipio};
use onwc_core::{Error, Result};
use std::collections::HashMap;

/// Párrafo suelto antes de agrupar en listas.
struct Item {
    level: usize,
    bullet: Option<bool>, // Some(ordenada)
    inl: Vec<Inline>,
}

fn nest(items: Vec<Item>) -> Vec<Block> {
    fn build(items: &[Item], i: &mut usize, lvl: usize) -> Block {
        let ordered = items[*i].bullet == Some(true);
        let mut out: Vec<Vec<Block>> = Vec::new();
        while *i < items.len() && items[*i].level >= lvl && items[*i].bullet.is_some() {
            if items[*i].level > lvl {
                let n = build(items, i, items[*i].level);
                match out.last_mut() {
                    Some(l) => l.push(n),
                    None => out.push(vec![n]),
                }
            } else {
                out.push(vec![Block::Para(items[*i].inl.clone())]);
                *i += 1;
            }
        }
        Block::List {
            ordered,
            start: 1,
            items: out,
        }
    }
    let mut blocks = Vec::new();
    let mut i = 0;
    while i < items.len() {
        if items[i].bullet.is_some() {
            let lvl = items[i].level;
            blocks.push(build(&items, &mut i, lvl));
        } else {
            blocks.push(Block::Para(items[i].inl.clone()));
            i += 1;
        }
    }
    blocks
}

struct Slide {
    title: Vec<Inline>,
    body: Vec<Block>,
    notes: Vec<Inline>,
}

/// Si la diapositiva no marca su título, el primer párrafo suelto y corto de un solo renglón
/// que va seguido de más contenido se toma como título.
fn infer_title(s: &mut Slide) {
    if !plain(&s.title).trim().is_empty() || s.body.len() < 2 {
        return;
    }
    if let Some(Block::Para(p)) = s.body.first() {
        let t = plain(p);
        if t.chars().count() <= 80
            && !t.contains('\n')
            && !t.trim().is_empty()
            && !t.trim_end().ends_with('.')
        {
            s.title = p.clone();
            s.body.remove(0);
        }
    }
}

fn assemble(slides: Vec<Slide>) -> Document {
    let mut blocks = Vec::new();
    let n = slides.len();
    for (i, mut s) in slides.into_iter().enumerate() {
        infer_title(&mut s);
        let title = if plain(&s.title).trim().is_empty() {
            vec![Inline::Text(format!("Diapositiva {}", i + 1))]
        } else {
            s.title
        };
        blocks.push(Block::Heading(1, title));
        blocks.extend(s.body);
        if !plain(&s.notes).trim().is_empty() {
            let mut n = vec![Inline::Bold(vec![Inline::Text("Notas: ".into())])];
            n.extend(s.notes);
            blocks.push(Block::Quote(vec![Block::Para(n)]));
        }
        if i + 1 < n {
            blocks.push(Block::Rule);
        }
    }
    Document { blocks }.tidy()
}

fn join_paras(paras: Vec<Vec<Inline>>) -> Vec<Inline> {
    let mut out = Vec::new();
    for p in paras {
        if plain(&p).trim().is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(Inline::Break);
        }
        out.extend(p);
    }
    out
}

fn wrap(inl: Vec<Inline>, bold: bool, italic: bool) -> Vec<Inline> {
    let mut v = inl;
    if italic {
        v = vec![Inline::Italic(v)];
    }
    if bold {
        v = vec![Inline::Bold(v)];
    }
    v
}

// ------------------------------------------------------------------- PPTX

fn rels(bytes: &[u8]) -> Result<HashMap<String, String>> {
    let mut m = HashMap::new();
    for e in parse(bytes)? {
        if let Ev::Start(n, a) = e {
            if n == "Relationship" {
                if let (Some(id), Some(t)) = (attr(&a, "Id"), attr(&a, "Target")) {
                    m.insert(id.to_string(), t.to_string());
                }
            }
        }
    }
    Ok(m)
}

fn resolve(base_dir: &str, target: &str) -> String {
    let mut parts: Vec<&str> = if target.starts_with('/') {
        Vec::new()
    } else {
        base_dir.split('/').filter(|s| !s.is_empty()).collect()
    };
    for p in target.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    parts.join("/")
}

#[derive(Default)]
struct Para {
    level: usize,
    bullet: Option<bool>,
    no_bullet: bool,
    inl: Vec<Inline>,
}

/// Lee el texto de una diapositiva (o de sus notas, con `notes = true`).
fn pptx_shapes(bytes: &[u8], notes: bool) -> Result<(Vec<Inline>, Vec<Item>, Vec<Block>)> {
    let evs = parse(bytes)?;
    let mut title: Vec<Vec<Inline>> = Vec::new();
    let mut items: Vec<Item> = Vec::new();
    let mut tables: Vec<Block> = Vec::new();
    // Estado de la forma actual.
    let mut ph: Option<String> = None;
    let mut in_sp = false;
    let mut shape_paras: Vec<Para> = Vec::new();
    // Estado del párrafo y de la ejecución de texto.
    let mut para: Option<Para> = None;
    let (mut bold, mut italic) = (false, false);
    let mut in_t = false;
    let mut skip_field = false;
    // Tabla.
    let mut rows: Vec<Vec<Vec<Inline>>> = Vec::new();
    let mut cell: Option<Vec<Vec<Inline>>> = None;
    let mut depth_tbl = 0usize;
    for e in evs {
        match e {
            Ev::Start(n, a) => match n.as_str() {
                "p:sp" => {
                    in_sp = true;
                    ph = None;
                    shape_paras.clear();
                }
                "p:ph" if in_sp => ph = Some(attr(&a, "type").unwrap_or("body").to_string()),
                "a:tbl" => {
                    depth_tbl += 1;
                    rows.clear();
                }
                "a:tr" if depth_tbl > 0 => rows.push(Vec::new()),
                "a:tc" if depth_tbl > 0 => cell = Some(Vec::new()),
                "a:p" => para = Some(Para::default()),
                "a:pPr" => {
                    if let Some(p) = para.as_mut() {
                        p.level = attr(&a, "lvl").and_then(|v| v.parse().ok()).unwrap_or(0);
                    }
                }
                "a:buNone" => {
                    if let Some(p) = para.as_mut() {
                        p.no_bullet = true;
                    }
                }
                "a:buChar" => {
                    if let Some(p) = para.as_mut() {
                        p.bullet = Some(false);
                    }
                }
                "a:buAutoNum" => {
                    if let Some(p) = para.as_mut() {
                        p.bullet = Some(true);
                    }
                }
                "a:r" => {
                    bold = false;
                    italic = false;
                }
                "a:rPr" => {
                    bold = attr(&a, "b") == Some("1");
                    italic = attr(&a, "i") == Some("1");
                }
                "a:fld" => {
                    skip_field = matches!(attr(&a, "type"), Some(t) if t.starts_with("slidenum") || t.starts_with("datetime"))
                }
                "a:t" => in_t = true,
                "a:br" => {
                    if let Some(p) = para.as_mut() {
                        p.inl.push(Inline::Break);
                    }
                }
                _ => {}
            },
            Ev::Text(t) if in_t && !skip_field => {
                if let Some(p) = para.as_mut() {
                    p.inl.extend(wrap(vec![Inline::Text(t)], bold, italic));
                }
            }
            Ev::End(n) => match n.as_str() {
                "a:t" => in_t = false,
                "a:fld" => skip_field = false,
                "a:p" => {
                    if let Some(p) = para.take() {
                        if let Some(c) = cell.as_mut() {
                            c.push(merge_inlines(p.inl));
                        } else if in_sp {
                            shape_paras.push(Para {
                                inl: merge_inlines(p.inl),
                                ..p
                            });
                        }
                    }
                }
                "a:tc" => {
                    if let (Some(c), Some(r)) = (cell.take(), rows.last_mut()) {
                        r.push(join_paras(c));
                    }
                }
                "a:tbl" => {
                    depth_tbl = depth_tbl.saturating_sub(1);
                    if depth_tbl == 0 && !rows.is_empty() {
                        let width = rows.iter().map(Vec::len).max().unwrap_or(0);
                        let mut r = std::mem::take(&mut rows);
                        for row in &mut r {
                            row.resize(width, Vec::new());
                        }
                        tables.push(Block::Table(r));
                    }
                }
                "p:sp" => {
                    in_sp = false;
                    let kind = ph.take();
                    let k = kind.as_deref();
                    let paras = std::mem::take(&mut shape_paras);
                    match k {
                        Some("sldNum" | "dt" | "ftr" | "hdr" | "sldImg") => {}
                        Some("title" | "ctrTitle") if !notes => {
                            title.extend(paras.into_iter().map(|p| p.inl))
                        }
                        _ if notes && !matches!(k, Some("body")) => {}
                        _ => {
                            let bulleted_by_default =
                                matches!(k, Some("body") | Some("obj")) && !notes;
                            for p in paras {
                                if plain(&p.inl).trim().is_empty() {
                                    continue;
                                }
                                let bullet = match (p.bullet, p.no_bullet) {
                                    (Some(o), _) => Some(o),
                                    (None, true) => None,
                                    (None, false) if bulleted_by_default || p.level > 0 => {
                                        Some(false)
                                    }
                                    _ => None,
                                };
                                items.push(Item {
                                    level: p.level,
                                    bullet,
                                    inl: p.inl,
                                });
                            }
                        }
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
    Ok((join_paras(title), items, tables))
}

pub fn read_pptx(bytes: Vec<u8>) -> Result<Document> {
    let mut z = zipio::open(bytes)?;
    let pres = zipio::entry(&mut z, "ppt/presentation.xml")?
        .ok_or_else(|| Error::Invalid("el PPTX no contiene ppt/presentation.xml".into()))?;
    let prels = zipio::entry(&mut z, "ppt/_rels/presentation.xml.rels")?
        .map(|b| rels(&b))
        .transpose()?
        .unwrap_or_default();
    let mut order = Vec::new();
    for e in parse(&pres)? {
        if let Ev::Start(n, a) = e {
            if n == "p:sldId" {
                if let Some(t) = attr(&a, "r:id").and_then(|r| prels.get(r)) {
                    order.push(resolve("ppt", t));
                }
            }
        }
    }
    if order.is_empty() {
        return Err(Error::Invalid("el PPTX no tiene diapositivas".into()));
    }
    let mut slides = Vec::new();
    for path in order {
        let xml =
            zipio::entry(&mut z, &path)?.ok_or_else(|| Error::Invalid(format!("falta {path}")))?;
        let (title, items, tables) = pptx_shapes(&xml, false)?;
        let mut body = nest(items);
        body.extend(tables);
        // Notas: relación de la diapositiva hacia notesSlides.
        let (dir, file) = path.rsplit_once('/').unwrap_or(("", &path));
        let rel_path = format!("{dir}/_rels/{file}.rels");
        let mut notes = Vec::new();
        if let Some(r) = zipio::entry(&mut z, &rel_path)? {
            for t in rels(&r)?.values().filter(|t| t.contains("notesSlide")) {
                if let Some(nx) = zipio::entry(&mut z, &resolve(dir, t))? {
                    let (_, its, _) = pptx_shapes(&nx, true)?;
                    notes = join_paras(its.into_iter().map(|i| i.inl).collect());
                }
            }
        }
        slides.push(Slide { title, body, notes });
    }
    Ok(assemble(slides))
}

// -------------------------------------------------------------------- ODP

pub fn read_odp(bytes: Vec<u8>) -> Result<Document> {
    let mut z = zipio::open(bytes)?;
    let content = zipio::entry(&mut z, "content.xml")?
        .ok_or_else(|| Error::Invalid("el ODP no contiene content.xml".into()))?;
    let evs = parse(&content)?;
    // Estilos de texto con negrita o cursiva (por nombre).
    let mut fmt: HashMap<String, (bool, bool)> = HashMap::new();
    {
        let mut cur_style: Option<String> = None;
        for e in &evs {
            match e {
                Ev::Start(n, a) if n == "style:style" => {
                    cur_style = attr(a, "style:name").map(str::to_string)
                }
                Ev::Start(n, a) if n == "style:text-properties" => {
                    if let Some(name) = &cur_style {
                        let b = matches!(attr(a, "fo:font-weight"), Some("bold" | "700"));
                        let i = attr(a, "fo:font-style") == Some("italic");
                        if b || i {
                            fmt.insert(name.clone(), (b, i));
                        }
                    }
                }
                Ev::End(n) if n == "style:style" => cur_style = None,
                _ => {}
            }
        }
    }
    let mut spans: Vec<(bool, bool)> = Vec::new();
    let mut slides: Vec<Slide> = Vec::new();
    let mut cur: Option<Slide> = None;
    // Marco actual: clase (title, subtitle, outline, notes…).
    let mut class: Option<String> = None;
    let mut in_notes = false;
    let mut frame_depth = 0usize;
    let mut items: Vec<Item> = Vec::new();
    let mut title: Vec<Vec<Inline>> = Vec::new();
    let mut notes: Vec<Vec<Inline>> = Vec::new();
    let mut tables: Vec<Block> = Vec::new();
    // Párrafos y listas.
    let mut para: Option<Vec<Inline>> = None;
    let mut list_depth = 0usize;
    // Tabla.
    let mut rows: Vec<Vec<Vec<Inline>>> = Vec::new();
    let mut cell: Option<Vec<Vec<Inline>>> = None;
    let mut tbl_depth = 0usize;
    for e in evs {
        match e {
            Ev::Start(n, a) => match n.as_str() {
                "draw:page" => {
                    cur = Some(Slide {
                        title: Vec::new(),
                        body: Vec::new(),
                        notes: Vec::new(),
                    });
                    items.clear();
                    title.clear();
                    notes.clear();
                    tables.clear();
                    in_notes = false;
                }
                "presentation:notes" => in_notes = true,
                "draw:frame" => {
                    frame_depth += 1;
                    if frame_depth == 1 {
                        class = attr(&a, "presentation:class").map(str::to_string);
                    }
                }
                "table:table" => {
                    tbl_depth += 1;
                    rows.clear();
                }
                "table:table-row" if tbl_depth > 0 => rows.push(Vec::new()),
                "table:table-cell" if tbl_depth > 0 => cell = Some(Vec::new()),
                "text:list" => list_depth += 1,
                "text:h" | "text:p" => para = Some(Vec::new()),
                "text:line-break" => {
                    if let Some(p) = para.as_mut() {
                        p.push(Inline::Break);
                    }
                }
                "text:span" => {
                    let f = attr(&a, "text:style-name")
                        .and_then(|n| fmt.get(n))
                        .copied()
                        .unwrap_or((false, false));
                    spans.push(f);
                }
                "text:s" => {
                    if let Some(p) = para.as_mut() {
                        p.push(Inline::Text(" ".into()));
                    }
                }
                "text:tab" => {
                    if let Some(p) = para.as_mut() {
                        p.push(Inline::Text("\t".into()));
                    }
                }
                _ => {}
            },
            Ev::Text(t) => {
                if let Some(p) = para.as_mut() {
                    let (b, i) = spans
                        .iter()
                        .fold((false, false), |acc, s| (acc.0 || s.0, acc.1 || s.1));
                    p.extend(wrap(vec![Inline::Text(t)], b, i));
                }
            }
            Ev::End(n) => match n.as_str() {
                "text:span" => {
                    spans.pop();
                }
                "text:list" => list_depth = list_depth.saturating_sub(1),
                "text:h" | "text:p" => {
                    let Some(p) = para.take() else { continue };
                    let p = merge_inlines(p);
                    if let Some(c) = cell.as_mut() {
                        c.push(p);
                    } else if in_notes {
                        notes.push(p);
                    } else if matches!(class.as_deref(), Some("title")) {
                        title.push(p);
                    } else if !matches!(
                        class.as_deref(),
                        Some("page-number" | "footer" | "header" | "date-time")
                    ) && !plain(&p).trim().is_empty()
                    {
                        let listed = list_depth > 0;
                        items.push(Item {
                            level: list_depth.saturating_sub(1),
                            bullet: listed.then_some(false),
                            inl: p,
                        });
                    }
                }
                "table:table-cell" => {
                    if let (Some(c), Some(r)) = (cell.take(), rows.last_mut()) {
                        r.push(join_paras(c));
                    }
                }
                "table:table" => {
                    tbl_depth = tbl_depth.saturating_sub(1);
                    if tbl_depth == 0 && !rows.is_empty() {
                        let width = rows.iter().map(Vec::len).max().unwrap_or(0);
                        let mut r = std::mem::take(&mut rows);
                        for row in &mut r {
                            row.resize(width, Vec::new());
                        }
                        tables.push(Block::Table(r));
                    }
                }
                "draw:frame" => {
                    frame_depth = frame_depth.saturating_sub(1);
                    if frame_depth == 0 {
                        class = None;
                    }
                }
                "presentation:notes" => in_notes = false,
                "draw:page" => {
                    if let Some(mut s) = cur.take() {
                        s.title = join_paras(std::mem::take(&mut title));
                        let mut body = nest(std::mem::take(&mut items));
                        body.append(&mut tables);
                        s.body = body;
                        s.notes = join_paras(std::mem::take(&mut notes));
                        slides.push(s);
                    }
                }
                _ => {}
            },
        }
    }
    if slides.is_empty() {
        return Err(Error::Invalid("el ODP no tiene diapositivas".into()));
    }
    Ok(assemble(slides))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn zip(files: &[(&str, &str)]) -> Vec<u8> {
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (n, c) in files {
            z.start_file(*n, SimpleFileOptions::default()).unwrap();
            z.write_all(c.as_bytes()).unwrap();
        }
        z.finish().unwrap().into_inner()
    }

    const NS: &str = "xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"";

    fn sp(ph: &str, paras: &str) -> String {
        format!("<p:sp><p:nvSpPr><p:cNvPr id=\"2\" name=\"x\"/><p:cNvSpPr/><p:nvPr><p:ph {ph}/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/>{paras}</p:txBody></p:sp>")
    }

    fn pptx() -> Vec<u8> {
        let s1 = format!(
            "<p:sld {NS}><p:cSld><p:spTree>{}{}{}</p:spTree></p:cSld></p:sld>",
            sp("type=\"title\"", "<a:p><a:r><a:t>Plan ñandú</a:t></a:r></a:p>"),
            sp("idx=\"1\"", "<a:p><a:r><a:t>Primero </a:t></a:r><a:r><a:rPr b=\"1\"/><a:t>fuerte</a:t></a:r></a:p><a:p><a:pPr lvl=\"1\"/><a:r><a:t>Sub</a:t></a:r></a:p><a:p><a:r><a:t>Segundo</a:t></a:r></a:p>"),
            sp("type=\"sldNum\" sz=\"quarter\"", "<a:p><a:fld type=\"slidenum\"><a:t>1</a:t></a:fld></a:p>"),
        );
        let s2 = format!(
            "<p:sld {NS}><p:cSld><p:spTree>{}<p:graphicFrame><a:graphic><a:graphicData><a:tbl><a:tr><a:tc><a:txBody><a:p><a:r><a:t>a</a:t></a:r></a:p></a:txBody></a:tc><a:tc><a:txBody><a:p><a:r><a:t>b</a:t></a:r></a:p></a:txBody></a:tc></a:tr><a:tr><a:tc><a:txBody><a:p><a:r><a:t>1</a:t></a:r></a:p></a:txBody></a:tc><a:tc><a:txBody><a:p><a:r><a:t>dos</a:t></a:r></a:p></a:txBody></a:tc></a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame></p:spTree></p:cSld></p:sld>",
            sp("type=\"ctrTitle\"", "<a:p><a:r><a:t>Datos</a:t></a:r></a:p>"),
        );
        let notes = format!(
            "<p:notes {NS}><p:cSld><p:spTree>{}{}</p:spTree></p:cSld></p:notes>",
            sp("type=\"sldImg\"", ""),
            sp(
                "type=\"body\" idx=\"1\"",
                "<a:p><a:r><a:t>Decir hola</a:t></a:r></a:p>"
            )
        );
        zip(&[
            ("ppt/presentation.xml", &format!("<p:presentation {NS}><p:sldIdLst><p:sldId id=\"257\" r:id=\"rId3\"/><p:sldId id=\"256\" r:id=\"rId2\"/></p:sldIdLst></p:presentation>")),
            ("ppt/_rels/presentation.xml.rels", "<Relationships><Relationship Id=\"rId2\" Target=\"slides/slide2.xml\"/><Relationship Id=\"rId3\" Target=\"slides/slide1.xml\"/></Relationships>"),
            ("ppt/slides/slide1.xml", &s1),
            ("ppt/slides/slide2.xml", &s2),
            ("ppt/slides/_rels/slide1.xml.rels", "<Relationships><Relationship Id=\"rId1\" Target=\"../notesSlides/notesSlide1.xml\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide\"/></Relationships>"),
            ("ppt/notesSlides/notesSlide1.xml", &notes),
        ])
    }

    #[test]
    fn pptx_orden_titulos_listas_tablas_y_notas() {
        let md = crate::render::to_markdown(&read_pptx(pptx()).unwrap());
        // El orden lo da sldIdLst (slide1 primero), no el nombre del archivo.
        assert_eq!(
            md,
            "# Plan ñandú\n\n- Primero **fuerte**\n  - Sub\n- Segundo\n\n> **Notas:** Decir hola\n\n---\n\n# Datos\n\n| a | b |\n| --- | --- |\n| 1 | dos |\n"
        );
    }

    #[test]
    fn odp_con_clases_listas_y_notas() {
        let ns = "xmlns:office=\"o\" xmlns:text=\"t\" xmlns:draw=\"d\" xmlns:presentation=\"p\" xmlns:table=\"b\"";
        let content = format!("<office:document-content {ns}><office:body><office:presentation><draw:page><draw:frame presentation:class=\"title\"><draw:text-box><text:p>Título</text:p></draw:text-box></draw:frame><draw:frame presentation:class=\"outline\"><draw:text-box><text:list><text:list-item><text:p>uno</text:p><text:list><text:list-item><text:p>sub</text:p></text:list-item></text:list></text:list-item></text:list></draw:text-box></draw:frame><presentation:notes><draw:frame presentation:class=\"notes\"><draw:text-box><text:p>nota</text:p></draw:text-box></draw:frame></presentation:notes></draw:page></office:presentation></office:body></office:document-content>");
        let md = crate::render::to_markdown(&read_odp(zip(&[("content.xml", &content)])).unwrap());
        assert_eq!(md, "# Título\n\n- uno\n  - sub\n\n> **Notas:** nota\n");
    }

    #[test]
    fn sin_titulo_marcado_se_infiere_y_los_errores_son_normales() {
        let ns = "xmlns:office=\"o\" xmlns:text=\"t\" xmlns:draw=\"d\"";
        let c = format!("<office:document-content {ns}><draw:page><draw:frame><draw:text-box><text:p>Resumen</text:p></draw:text-box></draw:frame><draw:frame><draw:text-box><text:p>Una frase completa.</text:p></draw:text-box></draw:frame></draw:page></office:document-content>");
        let md = crate::render::to_markdown(&read_odp(zip(&[("content.xml", &c)])).unwrap());
        assert_eq!(md, "# Resumen\n\nUna frase completa.\n");
        assert!(read_pptx(b"no es un zip".to_vec()).is_err());
        assert!(read_pptx(zip(&[("ppt/presentation.xml", "<p:presentation/>")])).is_err());
        assert!(read_odp(zip(&[("content.xml", "<a/>")])).is_err());
    }
}
