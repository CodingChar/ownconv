//! Formatos binarios antiguos de Office (DOC y PPT, contenedor OLE2): solo texto, tablas y enlaces.
use crate::model::*;
use onwc_core::{Error, Result};
use std::io::{Cursor, Read};

fn bad(m: &str) -> Error {
    Error::Invalid(format!("archivo antiguo de Office no válido: {m}"))
}

const MAX_STREAM: u64 = 256 * 1024 * 1024;

fn open(bytes: Vec<u8>) -> Result<cfb::CompoundFile<Cursor<Vec<u8>>>> {
    cfb::CompoundFile::open(Cursor::new(bytes)).map_err(|e| bad(&e.to_string()))
}

fn stream(cf: &mut cfb::CompoundFile<Cursor<Vec<u8>>>, name: &str) -> Result<Vec<u8>> {
    let s = cf
        .open_stream(name)
        .map_err(|_| bad(&format!("falta el flujo «{name}»")))?;
    let mut v = Vec::new();
    s.take(MAX_STREAM + 1).read_to_end(&mut v)?;
    if v.len() as u64 > MAX_STREAM {
        return Err(bad("flujo demasiado grande"));
    }
    Ok(v)
}

fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}

/// Windows-1252 de un byte, con la tabla de 0x80–0x9F.
fn cp1252(b: u8) -> char {
    const HI: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž',
        '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}',
        'ž', 'Ÿ',
    ];
    match b {
        0x80..=0x9F => HI[(b - 0x80) as usize],
        _ => b as char,
    }
}

// ------------------------------------------------------------------- DOC

/// Texto principal del documento, tal como lo guarda Word (con sus caracteres de control).
fn doc_text(bytes: Vec<u8>) -> Result<String> {
    let mut cf = open(bytes)?;
    let wd = stream(&mut cf, "WordDocument")?;
    if u16_at(&wd, 0) != Some(0xA5EC) {
        return Err(bad("no es un documento de Word"));
    }
    let flags = u16_at(&wd, 0x0A).ok_or_else(|| bad("cabecera truncada"))?;
    if flags & 0x0100 != 0 {
        return Err(Error::Invalid("el documento DOC está cifrado".into()));
    }
    let table = stream(
        &mut cf,
        if flags & 0x0200 != 0 {
            "1Table"
        } else {
            "0Table"
        },
    )?;
    let ccp_text = u32_at(&wd, 0x4C).ok_or_else(|| bad("cabecera truncada"))? as u64;
    let fc_clx = u32_at(&wd, 0x01A2).ok_or_else(|| bad("cabecera truncada"))? as usize;
    let lcb_clx = u32_at(&wd, 0x01A6).ok_or_else(|| bad("cabecera truncada"))? as usize;
    let clx = table
        .get(fc_clx..fc_clx.checked_add(lcb_clx).ok_or_else(|| bad("CLX"))?)
        .ok_or_else(|| bad("tabla de piezas fuera de rango"))?;
    // Se saltan los Prc (0x01) hasta el Pcdt (0x02).
    let mut i = 0;
    while clx.get(i) == Some(&1) {
        i += 3 + u16_at(clx, i + 1).ok_or_else(|| bad("CLX truncado"))? as usize;
    }
    if clx.get(i) != Some(&2) {
        return Err(bad("no se encuentra la tabla de piezas"));
    }
    let lcb = u32_at(clx, i + 1).ok_or_else(|| bad("CLX truncado"))? as usize;
    let plc = clx
        .get(i + 5..i + 5 + lcb)
        .ok_or_else(|| bad("tabla de piezas truncada"))?;
    let n = lcb
        .checked_sub(4)
        .map(|l| l / 12)
        .ok_or_else(|| bad("tabla de piezas vacía"))?;
    let mut text = String::new();
    for k in 0..n {
        let cp0 = u32_at(plc, 4 * k).ok_or_else(|| bad("CP"))? as u64;
        let cp1 = u32_at(plc, 4 * (k + 1)).ok_or_else(|| bad("CP"))? as u64;
        if cp0 >= ccp_text {
            break;
        }
        let cp1 = cp1.min(ccp_text);
        let len = cp1.saturating_sub(cp0) as usize;
        let pcd = 4 * (n + 1) + 8 * k;
        let fc = u32_at(plc, pcd + 2).ok_or_else(|| bad("pieza"))?;
        if fc & 0x4000_0000 != 0 {
            let start = ((fc & !0x4000_0000) / 2) as usize;
            let raw = wd
                .get(start..start.saturating_add(len))
                .ok_or_else(|| bad("pieza fuera de rango"))?;
            text.extend(raw.iter().map(|&b| cp1252(b)));
        } else {
            let start = fc as usize;
            let raw = wd
                .get(start..start.saturating_add(len * 2))
                .ok_or_else(|| bad("pieza fuera de rango"))?;
            let units: Vec<u16> = raw
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            text.extend(char::decode_utf16(units).map(|r| r.unwrap_or('\u{fffd}')));
        }
    }
    Ok(text)
}

