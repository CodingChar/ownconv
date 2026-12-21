//! DOCX → modelo.
use crate::{model::*, xml::*, zipio};
use onwc_core::Result;
use std::collections::HashMap;

#[derive(Default)]
struct Styles {
    /// styleId → (nombre en minúsculas, nivel de esquema)
    by_id: HashMap<String, (String, Option<u8>)>,
}

#[derive(Default)]
struct Numbering {
    /// numId → abstractNumId
    nums: HashMap<String, String>,
    /// (abstractNumId, nivel) → (ordenada, inicio)
    levels: HashMap<(String, u32), (bool, u32)>,
    overrides: HashMap<String, u32>,
}

fn flag(attrs: &[(String, String)]) -> bool {
    !matches!(attr(attrs, "w:val"), Some("0" | "false" | "off" | "none"))
}

fn parse_styles(bytes: &[u8]) -> Result<Styles> {
    let mut s = Styles::default();
    let (mut id, mut name, mut outline) = (None::<String>, String::new(), None::<u8>);
    for ev in parse(bytes)? {
        match ev {
            Ev::Start(n, a) => match n.as_str() {
                "w:style" => {
                    id = attr(&a, "w:styleId").map(str::to_string);
                    name.clear();
                    outline = None;
                }
                "w:name" if id.is_some() => name = attr(&a, "w:val").unwrap_or("").to_lowercase(),
                "w:outlineLvl" if id.is_some() => {
                    outline = attr(&a, "w:val").and_then(|v| v.parse().ok())
                }
                _ => {}
            },
            Ev::End(n) if n == "w:style" => {
                if let Some(i) = id.take() {
                    s.by_id
                        .insert(i, (std::mem::take(&mut name), outline.take()));
                }
            }
            _ => {}
        }
    }
    Ok(s)
}

fn parse_numbering(bytes: &[u8]) -> Result<Numbering> {
    let mut n = Numbering::default();
    let (mut abs, mut num, mut lvl): (Option<String>, Option<String>, Option<u32>) =
        (None, None, None);
    let mut cur: (bool, u32) = (true, 1);
    let mut ov_lvl: Option<u32> = None;
    for ev in parse(bytes)? {
        match ev {
            Ev::Start(t, a) => match t.as_str() {
                "w:abstractNum" => abs = attr(&a, "w:abstractNumId").map(str::to_string),
                "w:lvl" => {
                    lvl = attr(&a, "w:ilvl").and_then(|v| v.parse().ok());
                    cur = (true, 1);
                }
                "w:start" if lvl.is_some() => {
                    cur.1 = attr(&a, "w:val").and_then(|v| v.parse().ok()).unwrap_or(1)
                }
                "w:numFmt" if lvl.is_some() => {
                    cur.0 = !matches!(attr(&a, "w:val"), Some("bullet" | "none"));
                }
                "w:num" => num = attr(&a, "w:numId").map(str::to_string),
                "w:abstractNumId" if num.is_some() => {
                    if let (Some(id), Some(v)) = (&num, attr(&a, "w:val")) {
                        n.nums.insert(id.clone(), v.to_string());
                    }
                }
                "w:lvlOverride" => ov_lvl = attr(&a, "w:ilvl").and_then(|v| v.parse().ok()),
                "w:startOverride" if ov_lvl == Some(0) => {
                    if let (Some(id), Some(v)) =
                        (&num, attr(&a, "w:val").and_then(|v| v.parse().ok()))
                    {
                        n.overrides.insert(id.clone(), v);
                    }
                }
                _ => {}
            },
            Ev::End(t) => match t.as_str() {
                "w:lvl" => {
                    if let (Some(a), Some(l)) = (&abs, lvl.take()) {
                        n.levels.insert((a.clone(), l), cur);
                    }
                }
                "w:abstractNum" => abs = None,
                "w:num" => {
                    num = None;
                    ov_lvl = None;
                }
                _ => {}
            },
            _ => {}
        }
    }
    Ok(n)
}

