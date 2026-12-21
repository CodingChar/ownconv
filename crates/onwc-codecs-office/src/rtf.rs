//! RTF ↔ modelo.
use crate::model::*;

// ---------------------------------------------------------------- escritura

fn esc(s: &str, out: &mut String) {
    for c in xml_clean(s).chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '{' => out.push_str("\\{"),
            '}' => out.push_str("\\}"),
            '\t' => out.push_str("\\tab "),
            '\n' => out.push_str("\\line "),
            '\r' => {}
            c if (c as u32) < 0x80 => out.push(c),
            c => {
                let mut buf = [0u16; 2];
                for u in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{}?", *u as i16));
                }
            }
        }
    }
}

fn inl(i: &[Inline], out: &mut String) {
    for x in i {
        match x {
            Inline::Text(t) => {
                esc(t, out);
            }
            Inline::Code(t) => {
                out.push_str("{\\f1 ");
                esc(t, out);
                out.push('}');
            }
            Inline::Bold(c) => group("\\b ", c, out),
            Inline::Italic(c) => group("\\i ", c, out),
            Inline::Strike(c) => group("\\strike ", c, out),
            Inline::Break => out.push_str("\\line "),
            Inline::Link { url, children } => {
                if safe_url(url) {
                    out.push_str("{\\field{\\*\\fldinst{HYPERLINK \"");
                    esc(&url.replace('"', "%22"), out);
                    out.push_str("\"}}{\\fldrslt{\\ul\\cf1 ");
                    inl(children, out);
                    out.push_str("}}}");
                } else {
                    inl(children, out);
                }
            }
        }
    }
}

fn group(ctl: &str, c: &[Inline], out: &mut String) {
    out.push('{');
    out.push_str(ctl);
    inl(c, out);
    out.push('}');
}

fn blocks(bs: &[Block], depth: usize, lists: &mut Vec<(bool, u32)>, out: &mut String) {
    for b in bs {
        match b {
            Block::Heading(n, i) => {
                let size = [40, 32, 28, 26, 24, 22][(*n as usize - 1).min(5)];
                out.push_str(&format!(
                    "\\pard\\sb240\\sa80\\keepn\\outlinelevel{}\\b\\fs{size} ",
                    n - 1
                ));
                inl(i, out);
                out.push_str("\\b0\\fs22\\par\n");
            }
            Block::Para(i) => {
                out.push_str("\\pard\\sa160 ");
                inl(i, out);
                out.push_str("\\par\n");
            }
            Block::Code(c) => {
                for l in c.split('\n') {
                    out.push_str("\\pard\\sa0\\f1\\fs20 ");
                    esc(l, out);
                    out.push_str("\\f0\\fs22\\par\n");
                }
            }
            Block::Quote(c) => {
                out.push_str("{\\li720\\i ");
                blocks(c, depth, lists, out);
                out.push_str("}\n");
            }
            Block::Rule => out.push_str("\\pard\\brdrb\\brdrs\\brdrw10\\brsp1\\par\n"),
            Block::Table(rows) => {
                let cols = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
                for (r, row) in rows.iter().enumerate() {
                    out.push_str("\\trowd\\trgaph108");
                    if r == 0 {
                        out.push_str("\\trhdr");
                    }
                    for c in 0..cols {
                        out.push_str("\\clbrdrt\\brdrs\\brdrw10\\clbrdrl\\brdrs\\brdrw10\\clbrdrb\\brdrs\\brdrw10\\clbrdrr\\brdrs\\brdrw10");
                        out.push_str(&format!("\\cellx{}", 9000 * (c + 1) / cols));
                    }
                    for c in 0..cols {
                        out.push_str("\\pard\\intbl ");
                        if r == 0 {
                            out.push_str("\\b ");
                        }
                        if let Some(cell) = row.get(c) {
                            inl(cell, out);
                        }
                        out.push_str(if r == 0 { "\\b0\\cell " } else { "\\cell " });
                    }
                    out.push_str("\\row\n");
                }
                out.push_str("\\pard\\par\n");
            }
            Block::List {
                ordered,
                start,
                items,
            } => {
                // Cada lista tiene su definición (\\ls) para conservar el inicio de la numeración.
                lists.push((*ordered, *start));
                let ls = lists.len();
                for (k, item) in items.iter().enumerate() {
                    let marker = if *ordered {
                        format!("{}.", *start as usize + k)
                    } else {
                        "\\u8226?".to_string()
                    };
                    let mut first = true;
                    for blk in item {
                        match blk {
                            Block::Para(i) | Block::Heading(_, i) => {
                                let li = 720 * (depth + 1);
                                out.push_str(&format!(
                                    "\\pard\\ls{ls}\\ilvl{}\\li{li}\\fi-360\\sa40 ",
                                    depth.min(8)
                                ));
                                if first {
                                    out.push_str(&format!("{{\\listtext {marker}\\tab}}"));
                                } else {
                                    out.push_str("\\ilvl0 ");
                                }
                                inl(i, out);
                                out.push_str("\\par\n");
                                first = false;
                            }
                            other => blocks(std::slice::from_ref(other), depth + 1, lists, out),
                        }
                    }
                }
            }
        }
    }
}