/// Convierte el texto de Word en bloques: párrafos, tablas (celdas terminadas en `\x07`) y enlaces.
fn doc_blocks(text: &str) -> Vec<Block> {
    // 1. Campos: `\x13 instrucción \x14 resultado \x15`.
    struct Field {
        instr: String,
        in_result: bool,
    }
    let mut fields: Vec<Field> = Vec::new();
    // El resultado de un campo entra al texto; la instrucción se descarta, salvo para extraer la URL de HYPERLINK.
    let mut plain = String::new();
    let mut links: Vec<(usize, usize, String)> = Vec::new(); // (inicio, fin, url) en `plain`
    let mut link_start: Vec<Option<(usize, String)>> = Vec::new();
    for c in text.chars() {
        match c {
            '\u{13}' => {
                fields.push(Field {
                    instr: String::new(),
                    in_result: false,
                });
                link_start.push(None);
            }
            '\u{14}' => {
                if let Some(f) = fields.last_mut() {
                    f.in_result = true;
                    let instr = f.instr.trim();
                    if let Some(rest) = instr.strip_prefix("HYPERLINK") {
                        let url = rest.split('"').nth(1).unwrap_or("").to_string();
                        if let Some(l) = link_start.last_mut() {
                            *l = Some((plain.len(), url));
                        }
                    }
                }
            }
            '\u{15}' => {
                if fields.pop().is_some() {
                    if let Some(Some((s, url))) = link_start.pop() {
                        if plain.len() > s && !url.is_empty() {
                            links.push((s, plain.len(), url));
                        }
                    }
                }
            }
            c => match fields.last_mut() {
                Some(f) if !f.in_result => f.instr.push(c),
                _ => plain.push(c),
            },
        }
    }
    // 2. Unidades de texto con su terminador.
    #[derive(PartialEq, Clone, Copy)]
    enum End {
        Para,
        Cell,
    }
    let mut units: Vec<(usize, usize, End)> = Vec::new();
    let mut start = 0;
    for (i, c) in plain.char_indices() {
        match c {
            '\r' => {
                units.push((start, i, End::Para));
                start = i + 1;
            }
            '\u{7}' => {
                units.push((start, i, End::Cell));
                start = i + 1;
            }
            _ => {}
        }
    }
    if start < plain.len() {
        units.push((start, plain.len(), End::Para));
    }
    let inl = |s: usize, e: usize| -> Vec<Inline> {
        let mut out = Vec::new();
        let mut pos = s;
        let push_text = |from: usize, to: usize, out: &mut Vec<Inline>| {
            let t: String = plain[from..to]
                .chars()
                .filter_map(|c| match c {
                    '\u{b}' => Some('\n'),
                    '\u{c}' | '\u{1}' | '\u{8}' => None,
                    '\u{1e}' => Some('-'),
                    '\u{1f}' => None,
                    c if (c as u32) < 0x20 && c != '\n' && c != '\t' => None,
                    c => Some(c),
                })
                .collect();
            for (k, line) in t.split('\n').enumerate() {
                if k > 0 {
                    out.push(Inline::Break);
                }
                if !line.is_empty() {
                    out.push(Inline::Text(line.to_string()));
                }
            }
        };
        for (ls, le, url) in links.iter().filter(|(ls, le, _)| *ls >= s && *le <= e) {
            push_text(pos, *ls, &mut out);
            let mut children = Vec::new();
            push_text(*ls, *le, &mut children);
            if safe_url(url) {
                out.push(Inline::Link {
                    url: url.clone(),
                    children,
                });
            } else {
                out.extend(children);
            }
            pos = *le;
        }
        push_text(pos, e, &mut out);
        merge_inlines(out)
    };
    // 3. Párrafos y tablas.
    let mut blocks = Vec::new();
    let mut rows: Vec<Vec<Vec<Inline>>> = Vec::new();
    let mut row: Vec<Vec<Inline>> = Vec::new();
    let mut prev_cell = false;
    let flush_table = |rows: &mut Vec<Vec<Vec<Inline>>>, blocks: &mut Vec<Block>| {
        if rows.is_empty() {
            return;
        }
        let w = rows.iter().map(Vec::len).max().unwrap_or(0);
        let mut r = std::mem::take(rows);
        for x in &mut r {
            x.resize(w, Vec::new());
        }
        blocks.push(Block::Table(r));
    };
    for (s, e, end) in units {
        match end {
            End::Cell => {
                if s == e && prev_cell {
                    // Marca de fin de fila.
                    rows.push(std::mem::take(&mut row));
                    prev_cell = false;
                } else {
                    row.push(inl(s, e));
                    prev_cell = true;
                }
            }
            End::Para => {
                prev_cell = false;
                flush_table(&mut rows, &mut blocks);
                let i = inl(s, e);
                if !i.is_empty() {
                    blocks.push(Block::Para(i));
                }
            }
        }
    }
    if !row.is_empty() {
        rows.push(row);
    }
    flush_table(&mut rows, &mut blocks);
    blocks
}

