//! Modelo → DOCX (Office Open XML mínimo y válido).
use crate::model::*;
use crate::zipio::Builder;
use onwc_core::Result;

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in xml_clean(s).chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            c => o.push(c),
        }
    }
    o
}

#[derive(Clone, Copy, Default)]
struct Fmt {
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
    link: bool,
}

impl Fmt {
    fn rpr(self) -> String {
        let mut s = String::new();
        if self.link {
            s.push_str("<w:rStyle w:val=\"Hyperlink\"/>");
        }
        if self.code {
            s.push_str(
                "<w:rFonts w:ascii=\"Courier New\" w:hAnsi=\"Courier New\" w:cs=\"Courier New\"/>",
            );
        }
        if self.bold {
            s.push_str("<w:b/>");
        }
        if self.italic {
            s.push_str("<w:i/>");
        }
        if self.strike {
            s.push_str("<w:strike/>");
        }
        if s.is_empty() {
            s
        } else {
            format!("<w:rPr>{s}</w:rPr>")
        }
    }
}

struct W {
    rels: Vec<String>,
    /// Inicios de numeración de las listas ordenadas (numId = 3 + índice).
    ordered_starts: Vec<u32>,
}

impl W {
    fn text_runs(&self, t: &str, f: Fmt, out: &mut String) {
        let rpr = f.rpr();
        let mut seg = String::new();
        let flush = |seg: &mut String, out: &mut String| {
            if !seg.is_empty() {
                out.push_str(&format!(
                    "<w:r>{rpr}<w:t xml:space=\"preserve\">{}</w:t></w:r>",
                    esc(seg)
                ));
                seg.clear();
            }
        };
        for c in xml_clean(t).chars() {
            match c {
                '\t' => {
                    flush(&mut seg, out);
                    out.push_str(&format!("<w:r>{rpr}<w:tab/></w:r>"));
                }
                '\n' | '\r' => {
                    flush(&mut seg, out);
                    if c == '\n' {
                        out.push_str(&format!("<w:r>{rpr}<w:br/></w:r>"));
                    }
                }
                c => seg.push(c),
            }
        }
        flush(&mut seg, out);
    }

    fn inlines(&mut self, inl: &[Inline], f: Fmt, out: &mut String) {
        for i in inl {
            match i {
                Inline::Text(t) => self.text_runs(t, f, out),
                Inline::Code(t) => self.text_runs(t, Fmt { code: true, ..f }, out),
                Inline::Bold(c) => self.inlines(c, Fmt { bold: true, ..f }, out),
                Inline::Italic(c) => self.inlines(c, Fmt { italic: true, ..f }, out),
                Inline::Strike(c) => self.inlines(c, Fmt { strike: true, ..f }, out),
                Inline::Break => out.push_str(&format!("<w:r>{}<w:br/></w:r>", f.rpr())),
                Inline::Link { url, children } => {
                    if safe_url(url) {
                        self.rels.push(url.clone());
                        let id = self.rels.len() + 10;
                        out.push_str(&format!("<w:hyperlink r:id=\"rId{id}\" w:history=\"1\">"));
                        self.inlines(children, Fmt { link: true, ..f }, out);
                        out.push_str("</w:hyperlink>");
                    } else {
                        self.inlines(children, f, out);
                    }
                }
            }
        }
    }

    fn para(&mut self, ppr: &str, inl: &[Inline], f: Fmt, out: &mut String) {
        out.push_str("<w:p>");
        if !ppr.is_empty() {
            out.push_str(&format!("<w:pPr>{ppr}</w:pPr>"));
        }
        self.inlines(inl, f, out);
        out.push_str("</w:p>");
    }

    fn blocks(&mut self, blocks: &[Block], level: usize, quote: bool, out: &mut String) {
        let base = if quote {
            "<w:pStyle w:val=\"Quote\"/>"
        } else {
            ""
        };
        for b in blocks {
            match b {
                Block::Heading(n, i) => {
                    self.para(&format!("<w:pStyle w:val=\"Heading{n}\"/>"), i, Fmt::default(), out)
                }
                Block::Para(i) => self.para(base, i, Fmt::default(), out),
                Block::Code(c) => {
                    for line in c.split('\n') {
                        self.para("<w:pStyle w:val=\"Code\"/>", &[Inline::Text(line.into())], Fmt::default(), out);
                    }
                }
                Block::Quote(c) => self.blocks(c, level, true, out),
                Block::Rule => out.push_str(
                    "<w:p><w:pPr><w:pBdr><w:bottom w:val=\"single\" w:sz=\"6\" w:space=\"1\" w:color=\"808080\"/></w:pBdr></w:pPr></w:p>",
                ),
                Block::Table(rows) => self.table(rows, out),
                Block::List { ordered, start, items } => {
                    let num_id = if *ordered {
                        self.ordered_starts.push(*start);
                        2 + self.ordered_starts.len()
                    } else {
                        1
                    };
                    let lvl = level.min(8);
                    for item in items {
                        let mut first = true;
                        for blk in item {
                            match blk {
                                Block::Para(i) | Block::Heading(_, i) => {
                                    let ppr = if first {
                                        format!(
                                            "<w:pStyle w:val=\"ListParagraph\"/><w:numPr><w:ilvl w:val=\"{lvl}\"/><w:numId w:val=\"{num_id}\"/></w:numPr>"
                                        )
                                    } else {
                                        format!("<w:ind w:left=\"{}\"/>", 720 * (lvl + 1))
                                    };
                                    self.para(&ppr, i, Fmt::default(), out);
                                    first = false;
                                }
                                Block::List { .. } => self.blocks(std::slice::from_ref(blk), level + 1, quote, out),
                                other => self.blocks(std::slice::from_ref(other), level, quote, out),
                            }
                        }
                        if first {
                            // Elemento vacío: conserva el marcador.
                            self.para(
                                &format!("<w:pStyle w:val=\"ListParagraph\"/><w:numPr><w:ilvl w:val=\"{lvl}\"/><w:numId w:val=\"{num_id}\"/></w:numPr>"),
                                &[],
                                Fmt::default(),
                                out,
                            );
                        }
                    }
                }
            }
        }
    }