fn parse_rels(bytes: &[u8]) -> Result<HashMap<String, (String, String)>> {
    let mut m = HashMap::new();
    for ev in parse(bytes)? {
        if let Ev::Start(n, a) = ev {
            if n == "Relationship" {
                if let (Some(id), Some(t), Some(ty)) =
                    (attr(&a, "Id"), attr(&a, "Target"), attr(&a, "Type"))
                {
                    m.insert(
                        id.to_string(),
                        (
                            ty.rsplit('/').next().unwrap_or("").to_string(),
                            t.to_string(),
                        ),
                    );
                }
            }
        }
    }
    Ok(m)
}

struct ListItem {
    lvl: u32,
    ordered: bool,
    start: u32,
    inl: Vec<Inline>,
}

fn build_list(items: &[ListItem], i: &mut usize, lvl: u32) -> Block {
    let (ordered, start) = (items[*i].ordered, items[*i].start);
    let mut out: Vec<Vec<Block>> = Vec::new();
    while *i < items.len() && items[*i].lvl >= lvl {
        if items[*i].lvl > lvl {
            let nested = build_list(items, i, items[*i].lvl);
            match out.last_mut() {
                Some(last) => last.push(nested),
                None => out.push(vec![nested]),
            }
        } else {
            out.push(vec![Block::Para(items[*i].inl.clone())]);
            *i += 1;
        }
    }
    Block::List {
        ordered,
        start,
        items: out,
    }
}

#[derive(Default)]
struct Table {
    rows: Vec<Vec<Vec<Inline>>>,
    row: Vec<Vec<Inline>>,
    cell: Vec<Inline>,
}

struct Para {
    style: String,
    num: Option<(String, u32)>,
    outline: Option<u8>,
    border: bool,
    inl: Vec<Inline>,
}

#[derive(Default)]
struct Run {
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
    parts: Vec<Inline>,
}

struct Field {
    instr: String,
    in_result: bool,
    url: Option<String>,
    buf: Vec<Inline>,
}

fn url_from_instr(instr: &str) -> Option<String> {
    let t = instr.trim();
    let rest = t.strip_prefix("HYPERLINK")?.trim_start();
    let rest = rest.strip_prefix('"')?;
    Some(rest[..rest.find('"')?].to_string())
}

fn wrap_run(r: Run) -> Vec<Inline> {
    let mut inner = if r.code {
        vec![Inline::Code(plain(&r.parts))]
    } else {
        r.parts
    };
    if inner.is_empty() {
        return inner;
    }
    if r.strike {
        inner = vec![Inline::Strike(inner)];
    }
    if r.italic {
        inner = vec![Inline::Italic(inner)];
    }
    if r.bold {
        inner = vec![Inline::Bold(inner)];
    }
    inner
}

