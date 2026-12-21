//! Modelo → presentaciones ODP y PPTX. El título de nivel más alto abre cada diapositiva;
//! las listas, tablas y párrafos van en el cuerpo y las citas «Notas:» pasan a notas del orador (solo ODP).
use crate::model::*;
use crate::odt_write::esc;
use crate::zipio::Builder;
use onwc_core::Result;

#[derive(Default)]
struct Slide {
    title: String,
    /// Párrafos y elementos de lista del cuerpo, en orden.
    body: Vec<Item>,
    tables: Vec<Vec<Vec<String>>>,
    notes: String,
}

#[derive(Clone)]
enum Item {
    Para(Vec<Run>),
    Bullet {
        level: usize,
        ordered: Option<u32>,
        runs: Vec<Run>,
    },
}

#[derive(Clone)]
struct Run {
    text: String,
    bold: bool,
    italic: bool,
    br: bool,
}

fn runs(inl: &[Inline], bold: bool, italic: bool, out: &mut Vec<Run>) {
    for i in inl {
        match i {
            Inline::Text(t) | Inline::Code(t) => out.push(Run {
                text: t.clone(),
                bold,
                italic,
                br: false,
            }),
            Inline::Bold(c) => runs(c, true, italic, out),
            Inline::Italic(c) => runs(c, bold, true, out),
            Inline::Strike(c) => runs(c, bold, italic, out),
            Inline::Link { children, .. } => runs(children, bold, italic, out),
            Inline::Break => out.push(Run {
                text: String::new(),
                bold,
                italic,
                br: true,
            }),
        }
    }
}

fn list_items(ordered: bool, start: u32, items: &[Vec<Block>], level: usize, out: &mut Vec<Item>) {
    for (k, it) in items.iter().enumerate() {
        let num = ordered.then_some(start + k as u32);
        for b in it {
            match b {
                Block::Para(p) => {
                    let mut r = Vec::new();
                    runs(p, false, false, &mut r);
                    out.push(Item::Bullet {
                        level,
                        ordered: num,
                        runs: r,
                    });
                }
                Block::List {
                    ordered,
                    start,
                    items,
                } => list_items(*ordered, *start, items, level + 1, out),
                other => push_block(other, &mut Slide::default(), out),
            }
        }
    }
}

fn push_block(b: &Block, slide: &mut Slide, body: &mut Vec<Item>) {
    match b {
        Block::Para(p) => {
            let mut r = Vec::new();
            runs(p, false, false, &mut r);
            body.push(Item::Para(r));
        }
        Block::Heading(_, h) => {
            let mut r = Vec::new();
            runs(h, true, false, &mut r);
            body.push(Item::Para(r));
        }
        Block::List {
            ordered,
            start,
            items,
        } => list_items(*ordered, *start, items, 0, body),
        Block::Code(c) => {
            for line in c.lines() {
                body.push(Item::Para(vec![Run {
                    text: line.to_string(),
                    bold: false,
                    italic: false,
                    br: false,
                }]));
            }
        }
        Block::Quote(inner) => {
            let first = inner.first().and_then(|b| {
                if let Block::Para(p) = b {
                    Some(p)
                } else {
                    None
                }
            });
            if let Some(p) = first {
                let t = plain(p);
                if let Some(rest) = t.strip_prefix("Notas:") {
                    slide.notes = rest.trim().to_string();
                    return;
                }
            }
            for b in inner {
                let mut tmp = Vec::new();
                push_block(b, slide, &mut tmp);
                for it in tmp {
                    body.push(match it {
                        Item::Para(mut r) => {
                            r.iter_mut().for_each(|x| x.italic = true);
                            Item::Para(r)
                        }
                        other => other,
                    });
                }
            }
        }
        Block::Table(rows) => slide.tables.push(
            rows.iter()
                .map(|r| r.iter().map(|c| plain(c)).collect())
                .collect(),
        ),
        Block::Rule => {}
    }
}

fn split(doc: &Document) -> Vec<Slide> {
    let level = doc
        .blocks
        .iter()
        .filter_map(|b| {
            if let Block::Heading(l, _) = b {
                Some(*l)
            } else {
                None
            }
        })
        .min();
    let mut slides: Vec<Slide> = Vec::new();
    for b in &doc.blocks {
        match (b, level) {
            (Block::Heading(l, h), Some(top)) if *l == top => slides.push(Slide {
                title: plain(h).replace('\n', " "),
                ..Default::default()
            }),
            (Block::Rule, _) => {
                if slides
                    .last()
                    .is_some_and(|s| !s.title.is_empty() || !s.body.is_empty())
                {
                    // Una regla separa diapositivas solo si no va seguida de un título; se resuelve al ver el siguiente bloque.
                }
            }
            _ => {
                if slides.is_empty() {
                    slides.push(Slide::default());
                }
                let mut slide = slides.pop().unwrap_or_default();
                let mut body = std::mem::take(&mut slide.body);
                push_block(b, &mut slide, &mut body);
                slide.body = body;
                slides.push(slide);
            }
        }
    }
    if slides.is_empty() {
        slides.push(Slide::default());
    }
    slides
}

