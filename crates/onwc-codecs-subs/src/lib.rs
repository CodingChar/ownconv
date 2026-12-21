//! Subtítulos: SRT ↔ WebVTT ↔ ASS/SSA y → TXT, sobre una lista de líneas con tiempos.
//!
//! El texto de cada línea usa solo `\n` y las marcas `<i>`, `<b>`, `<u>`; el resto del
//! formato (posición, color, fuentes, karaoke) se descarta y se avisa como pérdida.
use onwc_core::{Converter, Error, Format, Loss, Options, Registry, Result};
use std::io::{BufRead, Write};

#[derive(Debug, Clone, PartialEq)]
pub struct Cue {
    pub start: u64, // milisegundos
    pub end: u64,
    pub text: String,
}

// ---------------------------------------------------------------- utilidades

fn read_all(input: &mut dyn BufRead) -> Result<String> {
    let mut s = String::new();
    input
        .read_to_string(&mut s)
        .map_err(|e| Error::Invalid(format!("subtítulos no válidos (¿codificación?): {e}")))?;
    Ok(s.replace("\r\n", "\n").replace('\r', "\n"))
}

/// Interpreta `[HH:]MM:SS[,.]mmm`; las fracciones de 1 o 2 dígitos se completan (`.5` = 500 ms).
fn parse_time(t: &str) -> Option<u64> {
    let t = t.trim();
    let (hms, frac) = t.split_once([',', '.']).unwrap_or((t, "0"));
    let mut parts = hms.split(':').map(|p| p.trim().parse::<u64>().ok());
    let a = parts.next()??;
    let b = parts.next()??;
    let c = parts.next();
    if parts.next().is_some() {
        return None;
    }
    let (h, m, s) = match c {
        Some(c) => (a, b, c?),
        None => (0, a, b),
    };
    if m > 59
        || s > 59
        || frac.is_empty()
        || frac.len() > 9
        || !frac.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let mut f = frac.to_string();
    f.truncate(3);
    while f.len() < 3 {
        f.push('0');
    }
    Some(((h * 60 + m) * 60 + s) * 1000 + f.parse::<u64>().ok()?)
}