pub fn read_doc(bytes: Vec<u8>) -> Result<Document> {
    let text = doc_text(bytes)?;
    Ok(Document {
        blocks: doc_blocks(&text),
    }
    .tidy())
}

// ------------------------------------------------------------------- PPT

struct Rec {
    ver: u16,
    ty: u16,
    start: usize,
    end: usize,
}

fn recs(b: &[u8], from: usize, to: usize) -> Vec<Rec> {
    let mut out = Vec::new();
    let mut p = from;
    while p + 8 <= to {
        let (Some(vi), Some(ty), Some(len)) = (u16_at(b, p), u16_at(b, p + 2), u32_at(b, p + 4))
        else {
            break;
        };
        let end = (p + 8).saturating_add(len as usize).min(to);
        out.push(Rec {
            ver: vi & 0xF,
            ty,
            start: p + 8,
            end,
        });
        p = end;
    }
    out
}

struct SlideText {
    title: Vec<String>,
    body: Vec<String>,
}

const MAX_DEPTH: usize = 12;

/// Recorre un contenedor y reúne, en orden, el texto de sus átomos.
fn walk_text(b: &[u8], list: &[Rec], slide: &mut SlideText, kind: &mut u32, depth: usize) {
    for r in list {
        if r.ver == 0xF {
            if depth < MAX_DEPTH {
                walk_text(b, &recs(b, r.start, r.end), slide, kind, depth + 1);
            }
            continue;
        }
        match r.ty {
            0x0F9F => *kind = u32_at(b, r.start).unwrap_or(1), // TextHeaderAtom
            0x0FA0 | 0x0FA8 => {
                let raw = &b[r.start.min(b.len())..r.end.min(b.len())];
                let s: String = if r.ty == 0x0FA0 {
                    char::decode_utf16(
                        raw.as_chunks::<2>()
                            .0
                            .iter()
                            .map(|c| u16::from_le_bytes(*c)),
                    )
                    .map(|x| x.unwrap_or('\u{fffd}'))
                    .collect()
                } else {
                    raw.iter().map(|&x| cp1252(x)).collect()
                };
                let paras: Vec<String> = s
                    .split(['\r', '\u{b}'])
                    .map(|p| p.trim().to_string())
                    .filter(|p| !p.is_empty())
                    .collect();
                match *kind {
                    0 | 5 => slide.title.extend(paras),
                    _ => slide.body.extend(paras),
                }
            }
            _ => {}
        }
    }
}