const MAX_TABLE_COLS: usize = 12;

// ------------------------------------------------------------------- ODP

fn odp_runs(rs: &[Run], out: &mut String) {
    for r in rs {
        if r.br {
            out.push_str("<text:line-break/>");
            continue;
        }
        let mut t = String::new();
        crate::odt_write::text(&r.text, &mut t);
        match (r.bold, r.italic) {
            (true, true) => out.push_str(&format!(
                "<text:span text:style-name=\"TBI\">{t}</text:span>"
            )),
            (true, false) => out.push_str(&format!(
                "<text:span text:style-name=\"TB\">{t}</text:span>"
            )),
            (false, true) => out.push_str(&format!(
                "<text:span text:style-name=\"TI\">{t}</text:span>"
            )),
            _ => out.push_str(&t),
        }
    }
}

fn odp_body(items: &[Item]) -> String {
    let mut s = String::new();
    let mut depth = 0usize;
    for it in items {
        match it {
            Item::Para(r) => {
                while depth > 0 {
                    s.push_str("</text:list-item></text:list>");
                    depth -= 1;
                }
                s.push_str("<text:p text:style-name=\"P1\">");
                odp_runs(r, &mut s);
                s.push_str("</text:p>");
            }
            Item::Bullet {
                level,
                runs,
                ordered,
            } => {
                let want = level + 1;
                if depth == 0 {
                    let style = if ordered.is_some() { "L2" } else { "L1" };
                    s.push_str(&format!(
                        "<text:list text:style-name=\"{style}\"><text:list-item>"
                    ));
                    depth = 1;
                } else if want <= depth {
                    s.push_str("</text:list-item>");
                    while depth > want {
                        s.push_str("</text:list></text:list-item>");
                        depth -= 1;
                    }
                    s.push_str("<text:list-item>");
                }
                while depth < want {
                    s.push_str("<text:list><text:list-item>");
                    depth += 1;
                }
                s.push_str("<text:p text:style-name=\"P2\">");
                odp_runs(runs, &mut s);
                s.push_str("</text:p>");
            }
        }
    }
    while depth > 0 {
        s.push_str("</text:list-item></text:list>");
        depth -= 1;
    }
    s
}

