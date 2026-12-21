//! Escritor mínimo de PDF 1.4: objetos, flujos comprimidos y tabla de referencias.
use crate::fonts::Font;
use flate2::{write::ZlibEncoder, Compression};
use std::io::Write;

pub struct Page {
    pub content: String,
    /// (x1, y1, x2, y2, url)
    pub links: Vec<(f32, f32, f32, f32, String)>,
}

pub struct Meta {
    pub title: String,
}

fn utf16_hex(s: &str) -> String {
    let mut h = String::from("<FEFF");
    for u in s.encode_utf16() {
        h.push_str(&format!("{u:04X}"));
    }
    h.push('>');
    h
}

fn pdf_string(s: &str) -> String {
    let mut o = String::from("(");
    for c in s.chars() {
        match c {
            '(' | ')' | '\\' => {
                o.push('\\');
                o.push(c);
            }
            c if c.is_ascii() && !c.is_control() => o.push(c),
            // URI: el resto se codifica con porcentaje para que sea ASCII válido.
            c => {
                let mut b = [0u8; 4];
                for byte in c.encode_utf8(&mut b).bytes() {
                    o.push_str(&format!("%{byte:02X}"));
                }
            }
        }
    }
    o.push(')');
    o
}

pub fn write(pages: &[Page], size: (f32, f32), meta: &Meta) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let mut offsets: Vec<usize> = Vec::new();
    out.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    // Números de objeto: 1 catálogo, 2 páginas, 3 info, 4..8 fuentes, luego por página.
    let font_first = 4;
    let mut next = font_first + Font::ALL.len();
    struct Ids {
        page: usize,
        content: usize,
        annots: Vec<usize>,
    }
    let mut ids = Vec::new();
    for p in pages {
        let page = next;
        let content = next + 1;
        let annots = (0..p.links.len()).map(|i| next + 2 + i).collect();
        next += 2 + p.links.len();
        ids.push(Ids {
            page,
            content,
            annots,
        });
    }
    let total = next - 1;
    let mut objs: Vec<Vec<u8>> = vec![Vec::new(); total + 1];

    objs[1] = b"<< /Type /Catalog /Pages 2 0 R >>".to_vec();
    let kids: Vec<String> = ids.iter().map(|i| format!("{} 0 R", i.page)).collect();
    objs[2] = format!(
        "<< /Type /Pages /Count {} /Kids [{}] >>",
        pages.len(),
        kids.join(" ")
    )
    .into_bytes();
    objs[3] = format!(
        "<< /Title {} /Producer (OwnConv) >>",
        utf16_hex(&meta.title)
    )
    .into_bytes();
    for (i, f) in Font::ALL.iter().enumerate() {
        objs[font_first + i] = format!(
            "<< /Type /Font /Subtype /Type1 /BaseFont /{} /Encoding /WinAnsiEncoding >>",
            f.base_name()
        )
        .into_bytes();
    }
    let fonts: String = Font::ALL
        .iter()
        .enumerate()
        .map(|(i, f)| format!("/{} {} 0 R", f.resource(), font_first + i))
        .collect::<Vec<_>>()
        .join(" ");

    for (p, id) in pages.iter().zip(&ids) {
        let annots = if id.annots.is_empty() {
            String::new()
        } else {
            format!(
                " /Annots [{}]",
                id.annots
                    .iter()
                    .map(|a| format!("{a} 0 R"))
                    .collect::<Vec<_>>()
                    .join(" ")
            )
        };
        objs[id.page] = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {:.2} {:.2}] /Resources << /Font << {fonts} >> >> /Contents {} 0 R{annots} >>",
            size.0, size.1, id.content
        )
        .into_bytes();
        let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
        let _ = z.write_all(p.content.as_bytes());
        let data = z.finish().unwrap_or_default();
        let mut stream = format!(
            "<< /Length {} /Filter /FlateDecode >>\nstream\n",
            data.len()
        )
        .into_bytes();
        stream.extend_from_slice(&data);
        stream.extend_from_slice(b"\nendstream");
        objs[id.content] = stream;
        for (k, (x1, y1, x2, y2, url)) in p.links.iter().enumerate() {
            objs[id.annots[k]] = format!(
                "<< /Type /Annot /Subtype /Link /Rect [{x1:.2} {y1:.2} {x2:.2} {y2:.2}] /Border [0 0 0] /A << /S /URI /URI {} >> >>",
                pdf_string(url)
            )
            .into_bytes();
        }
    }

    offsets.push(0);
    for (n, body) in objs.iter().enumerate().skip(1) {
        offsets.push(out.len());
        out.extend_from_slice(format!("{n} 0 obj\n").as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", total + 1).as_bytes());
    for off in &offsets[1..] {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R /Info 3 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            total + 1
        )
        .as_bytes(),
    );
    out
}