    fn table(&mut self, rows: &[Vec<Vec<Inline>>], out: &mut String) {
        let cols = rows.iter().map(Vec::len).max().unwrap_or(0).max(1);
        out.push_str("<w:tbl><w:tblPr><w:tblStyle w:val=\"TableGrid\"/><w:tblW w:w=\"5000\" w:type=\"pct\"/></w:tblPr><w:tblGrid>");
        for _ in 0..cols {
            out.push_str(&format!("<w:gridCol w:w=\"{}\"/>", 9000 / cols));
        }
        out.push_str("</w:tblGrid>");
        for (r, row) in rows.iter().enumerate() {
            out.push_str("<w:tr>");
            if r == 0 {
                out.push_str("<w:trPr><w:tblHeader/></w:trPr>");
            }
            for c in 0..cols {
                out.push_str("<w:tc><w:tcPr><w:tcW w:w=\"0\" w:type=\"auto\"/></w:tcPr>");
                let empty = Vec::new();
                let cell = row.get(c).unwrap_or(&empty);
                self.para(
                    "",
                    cell,
                    Fmt {
                        bold: r == 0,
                        ..Fmt::default()
                    },
                    out,
                );
                out.push_str("</w:tc>");
            }
            out.push_str("</w:tr>");
        }
        out.push_str("</w:tbl><w:p/>");
    }
}

const NS: &str = "xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"";

fn styles() -> String {
    let sizes = [40, 32, 28, 26, 24, 22];
    let mut s = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<w:styles {NS}>\
<w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii=\"Calibri\" w:hAnsi=\"Calibri\" w:cs=\"Calibri\" w:eastAsia=\"Calibri\"/><w:sz w:val=\"22\"/><w:szCs w:val=\"22\"/></w:rPr></w:rPrDefault>\
<w:pPrDefault><w:pPr><w:spacing w:after=\"160\" w:line=\"264\" w:lineRule=\"auto\"/></w:pPr></w:pPrDefault></w:docDefaults>\
<w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\"><w:name w:val=\"Normal\"/><w:qFormat/></w:style>\
<w:style w:type=\"character\" w:default=\"1\" w:styleId=\"DefaultParagraphFont\"><w:name w:val=\"Default Paragraph Font\"/><w:uiPriority w:val=\"1\"/><w:semiHidden/></w:style>"
    );
    for (i, sz) in sizes.iter().enumerate() {
        let n = i + 1;
        s.push_str(&format!(
            "<w:style w:type=\"paragraph\" w:styleId=\"Heading{n}\"><w:name w:val=\"heading {n}\"/><w:basedOn w:val=\"Normal\"/><w:next w:val=\"Normal\"/><w:qFormat/>\
<w:pPr><w:keepNext/><w:spacing w:before=\"240\" w:after=\"80\"/><w:outlineLvl w:val=\"{}\"/></w:pPr><w:rPr><w:b/><w:sz w:val=\"{sz}\"/><w:szCs w:val=\"{sz}\"/></w:rPr></w:style>",
            i
        ));
    }
    s.push_str(
        "<w:style w:type=\"paragraph\" w:styleId=\"ListParagraph\"><w:name w:val=\"List Paragraph\"/><w:basedOn w:val=\"Normal\"/><w:qFormat/><w:pPr><w:spacing w:after=\"40\"/><w:contextualSpacing/></w:pPr></w:style>\
<w:style w:type=\"paragraph\" w:styleId=\"Quote\"><w:name w:val=\"Quote\"/><w:basedOn w:val=\"Normal\"/><w:qFormat/><w:pPr><w:ind w:left=\"720\"/></w:pPr><w:rPr><w:i/></w:rPr></w:style>\
<w:style w:type=\"paragraph\" w:styleId=\"Code\"><w:name w:val=\"Code\"/><w:basedOn w:val=\"Normal\"/><w:pPr><w:spacing w:after=\"0\"/></w:pPr><w:rPr><w:rFonts w:ascii=\"Courier New\" w:hAnsi=\"Courier New\" w:cs=\"Courier New\"/><w:sz w:val=\"20\"/></w:rPr></w:style>\
<w:style w:type=\"character\" w:styleId=\"Hyperlink\"><w:name w:val=\"Hyperlink\"/><w:rPr><w:color w:val=\"0563C1\"/><w:u w:val=\"single\"/></w:rPr></w:style>\
<w:style w:type=\"table\" w:default=\"1\" w:styleId=\"TableNormal\"><w:name w:val=\"Normal Table\"/><w:tblPr><w:tblInd w:w=\"0\" w:type=\"dxa\"/><w:tblCellMar><w:top w:w=\"0\" w:type=\"dxa\"/><w:left w:w=\"108\" w:type=\"dxa\"/><w:bottom w:w=\"0\" w:type=\"dxa\"/><w:right w:w=\"108\" w:type=\"dxa\"/></w:tblCellMar></w:tblPr></w:style>\
<w:style w:type=\"table\" w:styleId=\"TableGrid\"><w:name w:val=\"Table Grid\"/><w:basedOn w:val=\"TableNormal\"/><w:tblPr><w:tblBorders><w:top w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"auto\"/><w:left w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"auto\"/><w:bottom w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"auto\"/><w:right w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"auto\"/><w:insideH w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"auto\"/><w:insideV w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"auto\"/></w:tblBorders></w:tblPr></w:style>\
</w:styles>",
    );
    s
}