pub fn read_ppt(bytes: Vec<u8>) -> Result<Document> {
    let mut cf = open(bytes)?;
    let b = stream(&mut cf, "PowerPoint Document")?;
    let top = recs(&b, 0, b.len());
    let mut slides = Vec::new();
    for r in top.iter().filter(|r| r.ty == 0x03EE && r.ver == 0xF) {
        // Contenedor de diapositiva (no de notas ni de patrón).
        let mut s = SlideText {
            title: Vec::new(),
            body: Vec::new(),
        };
        let mut kind = 1;
        walk_text(&b, &recs(&b, r.start, r.end), &mut s, &mut kind, 0);
        slides.push(s);
    }
    if slides.is_empty() {
        return Err(bad("la presentación no tiene diapositivas legibles"));
    }
    let mut blocks = Vec::new();
    let n = slides.len();
    for (i, s) in slides.into_iter().enumerate() {
        let mut s = s;
        // Sin título marcado: la primera línea corta de una diapositiva con más contenido.
        if s.title.is_empty()
            && s.body.len() >= 2
            && s.body[0].chars().count() <= 80
            && !s.body[0].ends_with('.')
        {
            s.title.push(s.body.remove(0));
        }
        let title = if s.title.is_empty() {
            format!("Diapositiva {}", i + 1)
        } else {
            s.title.join(" ")
        };
        blocks.push(Block::Heading(1, vec![Inline::Text(title)]));
        let items: Vec<Vec<Block>> = s
            .body
            .into_iter()
            .map(|t| vec![Block::Para(vec![Inline::Text(t)])])
            .collect();
        if !items.is_empty() {
            blocks.push(Block::List {
                ordered: false,
                start: 1,
                items,
            });
        }
        if i + 1 < n {
            blocks.push(Block::Rule);
        }
    }
    Ok(Document { blocks }.tidy())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn rec(ver: u16, ty: u16, body: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&ver.to_le_bytes());
        v.extend_from_slice(&ty.to_le_bytes());
        v.extend_from_slice(&(body.len() as u32).to_le_bytes());
        v.extend_from_slice(body);
        v
    }

    fn utf16(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    fn ole(name: &str, data: &[u8]) -> Vec<u8> {
        let mut cf = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        cf.create_stream(name).unwrap().write_all(data).unwrap();
        cf.into_inner().into_inner()
    }

    #[test]
    fn ppt_con_titulos_y_texto_en_utf16_y_latin1() {
        let slide = |title: &str, body: &[u8], body_wide: bool| {
            let mut inner = Vec::new();
            inner.extend(rec(0, 0x0F9F, &0u32.to_le_bytes()));
            inner.extend(rec(0, 0x0FA0, &utf16(title)));
            inner.extend(rec(0, 0x0F9F, &1u32.to_le_bytes()));
            inner.extend(rec(0, if body_wide { 0x0FA0 } else { 0x0FA8 }, body));
            // Slide → PPDrawing (contenedor) → átomos.
            rec(0xF, 0x03EE, &rec(0xF, 0x040C, &inner))
        };
        let mut file = Vec::new();
        file.extend(slide("Plan ñandú", &utf16("uno\rdos\u{b}tres"), true));
        file.extend(rec(
            0xF,
            0x03F0,
            &rec(0, 0x0FA0, &utf16("NOTAS no incluidas")),
        )); // notas: se ignoran
        file.extend(slide("Final", b"caf\xe9 \x80", false));
        let md = crate::render::to_markdown(&read_ppt(ole("PowerPoint Document", &file)).unwrap());
        assert_eq!(
            md,
            "# Plan ñandú\n\n- uno\n- dos\n- tres\n\n---\n\n# Final\n\n- café €\n"
        );
    }

    #[test]
    fn doc_real_de_libreoffice() {
        let doc = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/muestra.doc"
        ))
        .unwrap();
        let md = crate::render::to_markdown(&read_doc(doc).unwrap());
        assert!(
            md.starts_with(
                "Título ñ\n\nHola negrita, cursiva, tachado y código con [enlace](http://x.org/a)."
            ),
            "{md}"
        );
        assert!(md.contains("| a | b |\n| --- | --- |\n| 1 | dos |"), "{md}");
        assert!(md.contains("Fin € ¿qué?"));
    }

    #[test]
    fn archivos_dañados_dan_error() {
        assert!(read_doc(b"no es ole".to_vec()).is_err());
        assert!(read_ppt(b"no es ole".to_vec()).is_err());
        assert!(read_doc(ole("WordDocument", &[0u8; 64])).is_err());
        assert!(read_ppt(ole("PowerPoint Document", &[0u8; 8])).is_err());
        let mut doc = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/muestra.doc"
        ))
        .unwrap();
        for cut in [600, 4096, 9000] {
            let _ = read_doc(doc[..cut.min(doc.len())].to_vec());
        }
        // Flujo de Word con bytes cambiados: sin pánico.
        for i in (0..doc.len()).step_by(97) {
            doc[i] ^= 0xA5;
        }
        let _ = read_doc(doc);
    }
}