pub fn read(bytes: Vec<u8>) -> Result<Document> {
    let mut z = zipio::open(bytes)?;
    // Parte principal según las relaciones del paquete.
    let root_rels = zipio::entry(&mut z, "_rels/.rels")?
        .map(|b| parse_rels(&b))
        .transpose()?
        .unwrap_or_default();
    let main = root_rels
        .values()
        .find(|(t, _)| t == "officeDocument")
        .map(|(_, p)| p.trim_start_matches('/').to_string())
        .unwrap_or_else(|| "word/document.xml".into());
    let dir = main.rsplit_once('/').map_or("", |(d, _)| d).to_string();
    let file = main
        .rsplit('/')
        .next()
        .unwrap_or("document.xml")
        .to_string();
    let join = |p: &str| {
        if dir.is_empty() {
            p.to_string()
        } else {
            format!("{dir}/{p}")
        }
    };
    let doc_xml = zipio::entry(&mut z, &main)?.ok_or_else(|| {
        onwc_core::Error::Invalid("el DOCX no contiene el documento principal".into())
    })?;
    let rels = zipio::entry(&mut z, &join(&format!("_rels/{file}.rels")))?
        .map(|b| parse_rels(&b))
        .transpose()?
        .unwrap_or_default();
    let target = |ty: &str, default: &str| {
        rels.values()
            .find(|(t, _)| t == ty)
            .map(|(_, p)| join(p))
            .unwrap_or_else(|| join(default))
    };
    let styles = zipio::entry(&mut z, &target("styles", "styles.xml"))?
        .map(|b| parse_styles(&b))
        .transpose()?
        .unwrap_or_default();
    let numbering = zipio::entry(&mut z, &target("numbering", "numbering.xml"))?
        .map(|b| parse_numbering(&b))
        .transpose()?
        .unwrap_or_default();

    let mut blocks: Vec<Block> = Vec::new();
    let mut pending: Vec<ListItem> = Vec::new();
    let mut tables: Vec<Table> = Vec::new();
    let mut code_lines: Vec<String> = Vec::new();
    let mut para: Option<Para> = None;
    let mut run: Option<Run> = None;
    let mut link: Option<(String, Vec<Inline>)> = None;
    let (mut in_ppr, mut in_rpr, mut in_t) = (false, false, false);
    let mut fields: Vec<Field> = Vec::new();
    let mut skip_fallback = 0usize;
    let mut cur_num: (Option<String>, u32) = (None, 0);
    let mut header_row = false;
    let mut pending_num: Option<String> = None;

    macro_rules! flush_lists {
        () => {
            if !pending.is_empty() {
                let items = std::mem::take(&mut pending);
                let mut i = 0;
                while i < items.len() {
                    let lvl = items[i].lvl;
                    blocks.push(build_list(&items, &mut i, lvl));
                }
            }
        };
    }
    macro_rules! flush_code {
        () => {
            if !code_lines.is_empty() {
                blocks.push(Block::Code(
                    code_lines.drain(..).collect::<Vec<_>>().join("\n"),
                ));
            }
        };
    }

    for ev in parse(&doc_xml)? {
        if skip_fallback > 0 {
            match &ev {
                Ev::Start(n, _) if n == "mc:Fallback" => skip_fallback += 1,
                Ev::End(n) if n == "mc:Fallback" => skip_fallback -= 1,
                _ => {}
            }
            continue;
        }
        match ev {
            Ev::Start(n, a) => match n.as_str() {
                "mc:Fallback" => skip_fallback = 1,
                "w:p" => {
                    para = Some(Para {
                        style: String::new(),
                        num: None,
                        outline: None,
                        border: false,
                        inl: Vec::new(),
                    });
                }
                "w:pPr" => in_ppr = true,
                "w:rPr" => in_rpr = true,
                "w:pStyle" => {
                    if let Some(p) = para.as_mut() {
                        p.style = attr(&a, "w:val").unwrap_or("").to_string();
                    }
                }
                "w:outlineLvl" if in_ppr => {
                    if let Some(p) = para.as_mut() {
                        p.outline = attr(&a, "w:val").and_then(|v| v.parse().ok());
                    }
                }
                "w:bottom" if in_ppr => {
                    if let Some(p) = para.as_mut() {
                        p.border = true;
                    }
                }
                "w:tblHeader" => header_row = true,
                "w:numId" if in_ppr => cur_num.0 = attr(&a, "w:val").map(str::to_string),
                "w:ilvl" if in_ppr => {
                    cur_num.1 = attr(&a, "w:val").and_then(|v| v.parse().ok()).unwrap_or(0)
                }
                "w:r" => run = Some(Run::default()),
                "w:b" | "w:bCs" if in_rpr && !in_ppr => {
                    if let Some(r) = run.as_mut() {
                        r.bold |= flag(&a);
                    }
                }
                "w:i" | "w:iCs" if in_rpr && !in_ppr => {
                    if let Some(r) = run.as_mut() {
                        r.italic |= flag(&a);
                    }
                }
                "w:strike" | "w:dstrike" if in_rpr && !in_ppr => {
                    if let Some(r) = run.as_mut() {
                        r.strike |= flag(&a);
                    }
                }
                "w:rFonts" if in_rpr && !in_ppr => {
                    let f = attr(&a, "w:ascii").unwrap_or("").to_lowercase();
                    if let Some(r) = run.as_mut() {
                        r.code |= ["courier", "consolas", "mono", "menlo"]
                            .iter()
                            .any(|m| f.contains(m));
                    }
                }
                "w:rStyle" if in_rpr && !in_ppr => {
                    let v = attr(&a, "w:val").unwrap_or("").to_lowercase();
                    if let Some(r) = run.as_mut() {
                        r.bold |= v == "strong";
                        r.italic |= v == "emphasis";
                    }
                }
                "w:t" => in_t = run.is_some(),
                "w:tab" if run.is_some() && !in_ppr && !in_rpr => {
                    run.as_mut().unwrap().parts.push(Inline::Text("\t".into()))
                }
                "w:br" | "w:cr" if run.is_some() => {
                    if attr(&a, "w:type") != Some("page") {
                        run.as_mut().unwrap().parts.push(Inline::Break)
                    }
                }
                "w:noBreakHyphen" if run.is_some() => {
                    run.as_mut().unwrap().parts.push(Inline::Text("-".into()))
                }
                "w:hyperlink" => {
                    let url = attr(&a, "r:id")
                        .and_then(|id| rels.get(id))
                        .map(|(_, t)| t.clone())
                        .filter(|u| safe_url(u));
                    if let Some(u) = url {
                        link = Some((u, Vec::new()));
                    }
                }
                "w:fldSimple" => {
                    if let Some(u) = attr(&a, "w:instr")
                        .and_then(url_from_instr)
                        .filter(|u| safe_url(u))
                    {
                        link = Some((u, Vec::new()));
                    }
                }
                "w:fldChar" => match attr(&a, "w:fldCharType") {
                    Some("begin") => fields.push(Field {
                        instr: String::new(),
                        in_result: false,
                        url: None,
                        buf: vec![],
                    }),
                    Some("separate") => {
                        if let Some(f) = fields.last_mut() {
                            f.in_result = true;
                            f.url = url_from_instr(&f.instr).filter(|u| safe_url(u));
                        }
                    }
                    Some("end") => {
                        if let Some(f) = fields.pop() {
                            if let (Some(url), Some(p)) = (f.url, para.as_mut()) {
                                p.inl.push(Inline::Link {
                                    url,
                                    children: f.buf,
                                });
                            } else if let Some(p) = para.as_mut() {
                                p.inl.extend(f.buf);
                            }
                        }
                    }
                    _ => {}
                },
                "w:instrText" => in_t = false,
                "w:tbl" => tables.push(Table::default()),
                "w:tr" => {
                    if let Some(t) = tables.last_mut() {
                        t.row.clear()
                    }
                }
                "w:tc" => {
                    if let Some(t) = tables.last_mut() {
                        t.cell.clear()
                    }
                }
                _ => {}
            },
            Ev::Text(t) => {
                if in_t {
                    if let Some(r) = run.as_mut() {
                        r.parts.push(Inline::Text(t));
                    }
                } else if let Some(f) = fields.last_mut() {
                    if !f.in_result && !in_ppr {
                        f.instr.push_str(&t); // texto de w:instrText
                    }
                }
            }
            Ev::End(n) => match n.as_str() {
                "w:t" => in_t = false,
                "w:pPr" => in_ppr = false,
                "w:rPr" => in_rpr = false,
                "w:r" => {
                    if let Some(r) = run.take() {
                        let inl = wrap_run(r);
                        if let Some(f) = fields.last_mut() {
                            if f.in_result {
                                f.buf.extend(inl);
                            }
                        } else if let Some((_, buf)) = link.as_mut() {
                            buf.extend(inl);
                        } else if let Some(p) = para.as_mut() {
                            p.inl.extend(inl);
                        }
                    }
                }
                "w:hyperlink" | "w:fldSimple" => {
                    if let (Some((url, children)), Some(p)) = (link.take(), para.as_mut()) {
                        p.inl.push(Inline::Link { url, children });
                    }
                }
                "w:p" => {
                    let Some(p) = para.take() else { continue };
                    let (num_id, ilvl) = std::mem::take(&mut cur_num);
                    let p = Para {
                        num: num_id.filter(|i| i != "0").map(|i| (i, ilvl)),
                        ..p
                    };
                    if !tables.is_empty() {
                        let t = tables.last_mut().unwrap();
                        if !t.cell.is_empty() {
                            t.cell.push(Inline::Break);
                        }
                        t.cell.extend(p.inl);
                        continue;
                    }
                    let (sname, soutline) = styles.by_id.get(&p.style).cloned().unwrap_or_default();
                    let sname = if sname.is_empty() {
                        p.style.to_lowercase()
                    } else {
                        sname
                    };
                    if let Some((id, lvl)) = &p.num {
                        flush_code!();
                        if *lvl == 0 && pending_num.as_ref().is_some_and(|n| n != id) {
                            flush_lists!();
                        }
                        if *lvl == 0 || pending_num.is_none() {
                            pending_num = Some(id.clone());
                        }
                        let abs = numbering.nums.get(id);
                        let (ordered, start) = abs
                            .and_then(|a| numbering.levels.get(&(a.clone(), *lvl)))
                            .copied()
                            .unwrap_or((false, 1));
                        let start = numbering.overrides.get(id).copied().unwrap_or(start);
                        pending.push(ListItem {
                            lvl: *lvl,
                            ordered,
                            start,
                            inl: p.inl,
                        });
                        continue;
                    }
                    flush_lists!();
                    pending_num = None;
                    if p.border && p.inl.is_empty() {
                        flush_code!();
                        blocks.push(Block::Rule);
                        continue;
                    }
                    let heading = sname
                        .strip_prefix("heading ")
                        .and_then(|n| n.trim().parse::<u8>().ok())
                        .or(match sname.as_str() {
                            "title" => Some(1),
                            "subtitle" => Some(2),
                            _ => None,
                        })
                        .or(p.outline.or(soutline).filter(|l| *l < 6).map(|l| l + 1));
                    let is_code = ["code", "preformatted", "source"]
                        .iter()
                        .any(|k| sname.contains(k));
                    if is_code {
                        code_lines.push(plain(&p.inl));
                        continue;
                    }
                    flush_code!();
                    match heading {
                        Some(n) => blocks.push(Block::Heading(n.min(6), p.inl)),
                        None if sname.contains("quote") || sname == "block text" => {
                            blocks.push(Block::Quote(vec![Block::Para(p.inl)]))
                        }
                        None => blocks.push(Block::Para(p.inl)),
                    }
                }
                "w:tc" => {
                    if let Some(t) = tables.last_mut() {
                        let mut c = std::mem::take(&mut t.cell);
                        // La fila de encabezado se escribe en negrita; el modelo no lo repite.
                        if header_row {
                            if let [Inline::Bold(inner)] = c.as_mut_slice() {
                                c = std::mem::take(inner);
                            }
                        }
                        t.row.push(c);
                    }
                }
                "w:tr" => {
                    header_row = false;
                    if let Some(t) = tables.last_mut() {
                        let r = std::mem::take(&mut t.row);
                        t.rows.push(r);
                    }
                }
                "w:tbl" => {
                    if let Some(t) = tables.pop() {
                        if let Some(parent) = tables.last_mut() {
                            for r in t.rows {
                                if !parent.cell.is_empty() {
                                    parent.cell.push(Inline::Break);
                                }
                                let texts: Vec<String> = r.iter().map(|c| plain(c)).collect();
                                parent.cell.push(Inline::Text(texts.join(" | ")));
                            }
                        } else {
                            flush_lists!();
                            flush_code!();
                            blocks.push(Block::Table(t.rows));
                        }
                    }
                }
                _ => {}
            },
        }
    }
    flush_lists!();
    flush_code!();
    Ok(Document { blocks }.tidy())
}