fn numbering(starts: &[u32]) -> String {
    let mut s = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<w:numbering {NS}>"
    );
    for (abs, fmt) in [(0, "bullet"), (1, "decimal")] {
        s.push_str(&format!("<w:abstractNum w:abstractNumId=\"{abs}\"><w:multiLevelType w:val=\"hybridMultilevel\"/>"));
        for l in 0..9 {
            let text = if abs == 0 {
                "•".to_string()
            } else {
                format!("%{}.", l + 1)
            };
            s.push_str(&format!(
                "<w:lvl w:ilvl=\"{l}\"><w:start w:val=\"1\"/><w:numFmt w:val=\"{fmt}\"/><w:lvlText w:val=\"{text}\"/><w:lvlJc w:val=\"left\"/><w:pPr><w:ind w:left=\"{}\" w:hanging=\"360\"/></w:pPr></w:lvl>",
                720 * (l + 1)
            ));
        }
        s.push_str("</w:abstractNum>");
    }
    s.push_str("<w:num w:numId=\"1\"><w:abstractNumId w:val=\"0\"/></w:num><w:num w:numId=\"2\"><w:abstractNumId w:val=\"1\"/></w:num>");
    for (k, st) in starts.iter().enumerate() {
        s.push_str(&format!(
            "<w:num w:numId=\"{}\"><w:abstractNumId w:val=\"1\"/><w:lvlOverride w:ilvl=\"0\"><w:startOverride w:val=\"{st}\"/></w:lvlOverride></w:num>",
            3 + k
        ));
    }
    s.push_str("</w:numbering>");
    s
}

pub fn write(doc: &Document) -> Result<Vec<u8>> {
    let mut w = W {
        rels: Vec::new(),
        ordered_starts: Vec::new(),
    };
    let mut body = String::new();
    w.blocks(&doc.blocks, 0, false, &mut body);
    let document = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<w:document {NS}><w:body>{body}<w:sectPr><w:pgSz w:w=\"11906\" w:h=\"16838\"/><w:pgMar w:top=\"1440\" w:right=\"1440\" w:bottom=\"1440\" w:left=\"1440\" w:header=\"708\" w:footer=\"708\" w:gutter=\"0\"/></w:sectPr></w:body></w:document>"
    );
    let mut rels = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>\
<Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering\" Target=\"numbering.xml\"/>",
    );
    for (i, url) in w.rels.iter().enumerate() {
        rels.push_str(&format!(
            "<Relationship Id=\"rId{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink\" Target=\"{}\" TargetMode=\"External\"/>",
            i + 11,
            esc(url)
        ));
    }
    rels.push_str("</Relationships>");

    let mut z = Builder::new();
    z.add("[Content_Types].xml", b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/><Override PartName=\"/word/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml\"/><Override PartName=\"/word/numbering.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml\"/></Types>")?;
    z.add("_rels/.rels", b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/></Relationships>")?;
    z.add("word/document.xml", document.as_bytes())?;
    z.add("word/styles.xml", styles().as_bytes())?;
    z.add(
        "word/numbering.xml",
        numbering(&w.ordered_starts).as_bytes(),
    )?;
    z.add("word/_rels/document.xml.rels", rels.as_bytes())?;
    z.finish()
}