pub fn write_odp(doc: &Document) -> Result<Vec<u8>> {
    let slides = split(doc);
    let mut pages = String::new();
    for (i, s) in slides.iter().enumerate() {
        pages.push_str(&format!("<draw:page draw:name=\"page{}\" draw:style-name=\"dp1\" draw:master-page-name=\"Default\">", i + 1));
        if !s.title.is_empty() {
            pages.push_str(&format!(
                "<draw:frame presentation:style-name=\"pr1\" draw:layer=\"layout\" svg:width=\"25.2cm\" svg:height=\"2.6cm\" svg:x=\"1.4cm\" svg:y=\"0.8cm\" presentation:class=\"title\" presentation:user-transformed=\"true\"><draw:text-box><text:p text:style-name=\"P3\">{}</text:p></draw:text-box></draw:frame>",
                esc(&s.title)
            ));
        }
        let has_table = !s.tables.is_empty();
        if !s.body.is_empty() {
            let h = if has_table { "4.2cm" } else { "10.2cm" };
            pages.push_str(&format!(
                "<draw:frame draw:style-name=\"gr2\" draw:layer=\"layout\" svg:width=\"25.2cm\" svg:height=\"{h}\" svg:x=\"1.4cm\" svg:y=\"3.8cm\" ><draw:text-box>{}</draw:text-box></draw:frame>",
                odp_body(&s.body)
            ));
        }
        let mut y = if s.body.is_empty() { 3.8 } else { 8.4 };
        for t in &s.tables {
            let cols = t
                .iter()
                .map(Vec::len)
                .max()
                .unwrap_or(0)
                .clamp(1, MAX_TABLE_COLS);
            let rows = t.len().max(1);
            let h = (rows as f64 * 0.9).min(15.75 - y - 0.4).max(1.0);
            pages.push_str(&format!(
                "<draw:frame draw:style-name=\"gr1\" draw:layer=\"layout\" svg:width=\"25.2cm\" svg:height=\"{h:.2}cm\" svg:x=\"1.4cm\" svg:y=\"{y:.2}cm\"><table:table table:name=\"Tabla{}\">",
                i + 1
            ));
            pages.push_str(&format!(
                "<table:table-column table:number-columns-repeated=\"{cols}\"/>"
            ));
            for (ri, r) in t.iter().enumerate() {
                pages.push_str("<table:table-row>");
                for c in 0..cols {
                    let txt = r.get(c).map_or("", String::as_str);
                    let style = if ri == 0 { "TB" } else { "TN" };
                    let mut x = String::new();
                    crate::odt_write::text(txt, &mut x);
                    pages.push_str(&format!("<table:table-cell table:style-name=\"ce1\" office:value-type=\"string\"><text:p><text:span text:style-name=\"{style}\">{x}</text:span></text:p></table:table-cell>"));
                }
                pages.push_str("</table:table-row>");
            }
            pages.push_str("</table:table></draw:frame>");
            y += h + 0.4;
        }
        if !s.notes.is_empty() {
            pages.push_str(&format!(
                "<presentation:notes draw:style-name=\"dp2\"><draw:frame presentation:style-name=\"pr3\" draw:layer=\"layout\" svg:width=\"17cm\" svg:height=\"12cm\" svg:x=\"2cm\" svg:y=\"13cm\" presentation:class=\"notes\" presentation:placeholder=\"true\"><draw:text-box><text:p>{}</text:p></draw:text-box></draw:frame></presentation:notes>",
                esc(&s.notes)
            ));
        }
        pages.push_str("</draw:page>");
    }
    let ns = "xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" xmlns:style=\"urn:oasis:names:tc:opendocument:xmlns:style:1.0\" xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\" xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\" xmlns:draw=\"urn:oasis:names:tc:opendocument:xmlns:drawing:1.0\" xmlns:fo=\"urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0\" xmlns:presentation=\"urn:oasis:names:tc:opendocument:xmlns:presentation:1.0\" xmlns:svg=\"urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0\"";
    let styles_auto = "<style:style style:name=\"dp1\" style:family=\"drawing-page\"/><style:style style:name=\"dp2\" style:family=\"drawing-page\"/>\
<style:style style:name=\"gr1\" style:family=\"graphic\"><style:graphic-properties draw:stroke=\"none\" draw:fill=\"none\"/></style:style>\
<style:style style:name=\"gr2\" style:family=\"graphic\"><style:graphic-properties draw:stroke=\"none\" draw:fill=\"none\" draw:auto-grow-height=\"false\" draw:textarea-vertical-align=\"top\" fo:padding-top=\"0.1cm\" fo:padding-left=\"0.25cm\" fo:padding-right=\"0.25cm\" fo:padding-bottom=\"0.1cm\"/></style:style>\
<style:style style:name=\"pr1\" style:family=\"presentation\" style:parent-style-name=\"Default-title\"><style:graphic-properties draw:fill=\"none\" draw:stroke=\"none\" draw:auto-grow-height=\"false\"/></style:style>\
<style:style style:name=\"pr2\" style:family=\"presentation\" style:parent-style-name=\"Default-outline1\"><style:graphic-properties draw:fill=\"none\" draw:stroke=\"none\" draw:auto-grow-height=\"false\"/></style:style>\
<style:style style:name=\"pr3\" style:family=\"presentation\" style:parent-style-name=\"Default-notes\"><style:graphic-properties draw:fill=\"none\" draw:stroke=\"none\"/></style:style>\
<style:style style:name=\"P1\" style:family=\"paragraph\"><style:text-properties fo:font-size=\"20pt\" fo:font-family=\"Arial\"/></style:style>\
<style:style style:name=\"P2\" style:family=\"paragraph\"><style:text-properties fo:font-size=\"20pt\" fo:font-family=\"Arial\"/></style:style>\
<style:style style:name=\"P3\" style:family=\"paragraph\"><style:text-properties fo:font-size=\"32pt\" fo:font-weight=\"bold\" fo:font-family=\"Arial\"/></style:style>\
<style:style style:name=\"TB\" style:family=\"text\"><style:text-properties fo:font-weight=\"bold\" fo:color=\"#000000\"/></style:style>\
<style:style style:name=\"TI\" style:family=\"text\"><style:text-properties fo:font-style=\"italic\"/></style:style>\
<style:style style:name=\"TBI\" style:family=\"text\"><style:text-properties fo:font-weight=\"bold\" fo:font-style=\"italic\"/></style:style>\
<style:style style:name=\"TN\" style:family=\"text\"><style:text-properties fo:font-size=\"16pt\" fo:font-family=\"Arial\" fo:color=\"#000000\"/></style:style>\
<style:style style:name=\"ce1\" style:family=\"table-cell\"><style:table-cell-properties fo:background-color=\"#ffffff\" fo:border=\"0.5pt solid #808080\" fo:padding=\"0.1cm\"/></style:style>\
<text:list-style style:name=\"L1\">\
<text:list-level-style-bullet text:level=\"1\" text:bullet-char=\"●\" text:bullet-relative-size=\"45%\"><style:list-level-properties text:space-before=\"0.0cm\" text:min-label-width=\"0.9cm\"/><style:text-properties fo:font-size=\"20pt\" fo:font-family=\"Arial\"/></text:list-level-style-bullet>\
<text:list-level-style-bullet text:level=\"2\" text:bullet-char=\"–\" text:bullet-relative-size=\"100%\"><style:list-level-properties text:space-before=\"0.9cm\" text:min-label-width=\"0.9cm\"/><style:text-properties fo:font-size=\"20pt\" fo:font-family=\"Arial\"/></text:list-level-style-bullet>\
<text:list-level-style-bullet text:level=\"3\" text:bullet-char=\"●\" text:bullet-relative-size=\"45%\"><style:list-level-properties text:space-before=\"1.8cm\" text:min-label-width=\"0.9cm\"/><style:text-properties fo:font-size=\"20pt\" fo:font-family=\"Arial\"/></text:list-level-style-bullet>\
</text:list-style>\
<text:list-style style:name=\"L2\">\
<text:list-level-style-number text:level=\"1\" style:num-suffix=\".\" style:num-format=\"1\"><style:list-level-properties text:space-before=\"0.0cm\" text:min-label-width=\"0.9cm\"/><style:text-properties fo:font-size=\"20pt\" fo:font-family=\"Arial\"/></text:list-level-style-number>\
<text:list-level-style-number text:level=\"2\" style:num-suffix=\".\" style:num-format=\"1\"><style:list-level-properties text:space-before=\"0.9cm\" text:min-label-width=\"0.9cm\"/><style:text-properties fo:font-size=\"20pt\" fo:font-family=\"Arial\"/></text:list-level-style-number>\
</text:list-style>";
    let content = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<office:document-content {ns} office:version=\"1.3\"><office:automatic-styles>{styles_auto}</office:automatic-styles><office:body><office:presentation>{pages}</office:presentation></office:body></office:document-content>"
    );
    let styles = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<office:document-styles {ns} office:version=\"1.3\"><office:styles>\
<style:style style:name=\"Default-title\" style:family=\"presentation\"><style:graphic-properties draw:fill=\"none\" draw:stroke=\"none\"/></style:style>\
<style:style style:name=\"Default-outline1\" style:family=\"presentation\"><style:graphic-properties draw:fill=\"none\" draw:stroke=\"none\"/></style:style>\
<style:style style:name=\"Default-notes\" style:family=\"presentation\"><style:graphic-properties draw:fill=\"none\" draw:stroke=\"none\"/></style:style>\
</office:styles><office:automatic-styles><style:page-layout style:name=\"PM1\"><style:page-layout-properties fo:margin-top=\"0cm\" fo:margin-bottom=\"0cm\" fo:margin-left=\"0cm\" fo:margin-right=\"0cm\" fo:page-width=\"28cm\" fo:page-height=\"15.75cm\" style:print-orientation=\"landscape\"/></style:page-layout></office:automatic-styles>\
<office:master-styles><style:master-page style:name=\"Default\" style:page-layout-name=\"PM1\"/></office:master-styles></office:document-styles>"
    );
    let manifest = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<manifest:manifest xmlns:manifest=\"urn:oasis:names:tc:opendocument:xmlns:manifest:1.0\" manifest:version=\"1.3\"><manifest:file-entry manifest:full-path=\"/\" manifest:version=\"1.3\" manifest:media-type=\"application/vnd.oasis.opendocument.presentation\"/><manifest:file-entry manifest:full-path=\"content.xml\" manifest:media-type=\"text/xml\"/><manifest:file-entry manifest:full-path=\"styles.xml\" manifest:media-type=\"text/xml\"/></manifest:manifest>";
    let mut z = Builder::new();
    z.add_stored(
        "mimetype",
        b"application/vnd.oasis.opendocument.presentation",
    )?;
    z.add("META-INF/manifest.xml", manifest.as_bytes())?;
    z.add("content.xml", content.as_bytes())?;
    z.add("styles.xml", styles.as_bytes())?;
    z.finish()
}

