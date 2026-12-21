//! PDF de una página con una imagen. JPEG de 1 o 3 componentes se incrusta tal cual (DCTDecode);
//! el resto se guarda como píxeles comprimidos con Flate, con máscara suave si hay transparencia.
use crate::decode;
use flate2::{write::ZlibEncoder, Compression};
use image::DynamicImage;
use onwc_core::{Error, Format, Result};
use std::io::Write;

/// (ancho, alto, componentes) de un JPEG baseline o progresivo de 8 bits.
pub(crate) fn jpeg_info(b: &[u8]) -> Option<(u32, u32, u8)> {
    if b.get(..2)? != [0xFF, 0xD8] {
        return None;
    }
    let mut p = 2;
    while p + 4 <= b.len() {
        if b[p] != 0xFF {
            p += 1;
            continue;
        }
        let m = b[p + 1];
        match m {
            0xFF => p += 1,
            0x01 | 0xD0..=0xD8 => p += 2,
            0xC0..=0xC2 => {
                let s = b.get(p + 4..p + 10)?;
                let (prec, h, w, n) = (
                    s[0],
                    u32::from(u16::from_be_bytes([s[1], s[2]])),
                    u32::from(u16::from_be_bytes([s[3], s[4]])),
                    s[5],
                );
                return (prec == 8 && w > 0 && h > 0).then_some((w, h, n));
            }
            0xD9 | 0xDA => return None,
            _ => p += 2 + usize::from(u16::from_be_bytes([b[p + 2], b[p + 3]])),
        }
    }
    None
}

fn flate(data: &[u8]) -> Result<Vec<u8>> {
    let mut e = ZlibEncoder::new(Vec::new(), Compression::new(6));
    e.write_all(data)?;
    Ok(e.finish()?)
}

struct Obj(Vec<u8>);

fn stream_obj(dict: &str, data: &[u8]) -> Obj {
    let mut v = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
    v.extend_from_slice(data);
    v.extend_from_slice(b"\nendstream");
    Obj(v)
}

pub fn image_pdf(bytes: &[u8], from: Format) -> Result<Vec<u8>> {
    let mut extra: Vec<Obj> = Vec::new(); // objetos 6 en adelante (máscara)
    let (w, h, image_obj) = match (from, jpeg_info(bytes)) {
        (Format::Jpeg, Some((w, h, n @ (1 | 3)))) => {
            let cs = if n == 1 { "/DeviceGray" } else { "/DeviceRGB" };
            (w, h, stream_obj(&format!("/Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace {cs} /BitsPerComponent 8 /Filter /DCTDecode"), bytes))
        }
        _ => {
            let img = decode(bytes, from)?;
            let (w, h) = (img.width(), img.height());
            let has_alpha = img.color().has_alpha();
            let (cs, raw): (&str, Vec<u8>) = match &img {
                DynamicImage::ImageLuma8(_)
                | DynamicImage::ImageLumaA8(_)
                | DynamicImage::ImageLuma16(_)
                | DynamicImage::ImageLumaA16(_) => ("/DeviceGray", img.to_luma8().into_raw()),
                _ => ("/DeviceRGB", img.to_rgb8().into_raw()),
            };
            let mut dict = format!("/Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace {cs} /BitsPerComponent 8 /Filter /FlateDecode");
            if has_alpha {
                let alpha: Vec<u8> = img.to_rgba8().pixels().map(|p| p[3]).collect();
                extra.push(stream_obj(&format!("/Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode"), &flate(&alpha)?));
                dict.push_str(" /SMask 6 0 R");
            }
            (w, h, stream_obj(&dict, &flate(&raw)?))
        }
    };
    // 96 puntos por pulgada de pantalla → 0,75 pt por píxel; PDF admite como máximo 14 400 pt.
    let scale = (0.75f64).min(14_400.0 / f64::from(w.max(h)));
    let (pw, ph) = (f64::from(w) * scale, f64::from(h) * scale);
    if !(pw.is_finite() && ph.is_finite()) || pw < 1.0 || ph < 1.0 {
        return Err(Error::Invalid("dimensiones de imagen no válidas".into()));
    }
    let content = format!("q {pw:.3} 0 0 {ph:.3} 0 0 cm /Im0 Do Q");
    let mut objs: Vec<Obj> = vec![
        Obj(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()),
        Obj(b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec()),
        Obj(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {pw:.3} {ph:.3}] /Resources << /XObject << /Im0 5 0 R >> >> /Contents 4 0 R >>").into_bytes()),
        stream_obj("", content.as_bytes()),
        image_obj,
    ];
    objs.extend(extra);
    let mut out = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(&o.0);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objs.len() + 1
        )
        .as_bytes(),
    );
    Ok(out)
}