fn list_table(lists: &[(bool, u32)]) -> String {
    let mut s = String::from("{\\*\\listtable");
    for (n, (ordered, start)) in lists.iter().enumerate() {
        let id = n + 1;
        s.push_str(&format!("{{\\list\\listtemplateid{id}"));
        for l in 0..9 {
            let li = 720 * (l + 1);
            if *ordered {
                s.push_str(&format!(
                    "{{\\listlevel\\levelnfc0\\leveljc0\\levelfollow0\\levelstartat{}{{\\leveltext\\'02\\'0{l}.;}}{{\\levelnumbers\\'01;}}\\fi-360\\li{li}}}",
                    if l == 0 { *start } else { 1 }
                ));
            } else {
                s.push_str(&format!(
                    "{{\\listlevel\\levelnfc23\\leveljc0\\levelfollow0\\levelstartat1{{\\leveltext\\'01\\u8226 ?;}}{{\\levelnumbers;}}\\fi-360\\li{li}}}"
                ));
            }
        }
        s.push_str(&format!("{{\\listname ;}}\\listid{id}}}"));
    }
    s.push_str("}{\\*\\listoverridetable");
    for n in 0..lists.len() {
        s.push_str(&format!(
            "{{\\listoverride\\listid{0}\\listoverridecount0\\ls{0}}}",
            n + 1
        ));
    }
    s.push('}');
    s
}

pub fn write(doc: &Document) -> String {
    let mut body = String::new();
    let mut lists = Vec::new();
    blocks(&doc.blocks, 0, &mut lists, &mut body);
    let mut out = String::from(
        "{\\rtf1\\ansi\\ansicpg1252\\deff0\\uc1{\\fonttbl{\\f0\\fswiss Calibri;}{\\f1\\fmodern Courier New;}}{\\colortbl;\\red5\\green99\\blue193;}{\\stylesheet{\\s0 Normal;}",
    );
    for (n, size) in [40, 32, 28, 26, 24, 22].iter().enumerate() {
        out.push_str(&format!(
            "{{\\s{0}\\sb240\\sa80\\keepn\\outlinelevel{1}\\b\\fs{2} heading {0};}}",
            n + 1,
            n,
            size
        ));
    }
    out.push('}');
    if !lists.is_empty() {
        out.push_str(&list_table(&lists));
    }
    out.push_str("\\viewkind4\\fs22\n");
    out.push_str(&body);
    out.push_str("}\n");
    out
}

// ------------------------------------------------------------------ lectura

#[derive(Clone, Default)]
struct State {
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
    /// Grupo cuyo contenido no se muestra (tablas de fuentes, colores, imágenes...).
    skip: bool,
    uc: usize,
    fldinst: bool,
    fldrslt: bool,
    listtext: bool,
    fonttbl: bool,
    stylesheet: bool,
}

const SKIP: &[&str] = &[
    "fonttbl",
    "colortbl",
    "stylesheet",
    "info",
    "pict",
    "header",
    "headerl",
    "headerr",
    "footer",
    "footerl",
    "footerr",
    "listtable",
    "listoverridetable",
    "generator",
    "revtbl",
    "rsidtbl",
    "xmlnstbl",
    "themedata",
    "colorschememapping",
    "datastore",
    "latentstyles",
    "object",
    "footnote",
    "pnseclvl",
    "private",
    "mmathPr",
    "wgrffmtfilter",
    "nonshppict",
];

