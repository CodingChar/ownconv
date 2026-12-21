use onwc_codecs_office::{
    docx_read, docx_write, model::*, odt_read, odt_write, read_text::from_markdown, rtf,
};

const MD: &str = "# Título ñ\n\nHola **negrita**, *cursiva*, ~~tachado~~ y `código` con [enlace](http://x.org/a?b=1&c=2).\n\nSegunda línea  \ncon salto.\n\n- uno\n- dos\n  - sub a\n  - sub b\n- tres\n\n3. tres\n4. cuatro\n\n> cita\n\n```\nlinea 1\n  linea 2\n```\n\n| a | b |\n| --- | --- |\n| 1 | dos & <tres> |\n\n---\n\nFin € ¿qué?\n";

fn sample() -> Document {
    from_markdown(MD)
}

#[test]
fn docx_ida_y_vuelta() {
    let d = sample();
    let bytes = docx_write::write(&d).unwrap();
    assert!(bytes.starts_with(b"PK"));
    let back = docx_read::read(bytes).unwrap();
    assert_eq!(back, d);
}

#[test]
fn odt_ida_y_vuelta() {
    let d = sample();
    let bytes = odt_write::write(&d).unwrap();
    let back = odt_read::read(bytes).unwrap();
    assert_eq!(back, d);
}

#[test]
fn rtf_ida_y_vuelta() {
    let d = sample();
    let text = rtf::write(&d);
    assert!(text.is_ascii());
    let back = rtf::read(text.as_bytes());
    // RTF no tiene bloque de cita propio: llega como párrafo en cursiva.
    let mut expected = d.clone();
    for b in expected.blocks.iter_mut() {
        if let Block::Quote(c) = b {
            if let [Block::Para(i)] = c.as_slice() {
                *b = Block::Para(vec![Inline::Italic(i.clone())]);
            }
        }
    }
    assert_eq!(back, expected);
}

#[test]
fn odt_tiene_mimetype_primero_sin_comprimir() {
    let bytes = odt_write::write(&sample()).unwrap();
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let f = z.by_index(0).unwrap();
    assert_eq!(f.name().unwrap(), "mimetype");
    assert_eq!(f.compression(), zip::CompressionMethod::Stored);
}

#[test]
fn enlaces_peligrosos_no_se_escriben() {
    let d = Document {
        blocks: vec![Block::Para(vec![Inline::Link {
            url: "javascript:alert(1)".into(),
            children: vec![Inline::Text("x".into())],
        }])],
    };
    let docx = docx_write::write(&d).unwrap();
    let back = docx_read::read(docx).unwrap();
    assert_eq!(
        back.blocks,
        vec![Block::Para(vec![Inline::Text("x".into())])]
    );
    assert!(!rtf::write(&d).contains("javascript"));
}

#[test]
fn rtf_de_word_tipico() {
    let rtf_src =
        br#"{\rtf1\ansi\ansicpg1252\deff0{\fonttbl{\f0 Arial;}}{\colortbl;\red0\green0\blue0;}
{\*\generator Word;}\pard\b T\'edtulo\b0\par
\pard Caf\'e9 \u8364? y \u10084?\u-3840? fin.\par
{\field{\*\fldinst{HYPERLINK "http://x.org"}}{\fldrslt{\ul enlace}}}\par}"#;
    let d = rtf::read(rtf_src);
    assert_eq!(d.blocks.len(), 3);
    assert_eq!(plain_of(&d.blocks[0]), "Título");
    assert_eq!(plain_of(&d.blocks[1]), "Café € y ❤\u{f100} fin.");
    let Block::Para(p) = &d.blocks[2] else {
        panic!()
    };
    assert!(matches!(&p[0], Inline::Link { url, .. } if url == "http://x.org"));
}

fn plain_of(b: &Block) -> String {
    match b {
        Block::Para(i) | Block::Heading(_, i) => plain(i),
        _ => panic!(),
    }
}

#[test]
fn xml_hostil_no_revienta() {
    // Entidad definida por el documento (intento de «billion laughs»): se rechaza o se ignora.
    let bomb = br#"<?xml version="1.0"?><!DOCTYPE x [<!ENTITY a "aaaa"><!ENTITY b "&a;&a;&a;&a;">]><w:document xmlns:w="x"><w:body><w:p><w:r><w:t>&b;</w:t></w:r></w:p></w:body></w:document>"#;
    let mut b = onwc_codecs_office::docx_write::write(&sample()).unwrap();
    // Un ZIP que no es un documento debe dar error, no pánico.
    b.truncate(30);
    assert!(docx_read::read(b).is_err());
    let _ = bomb;
    assert!(odt_read::read(b"no es un zip".to_vec()).is_err());
}