// ------------------------------------------------------------------ PPTX

const A: &str = "xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\"";
const R: &str = "xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"";
const P: &str = "xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"";
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";
const GRP: &str = "<p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"0\" cy=\"0\"/><a:chOff x=\"0\" y=\"0\"/><a:chExt cx=\"0\" cy=\"0\"/></a:xfrm></p:grpSpPr>";

fn pptx_runs(rs: &[Run], out: &mut String) {
    for r in rs {
        if r.br {
            out.push_str("<a:br><a:rPr lang=\"es-ES\"/></a:br>");
            continue;
        }
        let attrs = format!(
            "{}{}",
            if r.bold { " b=\"1\"" } else { "" },
            if r.italic { " i=\"1\"" } else { "" }
        );
        out.push_str(&format!(
            "<a:r><a:rPr lang=\"es-ES\"{attrs}/><a:t>{}</a:t></a:r>",
            esc(&r.text)
        ));
    }
}

fn pptx_body_paras(items: &[Item]) -> String {
    let mut s = String::new();
    for it in items {
        match it {
            Item::Para(r) => {
                s.push_str("<a:p><a:pPr marL=\"0\" indent=\"0\"><a:buNone/></a:pPr>");
                pptx_runs(r, &mut s);
                s.push_str("</a:p>");
            }
            Item::Bullet {
                level,
                ordered,
                runs,
            } => {
                let lvl = (*level).min(8);
                let bullet = match ordered {
                    Some(_) => {
                        "<a:buFont typeface=\"+mj-lt\"/><a:buAutoNum type=\"arabicPeriod\"/>"
                    }
                    None => "",
                };
                s.push_str(&format!("<a:p><a:pPr lvl=\"{lvl}\">{bullet}</a:pPr>"));
                pptx_runs(runs, &mut s);
                s.push_str("</a:p>");
            }
        }
    }
    s
}