fn fmt_time(ms: u64, sep: char) -> String {
    format!(
        "{:02}:{:02}:{:02}{sep}{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

fn fmt_time_ass(ms: u64) -> String {
    let cs = (ms + 5) / 10;
    format!(
        "{}:{:02}:{:02}.{:02}",
        cs / 360_000,
        cs / 6000 % 60,
        cs / 100 % 60,
        cs % 100
    )
}

/// Conserva solo `<i> <b> <u>` (y sus cierres); quita las demás etiquetas y decodifica entidades básicas.
fn keep_basic_tags(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('<') {
        out.push_str(&rest[..i]);
        match rest[i..].find('>') {
            Some(j) => {
                let tag = rest[i + 1..i + j].trim().to_ascii_lowercase();
                if matches!(tag.as_str(), "i" | "b" | "u" | "/i" | "/b" | "/u") {
                    out.push('<');
                    out.push_str(&tag);
                    out.push('>');
                }
                rest = &rest[i + j + 1..];
            }
            None => {
                out.push_str(&rest[i..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

fn strip_tags(s: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for c in s.chars() {
        match c {
            '<' => inside = true,
            '>' if inside => inside = false,
            c if !inside => out.push(c),
            _ => {}
        }
    }
    out
}

fn unescape_vtt(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", "\u{a0}")
        .replace("&lrm;", "")
        .replace("&rlm;", "")
        .replace("&amp;", "&")
}

fn escape_vtt(s: &str) -> String {
    // Se protegen `&` y `<` que no sean nuestras marcas.
    let mut out = String::new();
    let mut rest = s.replace('&', "&amp;");
    while let Some(i) = rest.find('<') {
        let (head, tail) = rest.split_at(i);
        out.push_str(head);
        let basic = ["<i>", "<b>", "<u>", "</i>", "</b>", "</u>"]
            .iter()
            .find(|t| tail.starts_with(**t));
        match basic {
            Some(t) => {
                out.push_str(t);
                rest = tail[t.len()..].to_string();
            }
            None => {
                out.push_str("&lt;");
                rest = tail[1..].to_string();
            }
        }
    }
    out.push_str(&rest);
    out
}

fn tidy_text(s: &str) -> String {
    s.lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

// ------------------------------------------------------------------ lectores

fn parse_arrow_line(line: &str) -> Option<(u64, u64)> {
    let (a, b) = line.split_once("-->")?;
    // En VTT puede haber ajustes tras el segundo tiempo.
    let b = b.trim().split_whitespace().next()?;
    Some((parse_time(a)?, parse_time(b)?))
}

/// SRT y WebVTT comparten estructura de bloques separados por líneas en blanco.
fn parse_blocks(src: &str, vtt: bool) -> Result<Vec<Cue>> {
    let src = src.trim_start_matches('\u{feff}');
    let mut cues = Vec::new();
    for block in src.split("\n\n") {
        let lines: Vec<&str> = block.lines().collect();
        let Some(pos) = lines.iter().position(|l| l.contains("-->")) else {
            continue;
        };
        if vtt
            && lines.first().is_some_and(|l| {
                l.starts_with("NOTE")
                    || l.starts_with("STYLE")
                    || l.starts_with("REGION")
                    || l.starts_with("WEBVTT")
            })
            && pos > 0
        {
            continue;
        }
        // Solo se admite como máximo una línea de identificador antes de los tiempos.
        if pos > 1 {
            continue;
        }
        let Some((start, end)) = parse_arrow_line(lines[pos]) else {
            continue;
        };
        let mut text = lines[pos + 1..].join("\n");
        if vtt {
            text = unescape_vtt(&keep_basic_tags(&text_without_stamps(&voice_to_prefix(
                &text,
            ))));
        } else {
            text = keep_basic_tags(&text);
        }
        let text = tidy_text(&text);
        if !text.is_empty() {
            cues.push(Cue { start, end, text });
        }
    }
    if cues.is_empty() && !src.trim().is_empty() {
        return Err(Error::Invalid(format!(
            "no se encontró ningún subtítulo {}",
            if vtt { "WebVTT" } else { "SRT" }
        )));
    }
    Ok(cues)
}

/// `<v Nombre>texto</v>` → `Nombre: texto`.
fn voice_to_prefix(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("<v") {
        let after = &rest[i + 2..];
        let ok = after.starts_with(' ') || after.starts_with('.');
        match (ok, after.find('>')) {
            (true, Some(j)) => {
                out.push_str(&rest[..i]);
                let name = after[..j].trim_start_matches(|c: char| c != ' ').trim();
                if !name.is_empty() {
                    out.push_str(name);
                    out.push_str(": ");
                }
                rest = &after[j + 1..];
            }
            _ => {
                out.push_str(&rest[..i + 2]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out.replace("</v>", "")
}

/// Quita marcas de tiempo internas `<00:00:01.000>` de VTT.
fn text_without_stamps(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('<') {
        let tail = &rest[i + 1..];
        if let Some(j) = tail.find('>') {
            if tail[..j]
                .chars()
                .all(|c| c.is_ascii_digit() || c == ':' || c == '.')
                && j > 0
            {
                out.push_str(&rest[..i]);
                rest = &tail[j + 1..];
                continue;
            }
        }
        out.push_str(&rest[..i + 1]);
        rest = tail;
    }
    out.push_str(rest);
    out
}

/// Convierte `{\i1}`, `{\b1}`, `{\u1}` y `\N` de ASS al texto interno; descarta el resto de `{…}`.
fn ass_text_to_internal(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    let (mut i_on, mut b_on, mut u_on) = (false, false, false);
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        let Some(j) = rest[i..].find('}') else {
            rest = &rest[i..];
            break;
        };
        let body = &rest[i + 1..i + j];
        for ov in body.split('\\').skip(1) {
            let flag = |on: &mut bool, tag: &str, out: &mut String| {
                let want = ov.ends_with('1');
                if *on != want {
                    out.push_str(&format!("<{}{}>", if want { "" } else { "/" }, tag));
                    *on = want;
                }
            };
            match ov.chars().next() {
                Some('i') if ov.len() == 2 => flag(&mut i_on, "i", &mut out),
                Some('b') if ov.len() == 2 => flag(&mut b_on, "b", &mut out),
                Some('u') if ov.len() == 2 => flag(&mut u_on, "u", &mut out),
                _ => {}
            }
        }
        rest = &rest[i + j + 1..];
    }
    out.push_str(rest);
    for (on, t) in [(i_on, "i"), (b_on, "b"), (u_on, "u")] {
        if on {
            out.push_str(&format!("</{t}>"));
        }
    }
    out.replace("\\N", "\n")
        .replace("\\n", "\n")
        .replace("\\h", "\u{a0}")
}

fn parse_ass(src: &str) -> Result<Vec<Cue>> {
    let src = src.trim_start_matches('\u{feff}');
    let mut in_events = false;
    let mut cols: Vec<String> = Vec::new();
    let mut cues = Vec::new();
    for line in src.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            in_events = l.eq_ignore_ascii_case("[events]");
            continue;
        }
        if !in_events {
            continue;
        }
        if let Some(f) = l.strip_prefix("Format:") {
            cols = f
                .split(',')
                .map(|c| c.trim().to_ascii_lowercase())
                .collect();
        } else if let Some(d) = l.strip_prefix("Dialogue:") {
            let cols_ref: &[String] = if cols.is_empty() { &[] } else { &cols };
            let n = cols_ref.len().max(10);
            let fields: Vec<&str> = d.trim_start().splitn(n, ',').collect();
            let idx = |name: &str, default: usize| {
                cols_ref.iter().position(|c| c == name).unwrap_or(default)
            };
            let (si, ei, ti) = (idx("start", 1), idx("end", 2), idx("text", n - 1));
            let (Some(s), Some(e), Some(t)) = (fields.get(si), fields.get(ei), fields.get(ti))
            else {
                continue;
            };
            let (Some(start), Some(end)) = (parse_time(s), parse_time(e)) else {
                continue;
            };
            let text = tidy_text(&ass_text_to_internal(t));
            if !text.is_empty() {
                cues.push(Cue { start, end, text });
            }
        }
    }
    if cues.is_empty() {
        return Err(Error::Invalid(
            "no se encontró ningún diálogo ASS/SSA".into(),
        ));
    }
    cues.sort_by_key(|c| (c.start, c.end));
    Ok(cues)
}

// ----------------------------------------------------------------- escritores

fn write_srt(cues: &[Cue], out: &mut dyn Write) -> Result<()> {
    for (i, c) in cues.iter().enumerate() {
        writeln!(
            out,
            "{}\n{} --> {}\n{}\n",
            i + 1,
            fmt_time(c.start, ','),
            fmt_time(c.end, ','),
            c.text
        )?;
    }
    Ok(())
}

fn write_vtt(cues: &[Cue], out: &mut dyn Write) -> Result<()> {
    write!(out, "WEBVTT\n\n")?;
    for c in cues {
        // Una línea en blanco dentro del texto terminaría el bloque.
        let text = escape_vtt(&c.text).replace("\n\n", "\n");
        writeln!(
            out,
            "{} --> {}\n{}\n",
            fmt_time(c.start, '.'),
            fmt_time(c.end, '.'),
            text
        )?;
    }
    Ok(())
}

fn internal_to_ass(s: &str) -> String {
    s.replace("<i>", "{\\i1}")
        .replace("</i>", "{\\i0}")
        .replace("<b>", "{\\b1}")
        .replace("</b>", "{\\b0}")
        .replace("<u>", "{\\u1}")
        .replace("</u>", "{\\u0}")
        .replace('\n', "\\N")
        .replace('{', "(")
        .replace("(\\", "{\\")
}

fn write_ass(cues: &[Cue], out: &mut dyn Write) -> Result<()> {
    write!(
        out,
        "[Script Info]\nScriptType: v4.00+\nWrapStyle: 0\nScaledBorderAndShadow: yes\nPlayResX: 1280\nPlayResY: 720\n\n\
         [V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n\
         Style: Default,Arial,48,&H00FFFFFF,&H000000FF,&H00000000,&H64000000,0,0,0,0,100,100,0,0,1,2,1,2,20,20,30,1\n\n\
         [Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n"
    )?;
    for c in cues {
        writeln!(
            out,
            "Dialogue: 0,{},{},Default,,0,0,0,,{}",
            fmt_time_ass(c.start),
            fmt_time_ass(c.end),
            internal_to_ass(&c.text)
        )?;
    }
    Ok(())
}

fn write_txt(cues: &[Cue], out: &mut dyn Write) -> Result<()> {
    for c in cues {
        writeln!(out, "{}\n", strip_tags(&c.text))?;
    }
    Ok(())
}

// ---------------------------------------------------------------- conversores

struct Subs {
    from: Format,
    to: Format,
}

impl Converter for Subs {
    fn input_format(&self) -> Format {
        self.from
    }
    fn output_format(&self) -> Format {
        self.to
    }
    fn loss(&self) -> Loss {
        match (self.from, self.to) {
            (Format::Srt, Format::Vtt) | (Format::Vtt, Format::Srt) => {
                Loss::Possible("se pierden las posiciones y ajustes de cada línea")
            }
            (_, Format::Txt) => Loss::Possible("se pierden los tiempos y el formato"),
            (Format::Srt, Format::Ass) | (Format::Vtt, Format::Ass) => Loss::None,
            _ => Loss::Possible("se pierden estilos, posiciones, colores y efectos"),
        }
    }
    fn convert(&self, input: &mut dyn BufRead, out: &mut dyn Write, _opts: &Options) -> Result<()> {
        let src = read_all(input)?;
        let cues = match self.from {
            Format::Srt => parse_blocks(&src, false)?,
            Format::Vtt => {
                let t = src.trim_start_matches('\u{feff}');
                if !t.starts_with("WEBVTT") {
                    return Err(Error::Invalid(
                        "no es un archivo WebVTT (falta la cabecera WEBVTT)".into(),
                    ));
                }
                parse_blocks(&src, true)?
            }
            Format::Ass => parse_ass(&src)?,
            _ => return Err(Error::Invalid("formato de subtítulos no admitido".into())),
        };
        match self.to {
            Format::Srt => write_srt(&cues, out),
            Format::Vtt => write_vtt(&cues, out),
            Format::Ass => write_ass(&cues, out),
            Format::Txt => write_txt(&cues, out),
            _ => Err(Error::Invalid("formato de subtítulos no admitido".into())),
        }
    }
}

pub fn register_all(r: &mut Registry) {
    use Format::*;
    for from in [Srt, Vtt, Ass] {
        for to in [Srt, Vtt, Ass, Txt] {
            if from != to {
                r.register(Subs { from, to });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conv(from: Format, to: Format, src: &str) -> String {
        let mut out = Vec::new();
        Subs { from, to }
            .convert(&mut src.as_bytes(), &mut out, &Options::default())
            .unwrap();
        String::from_utf8(out).unwrap()
    }

    const SRT: &str = "1\n00:00:01,000 --> 00:00:03,500\nHola <i>mundo</i>\nsegunda línea\n\n2\n00:01:00,250 --> 01:02:03,999\n<font color=\"red\">Adiós</font> & más\n\n";

    #[test]
    fn tiempos() {
        assert_eq!(parse_time("00:00:01,5"), Some(1500));
        assert_eq!(parse_time("1:02.345"), Some(62_345));
        assert_eq!(parse_time("01:02:03.004"), Some(3_723_004));
        assert_eq!(parse_time("00:61:00,000"), None);
        assert_eq!(parse_time("xx"), None);
        assert_eq!(fmt_time(3_723_004, '.'), "01:02:03.004");
        assert_eq!(fmt_time_ass(3_723_004), "1:02:03.00");
        assert_eq!(fmt_time_ass(1999), "0:00:02.00");
    }

    #[test]
    fn srt_a_vtt_y_de_vuelta() {
        let vtt = conv(Format::Srt, Format::Vtt, SRT);
        assert!(
            vtt.starts_with(
                "WEBVTT\n\n00:00:01.000 --> 00:00:03.500\nHola <i>mundo</i>\nsegunda línea\n"
            ),
            "{vtt}"
        );
        assert!(vtt.contains("Adiós &amp; más"), "{vtt}");
        let srt = conv(Format::Vtt, Format::Srt, &vtt);
        assert!(
            srt.contains("00:01:00,250 --> 01:02:03,999\nAdiós & más"),
            "{srt}"
        );
        assert!(srt.starts_with(
            "1\n00:00:01,000 --> 00:00:03,500\nHola <i>mundo</i>\nsegunda línea\n\n2\n"
        ));
    }

    #[test]
    fn srt_a_ass_y_de_vuelta() {
        let ass = conv(Format::Srt, Format::Ass, SRT);
        assert!(ass.contains("Dialogue: 0,0:00:01.00,0:00:03.50,Default,,0,0,0,,Hola {\\i1}mundo{\\i0}\\Nsegunda línea"), "{ass}");
        let back = conv(Format::Ass, Format::Srt, &ass);
        assert!(
            back.contains("00:00:01,000 --> 00:00:03,500\nHola <i>mundo</i>\nsegunda línea"),
            "{back}"
        );
    }

    #[test]
    fn vtt_con_ajustes_notas_y_voces() {
        let vtt = "WEBVTT - título\n\nNOTE esto es una nota\n\nSTYLE\n::cue { color: red }\n\nintro\n00:01.000 --> 00:02.000 line:90% align:start\n<v Ana>Hola <c.rojo>a</c> <00:01.500>todos</v>\n\n00:03.000 --> 00:04.000\nFin\n";
        let srt = conv(Format::Vtt, Format::Srt, vtt);
        assert_eq!(srt, "1\n00:00:01,000 --> 00:00:02,000\nAna: Hola a todos\n\n2\n00:00:03,000 --> 00:00:04,000\nFin\n\n");
        assert!(Subs {
            from: Format::Vtt,
            to: Format::Srt
        }
        .convert(
            &mut "no es vtt".as_bytes(),
            &mut Vec::new(),
            &Options::default()
        )
        .is_err());
    }

    #[test]
    fn ass_real_con_estilos_y_comas_en_el_texto() {
        let ass = "[Script Info]\nTitle: x\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nComment: 0,0:00:00.00,0:00:01.00,Default,,0,0,0,,nota\nDialogue: 0,0:00:05.00,0:00:06.50,Default,,0,0,0,,{\\an8\\pos(1,2)}Hola, {\\b1}mundo{\\b0}\\Nfin\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,primero\n";
        let t = conv(Format::Ass, Format::Txt, ass);
        assert_eq!(t, "primero\n\nHola, mundo\nfin\n\n");
        let srt = conv(Format::Ass, Format::Srt, ass);
        assert!(
            srt.contains("2\n00:00:05,000 --> 00:00:06,500\nHola, <b>mundo</b>\nfin"),
            "{srt}"
        );
    }

    #[test]
    fn entradas_malas_dan_error() {
        for (f, s) in [
            (Format::Srt, "esto no es srt"),
            (Format::Ass, "[Events]\n"),
            (Format::Vtt, "WEBVTT\n\nnada"),
        ] {
            assert!(
                Subs {
                    from: f,
                    to: Format::Txt
                }
                .convert(&mut s.as_bytes(), &mut Vec::new(), &Options::default())
                .is_err(),
                "{f}"
            );
        }
        // Vacío es válido: sin líneas.
        assert_eq!(conv(Format::Srt, Format::Vtt, ""), "WEBVTT\n\n");
    }
}