struct Reader {
    blocks: Vec<Block>,
    para: Vec<Inline>,
    text: String,
    cell: Vec<Inline>,
    cur_row: Vec<Vec<Inline>>,
    rows: Vec<Vec<Vec<Inline>>>,
    in_table: bool,
    list: Vec<(u32, bool, u32, Vec<Inline>)>,
    outline: Option<u8>,
    code_lines: Vec<String>,
    in_list_par: Option<u32>,
    ilvl: u32,
    cur_font: i32,
    cur_def_style: i32,
    fonts: std::collections::HashMap<i32, String>,
    style_names: std::collections::HashMap<i32, String>,
    cur_style: Option<i32>,
    border: bool,
    hdr_row: bool,
    listtext: String,
    field_url: Option<String>,
    field_buf: Vec<Inline>,
    fldinst_text: String,
    cp: &'static encoding_rs::Encoding,
}

impl Reader {
    fn fmt(&mut self, st: &State) {
        if self.text.is_empty() {
            return;
        }
        if st.listtext {
            let t = std::mem::take(&mut self.text);
            self.listtext.push_str(&t);
            return;
        }
        let t = std::mem::take(&mut self.text);
        let mut x = if st.code {
            vec![Inline::Code(t)]
        } else {
            vec![Inline::Text(t)]
        };
        if st.strike {
            x = vec![Inline::Strike(x)];
        }
        if st.italic {
            x = vec![Inline::Italic(x)];
        }
        if st.bold {
            x = vec![Inline::Bold(x)];
        }
        if st.fldrslt {
            self.field_buf.extend(x);
        } else {
            self.para.extend(x);
        }
    }

    fn flush_text(&mut self, st: &State) {
        self.fmt(st);
    }

    fn add_to_cell(&mut self, inl: Vec<Inline>) {
        if !inl.is_empty() {
            if !self.cell.is_empty() {
                self.cell.push(Inline::Break);
            }
            self.cell.extend(inl);
        }
    }

    fn flush_table(&mut self) {
        let mut rows = std::mem::take(&mut self.rows);
        rows.retain(|r| !r.is_empty());
        if !rows.is_empty() {
            self.flush_lists();
            self.flush_code();
            self.blocks.push(Block::Table(rows));
        }
    }

    fn flush_lists(&mut self) {
        if self.list.is_empty() {
            return;
        }
        let items = std::mem::take(&mut self.list);
        let mut i = 0;
        while i < items.len() {
            let lvl = items[i].0;
            self.blocks.push(build(&items, &mut i, lvl));
        }
    }

    fn flush_code(&mut self) {
        if !self.code_lines.is_empty() {
            let c = std::mem::take(&mut self.code_lines).join("\n");
            self.blocks.push(Block::Code(c));
        }
    }

    fn end_par(&mut self, st: &State) {
        self.flush_text(st);
        let inl = std::mem::take(&mut self.para);
        if self.in_table {
            self.add_to_cell(inl);
            return;
        }
        let lvl = self.in_list_par.take();
        let mut outline = self.outline.take();
        let name = self
            .cur_style
            .and_then(|n| self.style_names.get(&n))
            .map(|n| n.trim_end_matches(';').trim().to_lowercase())
            .unwrap_or_default();
        if outline.is_none() {
            outline = name
                .strip_prefix("heading ")
                .and_then(|n| n.trim().parse::<u8>().ok())
                .filter(|n| (1..=6).contains(n))
                .map(|n| n - 1)
                .or(if name == "title" { Some(0) } else { None });
        }
        let border = std::mem::take(&mut self.border);
        if inl.is_empty() {
            if border {
                self.flush_lists();
                self.flush_code();
                self.flush_table();
                self.blocks.push(Block::Rule);
            }
            return;
        }
        self.flush_table();
        let lt = std::mem::take(&mut self.listtext);
        // Una «lista» sin marcador visible (p. ej. numeración de títulos) no es una lista.
        let lvl = if lt.trim().is_empty() { None } else { lvl };
        if let Some(l) = lvl {
            self.flush_code();
            let t = lt.trim();
            let digits: String = t.chars().take_while(char::is_ascii_digit).collect();
            let ordered = !digits.is_empty() && t[digits.len()..].starts_with(['.', ')']);
            let start = digits.parse().unwrap_or(1);
            if l == 0 && self.list.first().is_some_and(|f| f.1 != ordered) {
                self.flush_lists();
            }
            self.list.push((l, ordered, start, inl));
            return;
        }
        self.flush_lists();
        if ["preformatted", "source", "code"]
            .iter()
            .any(|k| name.contains(k))
        {
            self.code_lines.push(plain(&inl));
            return;
        }
        if name.contains("quotation") || name == "quote" || name == "block text" {
            self.flush_code();
            self.blocks.push(Block::Quote(vec![Block::Para(inl)]));
            return;
        }
        if let (true, [Inline::Code(c)]) = (inl.len() == 1, inl.as_slice()) {
            self.code_lines.push(c.clone());
            return;
        }
        self.flush_code();
        match outline {
            Some(n) => {
                // Los títulos se escriben en negrita; el nivel ya lo indica.
                let inl = match <[Inline; 1]>::try_from(inl) {
                    Ok([Inline::Bold(inner)]) => inner,
                    Ok(one) => one.into(),
                    Err(many) => many,
                };
                self.blocks.push(Block::Heading(n + 1, inl))
            }
            None => self.blocks.push(Block::Para(inl)),
        }
    }
}