fn pptx_table(rows: &[Vec<String>], x: i64, y: i64, w: i64, id: usize) -> String {
    let cols = rows
        .iter()
        .map(Vec::len)
        .max()
        .unwrap_or(1)
        .clamp(1, MAX_TABLE_COLS);
    let col_w = w / cols as i64;
    let row_h: i64 = 370_840;
    let border = |side: &str| {
        format!("<a:{side} w=\"12700\"><a:solidFill><a:srgbClr val=\"808080\"/></a:solidFill></a:{side}>")
    };
    let borders = format!(
        "{}{}{}{}",
        border("lnL"),
        border("lnR"),
        border("lnT"),
        border("lnB")
    );
    let mut s = format!(
        "<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id=\"{id}\" name=\"Tabla {id}\"/><p:cNvGraphicFramePr><a:graphicFrameLocks noGrp=\"1\"/></p:cNvGraphicFramePr><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x=\"{x}\" y=\"{y}\"/><a:ext cx=\"{}\" cy=\"{}\"/></p:xfrm><a:graphic><a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/table\"><a:tbl><a:tblPr firstRow=\"1\"/><a:tblGrid>",
        col_w * cols as i64,
        row_h * rows.len() as i64
    );
    for _ in 0..cols {
        s.push_str(&format!("<a:gridCol w=\"{col_w}\"/>"));
    }
    s.push_str("</a:tblGrid>");
    for (ri, r) in rows.iter().enumerate() {
        s.push_str(&format!("<a:tr h=\"{row_h}\">"));
        for c in 0..cols {
            let t = r.get(c).map_or("", String::as_str);
            let b = if ri == 0 { " b=\"1\"" } else { "" };
            let fill = if ri == 0 {
                "<a:solidFill><a:srgbClr val=\"E7E6E6\"/></a:solidFill>"
            } else {
                ""
            };
            s.push_str(&format!(
                "<a:tc><a:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr lang=\"es-ES\" sz=\"1400\"{b}/><a:t>{}</a:t></a:r></a:p></a:txBody><a:tcPr>{borders}{fill}</a:tcPr></a:tc>",
                esc(t)
            ));
        }
        s.push_str("</a:tr>");
    }
    s.push_str("</a:tbl></a:graphicData></a:graphic></p:graphicFrame>");
    s
}

