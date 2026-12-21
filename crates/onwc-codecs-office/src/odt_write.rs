//! Modelo → ODT (OpenDocument Text).
use crate::model::*;
use crate::zipio::Builder;
use onwc_core::Result;

pub(crate) fn esc(s: &str) -> String {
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

/// Texto con espacios, tabulaciones y saltos en la sintaxis de ODF.
pub(crate) fn text(t: &str, out: &mut String) {
    let mut spaces = 0usize;
    let mut seg = String::new();
    let flush_spaces = |spaces: &mut usize, seg: &mut String, out: &mut String| {
        if *spaces > 0 {
            out.push_str(&esc(seg));
            seg.clear();
            out.push_str(&format!("<text:s text:c=\"{}\"/>", spaces));
            *spaces = 0;
        }
    };
    let mut at_start = true;
    for c in xml_clean(t).chars() {
        match c {
            ' ' => {
                if at_start || spaces > 0 || seg.ends_with(' ') {
                    // Los espacios extra (o iniciales) se codifican aparte.
                    if spaces == 0 && !at_start {
                        // el primero del grupo ya está en seg
                    }
                    spaces += 1;
                } else {
                    seg.push(' ');
                }
            }
            '\t' => {
                flush_spaces(&mut spaces, &mut seg, out);
                out.push_str(&esc(&std::mem::take(&mut seg)));
                out.push_str("<text:tab/>");
                at_start = false;
            }
            '\n' => {
                flush_spaces(&mut spaces, &mut seg, out);
                out.push_str(&esc(&std::mem::take(&mut seg)));
                out.push_str("<text:line-break/>");
                at_start = false;
            }
            '\r' => {}
            c => {
                flush_spaces(&mut spaces, &mut seg, out);
                seg.push(c);
                at_start = false;
            }
        }
    }
    flush_spaces(&mut spaces, &mut seg, out);
    out.push_str(&esc(&seg));
}

fn inlines(inl: &[Inline], out: &mut String) {
    for i in inl {
        match i {
            Inline::Text(t) => text(t, out),
            Inline::Code(t) => {
                out.push_str("<text:span text:style-name=\"Mono\">");
                text(t, out);
                out.push_str("</text:span>");
            }
            Inline::Bold(c) => span("B", c, out),
            Inline::Italic(c) => span("I", c, out),
            Inline::Strike(c) => span("S", c, out),
            Inline::Break => out.push_str("<text:line-break/>"),
            Inline::Link { url, children } => {
                if safe_url(url) {
                    out.push_str(&format!(
                        "<text:a xlink:type=\"simple\" xlink:href=\"{}\">",
                        esc(url)
                    ));
                    inlines(children, out);
                    out.push_str("</text:a>");
                } else {
                    inlines(children, out);
                }
            }
        }
    }
}

fn span(style: &str, c: &[Inline], out: &mut String) {
    out.push_str(&format!("<text:span text:style-name=\"{style}\">"));
    inlines(c, out);
    out.push_str("</text:span>");
}

fn blocks(bs: &[Block], quote: bool, tables: &mut usize, out: &mut String) {
    let pstyle = if quote { "Quotations" } else { "Text_20_body" };
    for b in bs {
        match b {
            Block::Heading(n, i) => {
                out.push_str(&format!(
                    "<text:h text:style-name=\"Heading_20_{n}\" text:outline-level=\"{n}\">"
                ));
                inlines(i, out);
                out.push_str("</text:h>");
            }
            Block::Para(i) => {
                out.push_str(&format!("<text:p text:style-name=\"{pstyle}\">"));
                inlines(i, out);
                out.push_str("</text:p>");
            }
            Block::Code(c) => {
                for line in c.split('\n') {
                    out.push_str("<text:p text:style-name=\"Preformatted_20_Text\">");
                    text(line, out);
                    out.push_str("</text:p>");
                }
            }
            Block::Quote(c) => blocks(c, true, tables, out),
            Block::Rule => out.push_str("<text:p text:style-name=\"Horizontal_20_Line\"/>"),
            Block::List {
                ordered,
                start,
                items,
            } => {
                out.push_str(&format!(
                    "<text:list text:style-name=\"{}\">",
                    if *ordered { "LN" } else { "LB" }
                ));
                for (k, item) in items.iter().enumerate() {
                    if *ordered && k == 0 && *start != 1 {
                        out.push_str(&format!("<text:list-item text:start-value=\"{start}\">"));
                    } else {
                        out.push_str("<text:list-item>");
                    }
                    if item.is_empty() {
                        out.push_str("<text:p text:style-name=\"List_20_Contents\"/>");
                    }
                    for blk in item {
                        match blk {
                            Block::Para(i) | Block::Heading(_, i) => {
                                out.push_str("<text:p text:style-name=\"List_20_Contents\">");
                                inlines(i, out);
                                out.push_str("</text:p>");
                            }
                            other => blocks(std::slice::from_ref(other), quote, tables, out),
                        }
                    }
                    out.push_str("</text:list-item>");
                }
                out.push_str("</text:list>");
            }
            Block::Table(rows) => {
                *tables += 1;
                let cols = rows.iter().map(Vec::len).max().unwrap_or(0).max(1);
                out.push_str(&format!(
                    "<table:table table:name=\"Tabla{}\" table:style-name=\"Tbl\"><table:table-column table:number-columns-repeated=\"{cols}\"/>",
                    *tables
                ));
                for (r, row) in rows.iter().enumerate() {
                    if r == 0 {
                        out.push_str("<table:table-header-rows>");
                    }
                    out.push_str("<table:table-row>");
                    for c in 0..cols {
                        out.push_str("<table:table-cell table:style-name=\"Cell\" office:value-type=\"string\"><text:p text:style-name=\"");
                        out.push_str(if r == 0 {
                            "Table_20_Heading"
                        } else {
                            "Table_20_Contents"
                        });
                        out.push_str("\">");
                        if let Some(cell) = row.get(c) {
                            inlines(cell, out);
                        }
                        out.push_str("</text:p></table:table-cell>");
                    }
                    out.push_str("</table:table-row>");
                    if r == 0 {
                        out.push_str("</table:table-header-rows>");
                    }
                }
                out.push_str("</table:table>");
            }
        }
    }
}

const NS: &str = "xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" xmlns:style=\"urn:oasis:names:tc:opendocument:xmlns:style:1.0\" xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\" xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\" xmlns:fo=\"urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" xmlns:svg=\"urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0\"";

fn list_style(name: &str, ordered: bool) -> String {
    let mut s = format!("<text:list-style style:name=\"{name}\">");
    for l in 1..=10 {
        let indent = 0.5 * l as f32;
        let props = format!(
            "<style:list-level-properties text:list-level-position-and-space-mode=\"label-alignment\"><style:list-level-label-alignment text:label-followed-by=\"listtab\" text:list-tab-stop-position=\"{indent}cm\" fo:text-indent=\"-0.5cm\" fo:margin-left=\"{indent}cm\"/></style:list-level-properties>"
        );
        if ordered {
            s.push_str(&format!("<text:list-level-style-number text:level=\"{l}\" style:num-suffix=\".\" style:num-format=\"1\">{props}</text:list-level-style-number>"));
        } else {
            s.push_str(&format!("<text:list-level-style-bullet text:level=\"{l}\" text:bullet-char=\"•\">{props}</text:list-level-style-bullet>"));
        }
    }
    s.push_str("</text:list-style>");
    s
}

fn styles_xml() -> String {
    let mut s = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<office:document-styles {NS} office:version=\"1.3\"><office:styles>\
<style:default-style style:family=\"paragraph\"><style:paragraph-properties fo:margin-bottom=\"0.2cm\"/><style:text-properties style:font-name=\"Liberation Serif\" fo:font-size=\"12pt\"/></style:default-style>\
<style:style style:name=\"Standard\" style:family=\"paragraph\" style:class=\"text\"/>\
<style:style style:name=\"Text_20_body\" style:display-name=\"Text body\" style:family=\"paragraph\" style:parent-style-name=\"Standard\" style:class=\"text\"/>\
<style:style style:name=\"List_20_Contents\" style:display-name=\"List Contents\" style:family=\"paragraph\" style:parent-style-name=\"Standard\" style:class=\"html\"><style:paragraph-properties fo:margin-bottom=\"0.05cm\"/></style:style>\
<style:style style:name=\"Quotations\" style:family=\"paragraph\" style:parent-style-name=\"Standard\" style:class=\"html\"><style:paragraph-properties fo:margin-left=\"1cm\"/><style:text-properties fo:font-style=\"italic\"/></style:style>\
<style:style style:name=\"Preformatted_20_Text\" style:display-name=\"Preformatted Text\" style:family=\"paragraph\" style:parent-style-name=\"Standard\" style:class=\"html\"><style:paragraph-properties fo:margin-bottom=\"0cm\"/><style:text-properties style:font-name=\"Liberation Mono\" fo:font-size=\"10pt\"/></style:style>\
<style:style style:name=\"Horizontal_20_Line\" style:display-name=\"Horizontal Line\" style:family=\"paragraph\" style:parent-style-name=\"Standard\" style:class=\"html\"><style:paragraph-properties fo:border-bottom=\"0.5pt solid #808080\" fo:padding=\"0cm\" fo:margin-bottom=\"0.3cm\"/></style:style>\
<style:style style:name=\"Table_20_Contents\" style:display-name=\"Table Contents\" style:family=\"paragraph\" style:parent-style-name=\"Standard\" style:class=\"extra\"/>\
<style:style style:name=\"Table_20_Heading\" style:display-name=\"Table Heading\" style:family=\"paragraph\" style:parent-style-name=\"Table_20_Contents\" style:class=\"extra\"><style:text-properties fo:font-weight=\"bold\"/></style:style>\
<style:style style:name=\"Heading\" style:family=\"paragraph\" style:parent-style-name=\"Standard\" style:next-style-name=\"Text_20_body\" style:class=\"text\"><style:paragraph-properties fo:margin-top=\"0.4cm\" fo:margin-bottom=\"0.2cm\" fo:keep-with-next=\"always\"/></style:style>"
    );
    for (n, sz) in [(1, 24), (2, 20), (3, 17), (4, 15), (5, 13), (6, 12)] {
        s.push_str(&format!(
            "<style:style style:name=\"Heading_20_{n}\" style:display-name=\"Heading {n}\" style:family=\"paragraph\" style:parent-style-name=\"Heading\" style:next-style-name=\"Text_20_body\" style:default-outline-level=\"{n}\" style:class=\"text\"><style:text-properties fo:font-size=\"{sz}pt\" fo:font-weight=\"bold\"/></style:style>"
        ));
    }
    s.push_str("</office:styles></office:document-styles>");
    s
}

