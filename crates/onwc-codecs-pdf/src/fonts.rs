//! Las 14 fuentes estándar de PDF no se incrustan: basta con sus anchos.
//! Solo se usan Helvetica (normal, negrita, cursiva) y Courier, con codificación WinAnsi.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Font {
    Regular,
    Bold,
    Italic,
    BoldItalic,
    Mono,
}

impl Font {
    pub const ALL: [Font; 5] = [
        Font::Regular,
        Font::Bold,
        Font::Italic,
        Font::BoldItalic,
        Font::Mono,
    ];

    pub fn base_name(self) -> &'static str {
        match self {
            Font::Regular => "Helvetica",
            Font::Bold => "Helvetica-Bold",
            Font::Italic => "Helvetica-Oblique",
            Font::BoldItalic => "Helvetica-BoldOblique",
            Font::Mono => "Courier",
        }
    }

    pub fn resource(self) -> &'static str {
        match self {
            Font::Regular => "F1",
            Font::Bold => "F2",
            Font::Italic => "F3",
            Font::BoldItalic => "F4",
            Font::Mono => "F5",
        }
    }

    pub fn with(bold: bool, italic: bool) -> Font {
        match (bold, italic) {
            (false, false) => Font::Regular,
            (true, false) => Font::Bold,
            (false, true) => Font::Italic,
            (true, true) => Font::BoldItalic,
        }
    }
}

/// Anchos de Helvetica para ASCII 32..=126, en milésimas de em.
const HELV: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556,
    556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556, 1015, 667, 667, 722, 722, 667,
    611, 778, 722, 278, 500, 667, 556, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667,
    667, 611, 278, 278, 278, 469, 556, 333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500,
    222, 833, 556, 556, 556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
];

/// Anchos de Helvetica-Bold para ASCII 32..=126.
const HELV_B: [u16; 95] = [
    278, 333, 474, 556, 556, 889, 722, 238, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556,
    556, 556, 556, 556, 556, 556, 556, 333, 333, 584, 584, 584, 611, 975, 722, 722, 722, 722, 667,
    611, 778, 722, 278, 556, 722, 611, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667,
    667, 611, 333, 278, 333, 584, 556, 333, 556, 611, 556, 611, 556, 333, 611, 611, 278, 278, 556,
    278, 889, 611, 611, 611, 611, 389, 556, 333, 611, 556, 778, 556, 556, 500, 389, 280, 389, 584,
];

/// Letra base de las vocales y consonantes acentuadas de Latin-1 (0xC0..=0xFF).
fn base_letter(c: char) -> Option<char> {
    Some(match c {
        'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' => 'A',
        'Ç' => 'C',
        'È' | 'É' | 'Ê' | 'Ë' => 'E',
        'Ì' | 'Í' | 'Î' | 'Ï' => 'I',
        'Ð' => 'D',
        'Ñ' => 'N',
        'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' => 'O',
        'Ù' | 'Ú' | 'Û' | 'Ü' => 'U',
        'Ý' | 'Ÿ' => 'Y',
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
        'ç' => 'c',
        'è' | 'é' | 'ê' | 'ë' => 'e',
        'ì' | 'í' | 'î' | 'ï' => 'i',
        'ð' => 'o',
        'ñ' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' => 'o',
        'ù' | 'ú' | 'û' | 'ü' => 'u',
        'ý' | 'ÿ' => 'y',
        'Š' => 'S',
        'š' => 's',
        'Ž' => 'Z',
        'ž' => 'z',
        'þ' | 'Þ' => 'p',
        _ => return None,
    })
}

/// Ancho de un carácter en milésimas de em. Para texto ya filtrado a WinAnsi.
pub fn width(font: Font, c: char) -> u16 {
    if font == Font::Mono {
        return 600;
    }
    let bold = matches!(font, Font::Bold | Font::BoldItalic);
    let table = if bold { &HELV_B } else { &HELV };
    if (' '..='~').contains(&c) {
        return table[c as usize - 32];
    }
    if let Some(b) = base_letter(c) {
        return table[b as usize - 32];
    }
    match c {
        'Æ' => 1000,
        'æ' => 889,
        'Œ' => 1000,
        'œ' => 944,
        'ß' => 611,
        '€' => 556,
        '•' => 350,
        '–' => 556,
        '—' | '…' | '™' => 1000,
        '‘' | '’' | '‚' => {
            if bold {
                278
            } else {
                222
            }
        }
        '“' | '”' | '„' => {
            if bold {
                500
            } else {
                333
            }
        }
        '\u{a0}' => 278,
        '¡' | '¸' | '¨' | '´' | '¯' | '¹' | '²' | '³' => 333,
        '¢' | '£' | '¤' | '¥' | '§' | 'µ' => 556,
        '©' | '®' => 737,
        '«' | '»' => 556,
        '¬' | '±' | '×' | '÷' => 584,
        '°' => 400,
        '¶' => 537,
        '·' => 278,
        '¼' | '½' | '¾' => 834,
        '¿' => 611,
        'ª' => 370,
        'º' => 365,
        '¦' => 260,
        _ => 556,
    }
}

pub fn text_width(font: Font, s: &str) -> f32 {
    s.chars().map(|c| width(font, c) as f32).sum::<f32>() / 1000.0
}

/// ¿Se puede escribir el carácter con la codificación WinAnsi?
pub fn encodable(c: char) -> bool {
    if (' '..='~').contains(&c) {
        return true;
    }
    let mut b = [0u8; 4];
    let (_, _, bad) = encoding_rs::WINDOWS_1252.encode(c.encode_utf8(&mut b));
    !bad && (c as u32) >= 0xA0
        || matches!(
            c,
            '€' | '‚'
                | 'ƒ'
                | '„'
                | '…'
                | '†'
                | '‡'
                | 'ˆ'
                | '‰'
                | 'Š'
                | '‹'
                | 'Œ'
                | 'Ž'
                | '‘'
                | '’'
                | '“'
                | '”'
                | '•'
                | '–'
                | '—'
                | '˜'
                | '™'
                | 'š'
                | '›'
                | 'œ'
                | 'ž'
                | 'Ÿ'
        )
}

/// Normaliza el texto a lo que la fuente puede mostrar; lo demás pasa a «?».
pub fn clean(s: &str) -> String {
    s.chars()
        .filter_map(|c| match c {
            '\t' => Some(' '),
            '\r' | '\u{200b}' | '\u{feff}' | '\u{ad}' => None,
            c if c.is_control() => None,
            c if encodable(c) => Some(c),
            _ => Some('?'),
        })
        .collect()
}

/// Bytes WinAnsi de un texto ya normalizado con `clean`.
pub fn encode(s: &str) -> Vec<u8> {
    let (b, _, _) = encoding_rs::WINDOWS_1252.encode(s);
    b.into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchos_conocidos() {
        assert_eq!(width(Font::Regular, 'a'), 556);
        assert_eq!(width(Font::Regular, 'ñ'), 556);
        assert_eq!(width(Font::Bold, 'W'), 944);
        assert_eq!(width(Font::Mono, 'x'), 600);
        // «Hello» en Helvetica: 722+556+222+222+556 = 2278
        assert!((text_width(Font::Regular, "Hello") - 2.278).abs() < 1e-6);
    }

    #[test]
    fn limpieza_de_texto() {
        assert_eq!(clean("año €\t“x” ✓ 漢"), "año € “x” ? ?");
        assert_eq!(encode("año €"), b"a\xf1o \x80");
    }
}