fn pptx_slide(s: &Slide) -> String {
    let mut shapes = String::new();
    let mut id = 2;
    if !s.title.is_empty() {
        shapes.push_str(&format!(
            "<p:sp><p:nvSpPr><p:cNvPr id=\"{id}\" name=\"Título {id}\"/><p:cNvSpPr><a:spLocks noGrp=\"1\"/></p:cNvSpPr><p:nvPr><p:ph type=\"title\"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr><a:normAutofit/></a:bodyPr><a:lstStyle/><a:p><a:r><a:rPr lang=\"es-ES\"/><a:t>{}</a:t></a:r></a:p></p:txBody></p:sp>",
            esc(&s.title)
        ));
        id += 1;
    }
    let has_table = !s.tables.is_empty();
    if !s.body.is_empty() {
        let xfrm = if has_table {
            "<a:xfrm><a:off x=\"609600\" y=\"1600200\"/><a:ext cx=\"10972800\" cy=\"1700000\"/></a:xfrm>"
        } else {
            ""
        };
        shapes.push_str(&format!(
            "<p:sp><p:nvSpPr><p:cNvPr id=\"{id}\" name=\"Contenido {id}\"/><p:cNvSpPr><a:spLocks noGrp=\"1\"/></p:cNvSpPr><p:nvPr><p:ph idx=\"1\"/></p:nvPr></p:nvSpPr><p:spPr>{xfrm}</p:spPr><p:txBody><a:bodyPr><a:normAutofit/></a:bodyPr><a:lstStyle/>{}</p:txBody></p:sp>",
            pptx_body_paras(&s.body)
        ));
        id += 1;
    }
    let mut y: i64 = if s.body.is_empty() {
        1_600_200
    } else {
        3_400_000
    };
    for t in &s.tables {
        shapes.push_str(&pptx_table(t, 609_600, y, 10_972_800, id));
        y += 370_840 * t.len() as i64 + 200_000;
        id += 1;
    }
    format!("{XML}<p:sld {A} {R} {P}><p:cSld><p:spTree>{GRP}{shapes}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>")
}

fn theme() -> String {
    let fill = "<a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill>";
    let ln = "<a:ln w=\"6350\" cap=\"flat\" cmpd=\"sng\" algn=\"ctr\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill><a:prstDash val=\"solid\"/></a:ln>";
    format!(
        "{XML}<a:theme {A} name=\"OwnConv\"><a:themeElements><a:clrScheme name=\"OwnConv\">\
<a:dk1><a:srgbClr val=\"000000\"/></a:dk1><a:lt1><a:srgbClr val=\"FFFFFF\"/></a:lt1><a:dk2><a:srgbClr val=\"44546A\"/></a:dk2><a:lt2><a:srgbClr val=\"E7E6E6\"/></a:lt2>\
<a:accent1><a:srgbClr val=\"4472C4\"/></a:accent1><a:accent2><a:srgbClr val=\"ED7D31\"/></a:accent2><a:accent3><a:srgbClr val=\"A5A5A5\"/></a:accent3><a:accent4><a:srgbClr val=\"FFC000\"/></a:accent4><a:accent5><a:srgbClr val=\"5B9BD5\"/></a:accent5><a:accent6><a:srgbClr val=\"70AD47\"/></a:accent6>\
<a:hlink><a:srgbClr val=\"0563C1\"/></a:hlink><a:folHlink><a:srgbClr val=\"954F72\"/></a:folHlink></a:clrScheme>\
<a:fontScheme name=\"OwnConv\"><a:majorFont><a:latin typeface=\"Calibri Light\"/><a:ea typeface=\"\"/><a:cs typeface=\"\"/></a:majorFont><a:minorFont><a:latin typeface=\"Calibri\"/><a:ea typeface=\"\"/><a:cs typeface=\"\"/></a:minorFont></a:fontScheme>\
<a:fmtScheme name=\"OwnConv\"><a:fillStyleLst>{fill}{fill}{fill}</a:fillStyleLst><a:lnStyleLst>{ln}{ln}{ln}</a:lnStyleLst>\
<a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst>\
<a:bgFillStyleLst>{fill}{fill}{fill}</a:bgFillStyleLst></a:fmtScheme></a:themeElements></a:theme>"
    )
}