fn build(items: &[(u32, bool, u32, Vec<Inline>)], i: &mut usize, lvl: u32) -> Block {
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
            out.push(vec![Block::Para(items[*i].3.clone())]);
            *i += 1;
        }
    }
    Block::List {
        ordered,
        start,
        items: out,
    }
}

fn hex(b: u8) -> Option<u8> {
    (b as char).to_digit(16).map(|d| d as u8)
}

pub fn read(src: &[u8]) -> Document {
    let mut rd = Reader {
        blocks: vec![],
        para: vec![],
        text: String::new(),
        cell: vec![],
        cur_row: vec![],
        rows: vec![],
        in_table: false,
        list: vec![],
        outline: None,
        code_lines: vec![],
        in_list_par: None,
        ilvl: 0,
        cur_font: -1,
        cur_def_style: -1,
        fonts: Default::default(),
        style_names: Default::default(),
        cur_style: None,
        border: false,
        hdr_row: false,
        listtext: String::new(),
        field_url: None,
        field_buf: vec![],
        fldinst_text: String::new(),
        cp: encoding_rs::WINDOWS_1252,
    };
    let mut stack: Vec<State> = Vec::new();
    let mut st = State {
        uc: 1,
        ..State::default()
    };
    let mut i = 0;
    let mut skip_chars = 0usize;
    // Empuja texto respetando el salto tras \uN y los grupos omitidos.
    macro_rules! put {
        ($s:expr) => {{
            if skip_chars > 0 {
                skip_chars -= 1;
            } else if st.fldinst {
                rd.fldinst_text.push_str($s);
            } else if !st.skip {
                rd.text.push_str($s);
            }
        }};
    }
    while i < src.len() {
        let c = src[i];
        match c {
            b'{' => {
                rd.fmt(&st);
                stack.push(st.clone());
                i += 1;
            }
            b'}' => {
                rd.fmt(&st);
                let ended = st.clone();
                st = stack.pop().unwrap_or(State {
                    uc: 1,
                    ..State::default()
                });
                if ended.fldinst && !st.fldinst {
                    let t = rd.fldinst_text.trim().to_string();
                    rd.field_url = t
                        .strip_prefix("HYPERLINK")
                        .map(str::trim)
                        .map(|r| r.trim_matches('"').to_string())
                        .filter(|u| safe_url(u));
                    rd.fldinst_text.clear();
                }
                if ended.fldrslt && !st.fldrslt {
                    let kids = std::mem::take(&mut rd.field_buf);
                    match rd.field_url.take() {
                        Some(url) => rd.para.push(Inline::Link {
                            url,
                            children: kids,
                        }),
                        None => rd.para.extend(kids),
                    }
                }
                i += 1;
            }
            b'\\' => {
                i += 1;
                let Some(&n) = src.get(i) else { break };
                if !n.is_ascii_alphabetic() {
                    i += 1;
                    match n {
                        b'\\' | b'{' | b'}' => put!(&(n as char).to_string()),
                        b'~' => put!("\u{a0}"),
                        b'-' | b'_' => put!("-"),
                        b'*' => {
                            // Destino ignorable: se omite salvo los que se entienden.
                            let rest = &src[i..];
                            let known = rest.starts_with(b"\\fldinst");
                            if !known {
                                st.skip = true;
                            }
                        }
                        b'\'' => {
                            if let (Some(h), Some(l)) = (
                                src.get(i).and_then(|&b| hex(b)),
                                src.get(i + 1).and_then(|&b| hex(b)),
                            ) {
                                i += 2;
                                let byte = [h * 16 + l];
                                let (s, _, _) = rd.cp.decode(&byte);
                                put!(&s);
                            }
                        }
                        b'\n' | b'\r' => {
                            rd.end_par(&st);
                        }
                        _ => {}
                    }
                    continue;
                }
                let ws = i;
                while i < src.len() && src[i].is_ascii_alphabetic() {
                    i += 1;
                }
                let word = std::str::from_utf8(&src[ws..i]).unwrap_or("");
                let neg = src.get(i) == Some(&b'-');
                if neg {
                    i += 1;
                }
                let ns = i;
                while i < src.len() && src[i].is_ascii_digit() {
                    i += 1;
                }
                let param: Option<i32> = std::str::from_utf8(&src[ns..i])
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .map(|v: i32| if neg { -v } else { v });
                if src.get(i) == Some(&b' ') {
                    i += 1;
                }
                if SKIP.contains(&word) {
                    st.skip = true;
                    st.fonttbl = word == "fonttbl";
                    st.stylesheet = word == "stylesheet";
                    continue;
                }
                if st.skip {
                    // Las instrucciones de un grupo omitido no cambian el estado,
                    // salvo las que describen fuentes y estilos.
                    if st.fonttbl && word == "f" {
                        rd.cur_font = param.unwrap_or(-1);
                    }
                    if st.stylesheet && word == "s" {
                        rd.cur_def_style = param.unwrap_or(-1);
                    }
                    continue;
                }
                let on = param != Some(0);
                match word {
                    "ansicpg" => {
                        if let Some(p) = param {
                            let label = format!("windows-{p}");
                            if let Some(e) = encoding_rs::Encoding::for_label(label.as_bytes()) {
                                rd.cp = e;
                            }
                        }
                    }
                    "uc" => st.uc = param.unwrap_or(1).max(0) as usize,
                    "u" => {
                        if let Some(p) = param {
                            let v = if p < 0 { (p + 65536) as u32 } else { p as u32 };
                            // Pareja subrogada: se une con el siguiente \uN.
                            let ch = if (0xD800..0xDC00).contains(&v) {
                                let mut j = i;
                                // omite el carácter de reemplazo `?` y busca \uN
                                let mut found = None;
                                for _ in 0..st.uc.max(1) {
                                    if src.get(j) == Some(&b'\\') && src.get(j + 1) == Some(&b'\'')
                                    {
                                        j += 4;
                                    } else {
                                        j += 1;
                                    }
                                }
                                if src[j.min(src.len())..].starts_with(b"\\u") {
                                    let ds = j + 2;
                                    let mut de = ds;
                                    if src.get(de) == Some(&b'-') {
                                        de += 1;
                                    }
                                    while de < src.len() && src[de].is_ascii_digit() {
                                        de += 1;
                                    }
                                    if let Some(lo) = std::str::from_utf8(&src[ds..de])
                                        .ok()
                                        .and_then(|s| s.parse::<i32>().ok())
                                    {
                                        let lo = if lo < 0 {
                                            (lo + 65536) as u32
                                        } else {
                                            lo as u32
                                        };
                                        if (0xDC00..0xE000).contains(&lo) {
                                            found = char::from_u32(
                                                0x10000 + ((v - 0xD800) << 10) + (lo - 0xDC00),
                                            );
                                            // consumir el segundo \uN y su reemplazo
                                            let mut k = de;
                                            for _ in 0..st.uc.max(1) {
                                                if src.get(k) == Some(&b'\\')
                                                    && src.get(k + 1) == Some(&b'\'')
                                                {
                                                    k += 4;
                                                } else {
                                                    k += 1;
                                                }
                                            }
                                            i = k.min(src.len());
                                            skip_chars = 0;
                                        }
                                    }
                                }
                                found
                            } else {
                                char::from_u32(v)
                            };
                            if let Some(ch) = ch {
                                if !st.skip && !st.fldinst {
                                    rd.text.push(ch);
                                }
                                if !(0xD800..0xDC00).contains(&v) {
                                    skip_chars = st.uc;
                                }
                            }
                        }
                    }
                    "par" | "sect" => {
                        if !st.skip {
                            rd.end_par(&st);
                        }
                    }
                    "line" => {
                        if !st.skip {
                            rd.fmt(&st);
                            rd.para.push(Inline::Break);
                        }
                    }
                    "tab" => put!("\t"),
                    "emdash" => put!("—"),
                    "endash" => put!("–"),
                    "bullet" => put!("•"),
                    "lquote" => put!("‘"),
                    "rquote" => put!("’"),
                    "ldblquote" => put!("“"),
                    "rdblquote" => put!("”"),
                    "b" => {
                        rd.fmt(&st);
                        st.bold = on;
                    }
                    "i" => {
                        rd.fmt(&st);
                        st.italic = on;
                    }
                    "strike" => {
                        rd.fmt(&st);
                        st.strike = on;
                    }
                    "f" => {
                        rd.fmt(&st);
                        st.code = param.and_then(|p| rd.fonts.get(&p)).is_some_and(|n| {
                            let n = n.to_lowercase();
                            ["mono", "courier", "consolas", "menlo"]
                                .iter()
                                .any(|m| n.contains(m))
                        });
                    }
                    "s" => rd.cur_style = param,
                    "pard" => {
                        rd.fmt(&st);
                        st.code = false;
                        rd.in_table = false;
                        rd.border = false;
                        rd.ilvl = 0;
                        rd.cur_style = None;
                    }
                    "brdrb" => rd.border = true,
                    "trhdr" => rd.hdr_row = true,
                    "plain" => {
                        rd.fmt(&st);
                        st.bold = false;
                        st.italic = false;
                        st.strike = false;
                        st.code = false;
                    }
                    "outlinelevel" => {
                        if let Some(p) = param.filter(|p| (0..6).contains(p)) {
                            rd.outline = Some(p as u8);
                        }
                    }
                    "ls" => {
                        if param != Some(0) {
                            rd.in_list_par = Some(rd.ilvl);
                        }
                    }
                    "ilvl" => {
                        rd.ilvl = param.map_or(0, |p| p.max(0) as u32);
                        if rd.in_list_par.is_some() {
                            rd.in_list_par = Some(rd.ilvl);
                        }
                    }
                    "listtext" | "pntext" => {
                        rd.fmt(&st);
                        st.listtext = true;
                    }
                    "fldinst" => st.fldinst = true,
                    "fldrslt" => {
                        rd.fmt(&st);
                        st.fldrslt = true;
                    }
                    "trowd" => {
                        rd.end_par(&st);
                        rd.in_table = true;
                        rd.cell.clear();
                        rd.cur_row.clear();
                    }
                    "intbl" => rd.in_table = true,
                    "cell" => {
                        rd.flush_text(&st);
                        let inl = std::mem::take(&mut rd.para);
                        rd.add_to_cell(inl);
                        let c = std::mem::take(&mut rd.cell);
                        rd.cur_row.push(c);
                    }
                    "row" => {
                        let mut r = std::mem::take(&mut rd.cur_row);
                        if std::mem::take(&mut rd.hdr_row) {
                            for c in r.iter_mut() {
                                if let [Inline::Bold(inner)] = c.as_mut_slice() {
                                    *c = std::mem::take(inner);
                                }
                            }
                        }
                        rd.rows.push(r);
                    }
                    _ => {}
                }
            }
            b'\r' | b'\n' => i += 1,
            _ => {
                // Texto literal: UTF-8 o página de códigos según el origen.
                let s = i;
                while i < src.len() && !matches!(src[i], b'{' | b'}' | b'\\' | b'\r' | b'\n') {
                    i += 1;
                }
                let (txt, _, _) = rd.cp.decode(&src[s..i]);
                if st.fonttbl && rd.cur_font >= 0 {
                    rd.fonts.entry(rd.cur_font).or_default().push_str(&txt);
                } else if st.stylesheet && rd.cur_def_style >= 0 {
                    rd.style_names
                        .entry(rd.cur_def_style)
                        .or_default()
                        .push_str(&txt);
                }
                if skip_chars > 0 {
                    let n = txt.chars().count();
                    let k = skip_chars.min(n);
                    skip_chars -= k;
                    let rest: String = txt.chars().skip(k).collect();
                    if !st.skip && !st.fldinst {
                        rd.text.push_str(&rest);
                    }
                } else if st.fldinst {
                    rd.fldinst_text.push_str(&txt);
                } else if !st.skip {
                    rd.text.push_str(&txt);
                }
            }
        }
    }
    rd.fmt(&st);
    rd.end_par(&st);
    rd.flush_table();
    rd.flush_lists();
    rd.flush_code();
    Document { blocks: rd.blocks }.tidy()
}