pub fn write(doc: &Document) -> Result<Vec<u8>> {
    let mut body = String::new();
    let mut tables = 0;
    blocks(&doc.blocks, false, &mut tables, &mut body);
    let content = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<office:document-content {NS} office:version=\"1.3\">\
<office:font-face-decls><style:font-face style:name=\"Liberation Serif\" svg:font-family=\"'Liberation Serif'\"/><style:font-face style:name=\"Liberation Mono\" svg:font-family=\"'Liberation Mono'\"/></office:font-face-decls>\
<office:automatic-styles>\
<style:style style:name=\"B\" style:family=\"text\"><style:text-properties fo:font-weight=\"bold\"/></style:style>\
<style:style style:name=\"I\" style:family=\"text\"><style:text-properties fo:font-style=\"italic\"/></style:style>\
<style:style style:name=\"S\" style:family=\"text\"><style:text-properties style:text-line-through-style=\"solid\"/></style:style>\
<style:style style:name=\"Mono\" style:family=\"text\"><style:text-properties style:font-name=\"Liberation Mono\"/></style:style>\
<style:style style:name=\"Tbl\" style:family=\"table\"><style:table-properties style:width=\"17cm\" table:align=\"margins\"/></style:style>\
<style:style style:name=\"Cell\" style:family=\"table-cell\"><style:table-cell-properties fo:padding=\"0.1cm\" fo:border=\"0.5pt solid #000000\"/></style:style>\
{}{}</office:automatic-styles><office:body><office:text>{body}</office:text></office:body></office:document-content>",
        list_style("LB", false),
        list_style("LN", true)
    );
    let manifest = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<manifest:manifest xmlns:manifest=\"urn:oasis:names:tc:opendocument:xmlns:manifest:1.0\" manifest:version=\"1.3\"><manifest:file-entry manifest:full-path=\"/\" manifest:version=\"1.3\" manifest:media-type=\"application/vnd.oasis.opendocument.text\"/><manifest:file-entry manifest:full-path=\"content.xml\" manifest:media-type=\"text/xml\"/><manifest:file-entry manifest:full-path=\"styles.xml\" manifest:media-type=\"text/xml\"/></manifest:manifest>";
    let mut z = Builder::new();
    z.add_stored("mimetype", b"application/vnd.oasis.opendocument.text")?;
    z.add("META-INF/manifest.xml", manifest.as_bytes())?;
    z.add("content.xml", content.as_bytes())?;
    z.add("styles.xml", styles_xml().as_bytes())?;
    z.finish()
}