fn master() -> String {
    let lvl = |n: usize, sz: u32, mar: u32| {
        format!("<a:lvl{n}pPr marL=\"{mar}\" indent=\"-285750\" algn=\"l\"><a:spcBef><a:spcPts val=\"600\"/></a:spcBef><a:buFont typeface=\"Arial\"/><a:buChar char=\"•\"/><a:defRPr sz=\"{sz}\" kern=\"1200\"><a:solidFill><a:schemeClr val=\"tx1\"/></a:solidFill><a:latin typeface=\"+mn-lt\"/></a:defRPr></a:lvl{n}pPr>")
    };
    let body_levels: String = (1..=9)
        .map(|n| {
            lvl(
                n,
                if n == 1 { 2400 } else { 2000 },
                228_600 + 457_200 * (n as u32 - 1),
            )
        })
        .collect();
    format!(
        "{XML}<p:sldMaster {A} {R} {P}><p:cSld><p:bg><p:bgRef idx=\"1001\"><a:schemeClr val=\"bg1\"/></p:bgRef></p:bg><p:spTree>{GRP}\
<p:sp><p:nvSpPr><p:cNvPr id=\"2\" name=\"Título\"/><p:cNvSpPr><a:spLocks noGrp=\"1\"/></p:cNvSpPr><p:nvPr><p:ph type=\"title\"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x=\"609600\" y=\"274638\"/><a:ext cx=\"10972800\" cy=\"1143000\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr vert=\"horz\" anchor=\"ctr\"><a:normAutofit/></a:bodyPr><a:lstStyle/><a:p><a:r><a:rPr lang=\"es-ES\"/><a:t>Título</a:t></a:r></a:p></p:txBody></p:sp>\
<p:sp><p:nvSpPr><p:cNvPr id=\"3\" name=\"Contenido\"/><p:cNvSpPr><a:spLocks noGrp=\"1\"/></p:cNvSpPr><p:nvPr><p:ph type=\"body\" idx=\"1\"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x=\"609600\" y=\"1600200\"/><a:ext cx=\"10972800\" cy=\"4525963\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr vert=\"horz\"><a:normAutofit/></a:bodyPr><a:lstStyle/><a:p><a:pPr lvl=\"0\"/><a:r><a:rPr lang=\"es-ES\"/><a:t>Texto</a:t></a:r></a:p></p:txBody></p:sp>\
</p:spTree></p:cSld>\
<p:clrMap bg1=\"lt1\" tx1=\"dk1\" bg2=\"lt2\" tx2=\"dk2\" accent1=\"accent1\" accent2=\"accent2\" accent3=\"accent3\" accent4=\"accent4\" accent5=\"accent5\" accent6=\"accent6\" hlink=\"hlink\" folHlink=\"folHlink\"/>\
<p:sldLayoutIdLst><p:sldLayoutId id=\"2147483649\" r:id=\"rId1\"/></p:sldLayoutIdLst>\
<p:txStyles><p:titleStyle><a:lvl1pPr algn=\"l\"><a:defRPr sz=\"3600\" b=\"1\" kern=\"1200\"><a:solidFill><a:schemeClr val=\"tx1\"/></a:solidFill><a:latin typeface=\"+mj-lt\"/></a:defRPr></a:lvl1pPr></p:titleStyle>\
<p:bodyStyle>{body_levels}</p:bodyStyle>\
<p:otherStyle><a:defPPr><a:defRPr lang=\"es-ES\"/></a:defPPr></p:otherStyle></p:txStyles></p:sldMaster>"
    )
}

fn layout() -> String {
    format!(
        "{XML}<p:sldLayout {A} {R} {P} type=\"obj\" preserve=\"1\"><p:cSld name=\"Título y objetos\"><p:spTree>{GRP}\
<p:sp><p:nvSpPr><p:cNvPr id=\"2\" name=\"Título\"/><p:cNvSpPr><a:spLocks noGrp=\"1\"/></p:cNvSpPr><p:nvPr><p:ph type=\"title\"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr lang=\"es-ES\"/><a:t>Título</a:t></a:r></a:p></p:txBody></p:sp>\
<p:sp><p:nvSpPr><p:cNvPr id=\"3\" name=\"Contenido\"/><p:cNvSpPr><a:spLocks noGrp=\"1\"/></p:cNvSpPr><p:nvPr><p:ph idx=\"1\"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:pPr lvl=\"0\"/><a:r><a:rPr lang=\"es-ES\"/><a:t>Texto</a:t></a:r></a:p></p:txBody></p:sp>\
</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sldLayout>"
    )
}

