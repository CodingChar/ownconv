//! Imágenes: PNG, JPEG, GIF, BMP, TIFF y WebP entre sí, y hacia PDF (una imagen por página).
//! Los JPEG se incrustan en el PDF sin recomprimir.
mod pdf;

use image::{DynamicImage, ImageFormat, ImageReader, Limits};
use onwc_core::{Converter, Error, Format, Loss, Options, Registry, Result};
use std::io::{BufRead, Cursor, Read, Write};

/// Archivo de imagen máximo en memoria y memoria máxima de decodificación.
const MAX_FILE: u64 = 256 * 1024 * 1024;
const MAX_ALLOC: u64 = 768 * 1024 * 1024;

fn bad(e: impl std::fmt::Display) -> Error {
    Error::Invalid(format!("imagen no válida o no admitida: {e}"))
}

fn image_format(f: Format) -> Option<ImageFormat> {
    Some(match f {
        Format::Png => ImageFormat::Png,
        Format::Jpeg => ImageFormat::Jpeg,
        Format::Gif => ImageFormat::Gif,
        Format::Bmp => ImageFormat::Bmp,
        Format::Tiff => ImageFormat::Tiff,
        Format::Webp => ImageFormat::WebP,
        _ => return None,
    })
}

fn read_all(input: &mut dyn BufRead) -> Result<Vec<u8>> {
    let mut v = Vec::new();
    input.take(MAX_FILE + 1).read_to_end(&mut v)?;
    if v.len() as u64 > MAX_FILE {
        return Err(Error::Invalid(
            "imagen demasiado grande (más de 256 MiB)".into(),
        ));
    }
    Ok(v)
}

pub(crate) fn decode(bytes: &[u8], from: Format) -> Result<DynamicImage> {
    let fmt =
        image_format(from).ok_or_else(|| Error::Invalid("formato de imagen no admitido".into()))?;
    let mut r = ImageReader::with_format(Cursor::new(bytes), fmt);
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_ALLOC);
    limits.max_image_width = Some(30_000);
    limits.max_image_height = Some(30_000);
    r.limits(limits);
    r.decode().map_err(bad)
}

/// JPEG no admite transparencia: se compone sobre blanco.
fn flatten(img: DynamicImage) -> DynamicImage {
    if !img.color().has_alpha() {
        return img;
    }
    let mut rgba = img.to_rgba8();
    for p in rgba.pixels_mut() {
        let a = u32::from(p[3]);
        for c in &mut p.0[..3] {
            *c = ((u32::from(*c) * a + 255 * (255 - a) + 127) / 255) as u8;
        }
        p[3] = 255;
    }
    DynamicImage::ImageRgba8(rgba).to_rgb8().into()
}

fn encode(img: DynamicImage, to: Format, out: &mut dyn Write) -> Result<()> {
    let mut buf = Cursor::new(Vec::new());
    match to {
        Format::Jpeg => {
            let rgb = flatten(img);
            let rgb = if rgb.color().has_alpha() {
                rgb.to_rgb8().into()
            } else {
                rgb
            };
            // 16 bits por canal o gris con alfa no los admite JPEG: se normaliza a 8 bits.
            let rgb = match rgb {
                DynamicImage::ImageLuma8(_) | DynamicImage::ImageRgb8(_) => rgb,
                other => other.to_rgb8().into(),
            };
            let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 92);
            rgb.write_with_encoder(enc).map_err(bad)?;
        }
        Format::Bmp => {
            // BMP clásico: sin alfa (muchos lectores lo ignoran) y 8 bits.
            let img = if img.color().has_alpha() {
                flatten(img)
            } else {
                img
            };
            let img = DynamicImage::ImageRgb8(img.to_rgb8());
            img.write_to(&mut buf, ImageFormat::Bmp).map_err(bad)?;
        }
        Format::Gif => {
            // GIF solo guarda 256 colores: la biblioteca cuantiza la imagen.
            let rgba = img.to_rgba8();
            let mut enc = image::codecs::gif::GifEncoder::new(&mut buf);
            enc.encode_frame(image::Frame::new(rgba)).map_err(bad)?;
        }
        Format::Png | Format::Tiff | Format::Webp => {
            let fmt =
                image_format(to).ok_or_else(|| Error::Invalid("formato no admitido".into()))?;
            let img = if to == Format::Webp {
                DynamicImage::ImageRgba8(img.to_rgba8())
            } else {
                img
            };
            img.write_to(&mut buf, fmt).map_err(bad)?;
        }
        _ => return Err(Error::NoRoute { from: to, to }),
    }
    out.write_all(buf.get_ref())?;
    Ok(())
}

struct ImgToImg {
    from: Format,
    to: Format,
}

impl Converter for ImgToImg {
    fn input_format(&self) -> Format {
        self.from
    }
    fn output_format(&self) -> Format {
        self.to
    }
    fn loss(&self) -> Loss {
        match (self.from, self.to) {
            (_, Format::Jpeg) => Loss::Possible(
                "JPEG comprime con pérdida y no admite transparencia (se compone sobre blanco)",
            ),
            (_, Format::Gif) => Loss::Possible(
                "GIF guarda como máximo 256 colores y solo se escribe la imagen estática",
            ),
            (Format::Gif, _) => {
                Loss::Possible("de un GIF animado solo se toma el primer fotograma")
            }
            (_, Format::Bmp) => {
                Loss::Possible("BMP no guarda transparencia (se compone sobre blanco)")
            }
            _ => Loss::None,
        }
    }
    fn convert(&self, input: &mut dyn BufRead, out: &mut dyn Write, _opts: &Options) -> Result<()> {
        let bytes = read_all(input)?;
        encode(decode(&bytes, self.from)?, self.to, out)
    }
}

struct ImgToPdf {
    from: Format,
}

impl Converter for ImgToPdf {
    fn input_format(&self) -> Format {
        self.from
    }
    fn output_format(&self) -> Format {
        Format::Pdf
    }
    fn loss(&self) -> Loss {
        if self.from == Format::Gif {
            Loss::Possible("de un GIF animado solo se toma el primer fotograma")
        } else {
            Loss::None
        }
    }
    fn convert(&self, input: &mut dyn BufRead, out: &mut dyn Write, _opts: &Options) -> Result<()> {
        let bytes = read_all(input)?;
        out.write_all(&pdf::image_pdf(&bytes, self.from)?)?;
        Ok(())
    }
}

pub fn register_all(r: &mut Registry) {
    use Format::*;
    let all = [Png, Jpeg, Gif, Bmp, Tiff, Webp];
    for &from in &all {
        for &to in &all {
            if from != to {
                r.register(ImgToImg { from, to });
            }
        }
        r.register(ImgToPdf { from });
    }
}

#[cfg(test)]
mod tests;