fn rels(items: &[(&str, &str, String)]) -> String {
    let mut s = format!("{XML}<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">");
    for (id, ty, target) in items {
        s.push_str(&format!(
            "<Relationship Id=\"{id}\" Type=\"{REL}/{ty}\" Target=\"{target}\"/>"
        ));
    }
    s.push_str("</Relationships>");
    s
}

pub fn write_pptx(doc: &Document) -> Result<Vec<u8>> {
    let slides = split(doc);
    let n = slides.len();
    let mut z = Builder::new();
    let mut ct = format!("{XML}<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/>\
<Override PartName=\"/ppt/presentation.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml\"/>\
<Override PartName=\"/ppt/slideMasters/slideMaster1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml\"/>\
<Override PartName=\"/ppt/slideLayouts/slideLayout1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml\"/>\
<Override PartName=\"/ppt/theme/theme1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.theme+xml\"/>");
    for i in 1..=n {
        ct.push_str(&format!("<Override PartName=\"/ppt/slides/slide{i}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slide+xml\"/>"));
    }
    ct.push_str("</Types>");
    z.add("[Content_Types].xml", ct.as_bytes())?;
    z.add(
        "_rels/.rels",
        rels(&[("rId1", "officeDocument", "ppt/presentation.xml".into())]).as_bytes(),
    )?;
    let ids: String = (1..=n)
        .map(|i| format!("<p:sldId id=\"{}\" r:id=\"rId{}\"/>", 255 + i, i + 1))
        .collect();
    z.add(
        "ppt/presentation.xml",
        format!("{XML}<p:presentation {A} {R} {P} saveSubsetFonts=\"1\"><p:sldMasterIdLst><p:sldMasterId id=\"2147483648\" r:id=\"rId1\"/></p:sldMasterIdLst><p:sldIdLst>{ids}</p:sldIdLst><p:sldSz cx=\"12192000\" cy=\"6858000\"/><p:notesSz cx=\"6858000\" cy=\"9144000\"/></p:presentation>").as_bytes(),
    )?;
    let mut prels: Vec<(String, &str, String)> = vec![(
        "rId1".into(),
        "slideMaster",
        "slideMasters/slideMaster1.xml".into(),
    )];
    for i in 1..=n {
        prels.push((
            format!("rId{}", i + 1),
            "slide",
            format!("slides/slide{i}.xml"),
        ));
    }
    prels.push((format!("rId{}", n + 2), "theme", "theme/theme1.xml".into()));
    let prels_ref: Vec<(&str, &str, String)> = prels
        .iter()
        .map(|(a, b, c)| (a.as_str(), *b, c.clone()))
        .collect();
    z.add(
        "ppt/_rels/presentation.xml.rels",
        rels(&prels_ref).as_bytes(),
    )?;
    z.add("ppt/slideMasters/slideMaster1.xml", master().as_bytes())?;
    z.add(
        "ppt/slideMasters/_rels/slideMaster1.xml.rels",
        rels(&[
            (
                "rId1",
                "slideLayout",
                "../slideLayouts/slideLayout1.xml".into(),
            ),
            ("rId2", "theme", "../theme/theme1.xml".into()),
        ])
        .as_bytes(),
    )?;
    z.add("ppt/slideLayouts/slideLayout1.xml", layout().as_bytes())?;
    z.add(
        "ppt/slideLayouts/_rels/slideLayout1.xml.rels",
        rels(&[(
            "rId1",
            "slideMaster",
            "../slideMasters/slideMaster1.xml".into(),
        )])
        .as_bytes(),
    )?;
    z.add("ppt/theme/theme1.xml", theme().as_bytes())?;
    for (i, s) in slides.iter().enumerate() {
        z.add(
            &format!("ppt/slides/slide{}.xml", i + 1),
            pptx_slide(s).as_bytes(),
        )?;
        z.add(
            &format!("ppt/slides/_rels/slide{}.xml.rels", i + 1),
            rels(&[(
                "rId1",
                "slideLayout",
                "../slideLayouts/slideLayout1.xml".into(),
            )])
            .as_bytes(),
        )?;
    }
    z.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{read_text::from_markdown, render::to_markdown, slides};

    const MD: &str = "# Plan ñandú\n\n- Primero **fuerte**\n  - Sub\n- Segundo\n\n> **Notas:** Decir hola\n\n---\n\n# Datos & más\n\nTexto libre con *énfasis*.\n\n1. uno\n2. dos\n\n| a | b |\n| --- | --- |\n| 1 | dos |\n";

    #[test]
    fn pptx_y_odp_se_leen_de_vuelta() {
        let doc = from_markdown(MD);
        let odp = to_markdown(&slides::read_odp(write_odp(&doc).unwrap()).unwrap());
        assert!(odp.starts_with("# Plan ñandú\n\n- Primero **fuerte**\n  - Sub\n- Segundo\n\n> **Notas:** Decir hola\n\n---\n\n# Datos & más"), "{odp}");
        assert!(
            odp.contains("| a | b |\n| --- | --- |\n| 1 | dos |"),
            "{odp}"
        );
        let pptx = to_markdown(&slides::read_pptx(write_pptx(&doc).unwrap()).unwrap());
        assert!(
            pptx.starts_with(
                "# Plan ñandú\n\n- Primero **fuerte**\n  - Sub\n- Segundo\n\n---\n\n# Datos & más"
            ),
            "{pptx}"
        );
        assert!(pptx.contains("Texto libre con *énfasis*."), "{pptx}");
        assert!(
            pptx.contains("| a | b |\n| --- | --- |\n| 1 | dos |"),
            "{pptx}"
        );
    }

    #[test]
    fn sin_titulos_es_una_sola_diapositiva_y_nivel_mas_alto_decide() {
        let s = split(&from_markdown("solo texto\n\notro párrafo\n"));
        assert_eq!(s.len(), 1);
        let s = split(&from_markdown(
            "## A\n\ntexto\n\n### sub\n\nmás\n\n## B\n\nfin\n",
        ));
        assert_eq!(
            s.len(),
            2,
            "el nivel más alto presente (2) abre las diapositivas"
        );
        assert_eq!(s[0].title, "A");
        let s = split(&Document::default());
        assert_eq!(s.len(), 1);
    }
}
