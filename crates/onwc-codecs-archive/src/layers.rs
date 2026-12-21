//! Capas de compresión de un solo flujo: gzip, bzip2, xz y zstd.
use onwc_core::{
    archive::{Compression, Layer, LayerWriter},
    Error, Result,
};
use std::io::{self, Read, Write};

fn bad(what: &str, e: impl std::fmt::Display) -> Error {
    Error::Invalid(format!("{what}: {e}"))
}

/// Comprueba el nivel pedido contra el rango de la capa.
fn level_in(range: (u32, u32, u32), level: Option<u32>, name: &str) -> Result<u32> {
    let (lo, hi, def) = range;
    match level {
        None => Ok(def),
        Some(l) if (lo..=hi).contains(&l) => Ok(l),
        Some(l) => Err(Error::Invalid(format!(
            "nivel {l} no válido para {name}: use de {lo} a {hi}"
        ))),
    }
}

// ---------------------------------------------------------------- gzip

pub struct Gz;

struct GzWriter<'a>(flate2::write::GzEncoder<Box<dyn Write + 'a>>);

impl Write for GzWriter<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.0.write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl LayerWriter for GzWriter<'_> {
    fn finish(self: Box<Self>) -> io::Result<()> {
        let mut inner = self.0.finish()?;
        inner.flush()
    }
}

impl Layer for Gz {
    fn compression(&self) -> Compression {
        Compression::Gz
    }
    fn levels(&self) -> (u32, u32, u32) {
        (0, 9, 6)
    }
    fn reader<'a>(&self, src: Box<dyn Read + 'a>) -> Result<Box<dyn Read + 'a>> {
        // Varios miembros seguidos se leen como un solo flujo (como hace `gzip -d`).
        Ok(Box::new(flate2::read::MultiGzDecoder::new(src)))
    }
    fn writer<'a>(
        &self,
        dst: Box<dyn Write + 'a>,
        level: Option<u32>,
        _threads: usize,
    ) -> Result<Box<dyn LayerWriter + 'a>> {
        let l = level_in(self.levels(), level, "gzip")?;
        Ok(Box::new(GzWriter(flate2::write::GzEncoder::new(
            dst,
            flate2::Compression::new(l),
        ))))
    }
}

// ---------------------------------------------------------------- bzip2

pub struct Bz2;

struct BzWriter<'a>(bzip2::write::BzEncoder<Box<dyn Write + 'a>>);

impl Write for BzWriter<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.0.write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl LayerWriter for BzWriter<'_> {
    fn finish(self: Box<Self>) -> io::Result<()> {
        let mut inner = self.0.finish()?;
        inner.flush()
    }
}

impl Layer for Bz2 {
    fn compression(&self) -> Compression {
        Compression::Bz2
    }
    fn levels(&self) -> (u32, u32, u32) {
        (1, 9, 9)
    }
    fn reader<'a>(&self, src: Box<dyn Read + 'a>) -> Result<Box<dyn Read + 'a>> {
        Ok(Box::new(bzip2::read::MultiBzDecoder::new(src)))
    }
    fn writer<'a>(
        &self,
        dst: Box<dyn Write + 'a>,
        level: Option<u32>,
        _threads: usize,
    ) -> Result<Box<dyn LayerWriter + 'a>> {
        let l = level_in(self.levels(), level, "bzip2")?;
        Ok(Box::new(BzWriter(bzip2::write::BzEncoder::new(
            dst,
            bzip2::Compression::new(l),
        ))))
    }
}

// ---------------------------------------------------------------- xz

pub struct Xz;

/// Memoria máxima, en KiB, que se admite para descomprimir (el diccionario de un .xz hostil
/// puede pedir gigabytes).
const XZ_MEM_LIMIT_KB: u32 = 1 << 20;

enum XzInner<'a> {
    One(lzma_rust2::XzWriter<Box<dyn Write + 'a>>),
    Many(lzma_rust2::XzWriterMt<Box<dyn Write + 'a>>),
}

struct XzOut<'a>(XzInner<'a>);

impl Write for XzOut<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        match &mut self.0 {
            XzInner::One(w) => w.write(b),
            XzInner::Many(w) => w.write(b),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match &mut self.0 {
            XzInner::One(w) => w.flush(),
            XzInner::Many(w) => w.flush(),
        }
    }
}

impl LayerWriter for XzOut<'_> {
    fn finish(self: Box<Self>) -> io::Result<()> {
        let mut inner = match self.0 {
            XzInner::One(w) => w.finish()?,
            XzInner::Many(w) => w.finish()?,
        };
        inner.flush()
    }
}

impl Layer for Xz {
    fn compression(&self) -> Compression {
        Compression::Xz
    }
    fn levels(&self) -> (u32, u32, u32) {
        (0, 9, 6)
    }
    fn reader<'a>(&self, src: Box<dyn Read + 'a>) -> Result<Box<dyn Read + 'a>> {
        Ok(Box::new(lzma_rust2::XzReader::new_mem_limit(
            src,
            true,
            XZ_MEM_LIMIT_KB,
        )))
    }
    fn writer<'a>(
        &self,
        dst: Box<dyn Write + 'a>,
        level: Option<u32>,
        threads: usize,
    ) -> Result<Box<dyn LayerWriter + 'a>> {
        let l = level_in(self.levels(), level, "xz")?;
        let mut opts = lzma_rust2::XzOptions::with_preset(l);
        let inner = if threads > 1 {
            // Bloques independientes: varios hilos a cambio de algo de razón de compresión.
            let block = u64::from(opts.lzma_options.dict_size).max(1 << 20) * 4;
            opts.set_block_size(std::num::NonZeroU64::new(block));
            XzInner::Many(
                lzma_rust2::XzWriterMt::new(dst, opts, threads.min(256) as u32)
                    .map_err(|e| bad("xz", e))?,
            )
        } else {
            XzInner::One(lzma_rust2::XzWriter::new(dst, opts).map_err(|e| bad("xz", e))?)
        };
        Ok(Box::new(XzOut(inner)))
    }
}

// ---------------------------------------------------------------- zstd

pub struct Zst;

/// Cada trozo de esta cantidad de bytes se escribe como un marco zstd independiente. Los marcos
/// concatenados son un flujo zstd válido que cualquier lector entiende, y acotan la memoria.
const ZST_CHUNK: usize = 4 << 20;

struct ZstWriter<'a> {
    dst: Box<dyn Write + 'a>,
    buf: Vec<u8>,
}

impl ZstWriter<'_> {
    fn flush_chunk(&mut self) -> io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        // `ruzstd` entra en pánico si falla la salida: se comprime a memoria y se escribe aparte.
        let frame = ruzstd::encoding::compress_to_vec(
            &self.buf[..],
            ruzstd::encoding::CompressionLevel::Fastest,
        );
        self.buf.clear();
        self.dst.write_all(&frame)
    }
}

impl Write for ZstWriter<'_> {
    fn write(&mut self, mut b: &[u8]) -> io::Result<usize> {
        let total = b.len();
        while !b.is_empty() {
            let room = ZST_CHUNK - self.buf.len();
            let n = room.min(b.len());
            self.buf.extend_from_slice(&b[..n]);
            b = &b[n..];
            if self.buf.len() == ZST_CHUNK {
                self.flush_chunk()?;
            }
        }
        Ok(total)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.dst.flush()
    }
}

impl LayerWriter for ZstWriter<'_> {
    fn finish(mut self: Box<Self>) -> io::Result<()> {
        if self.buf.is_empty() {
            // Un flujo vacío sigue necesitando un marco para ser un .zst válido.
            let frame = ruzstd::encoding::compress_to_vec(
                &[][..],
                ruzstd::encoding::CompressionLevel::Fastest,
            );
            self.dst.write_all(&frame)?;
        } else {
            self.flush_chunk()?;
        }
        self.dst.flush()
    }
}

/// Lector de zstd con varios marcos seguidos y marcos «saltables» (que `ruzstd` no une solo).
struct ZstReader<'a> {
    src: io::BufReader<Box<dyn Read + 'a>>,
    dec: ruzstd::decoding::FrameDecoder,
    in_frame: bool,
}

impl Read for ZstReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        use ruzstd::decoding::{
            errors::{FrameDecoderError, ReadFrameHeaderError},
            BlockDecodingStrategy,
        };
        use std::io::BufRead;
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if !self.in_frame {
                if self.src.fill_buf()?.is_empty() {
                    return Ok(0);
                }
                match self.dec.init(&mut self.src) {
                    Ok(()) => self.in_frame = true,
                    Err(FrameDecoderError::ReadFrameHeaderError(
                        ReadFrameHeaderError::SkipFrame { length, .. },
                    )) => {
                        let skipped = io::copy(
                            &mut (&mut self.src).take(u64::from(length)),
                            &mut io::sink(),
                        )?;
                        if skipped != u64::from(length) {
                            return Err(io::ErrorKind::UnexpectedEof.into());
                        }
                        continue;
                    }
                    Err(e) => return Err(io::Error::new(io::ErrorKind::InvalidData, e)),
                }
            }
            if self.dec.is_finished() && self.dec.can_collect() == 0 {
                self.in_frame = false;
                continue;
            }
            while self.dec.can_collect() == 0 && !self.dec.is_finished() {
                self.dec
                    .decode_blocks(&mut self.src, BlockDecodingStrategy::UptoBlocks(1))
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            }
            let n = Read::read(&mut self.dec, buf)?;
            if n > 0 {
                return Ok(n);
            }
        }
    }
}

impl Layer for Zst {
    fn compression(&self) -> Compression {
        Compression::Zst
    }
    /// `ruzstd` solo implementa el nivel rápido (equivalente al 1 de zstd).
    fn levels(&self) -> (u32, u32, u32) {
        (1, 1, 1)
    }
    fn reader<'a>(&self, src: Box<dyn Read + 'a>) -> Result<Box<dyn Read + 'a>> {
        Ok(Box::new(ZstReader {
            src: io::BufReader::with_capacity(64 * 1024, src),
            dec: ruzstd::decoding::FrameDecoder::new(),
            in_frame: false,
        }))
    }
    fn writer<'a>(
        &self,
        dst: Box<dyn Write + 'a>,
        level: Option<u32>,
        _threads: usize,
    ) -> Result<Box<dyn LayerWriter + 'a>> {
        level_in(
            self.levels(),
            level,
            "zstd (solo el nivel 1 está disponible)",
        )?;
        Ok(Box::new(ZstWriter {
            dst,
            buf: Vec::with_capacity(ZST_CHUNK),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Vec<Box<dyn Layer>> {
        vec![Box::new(Gz), Box::new(Bz2), Box::new(Xz), Box::new(Zst)]
    }

    fn compress(l: &dyn Layer, data: &[u8], level: Option<u32>, threads: usize) -> Vec<u8> {
        let out = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        struct Sink(std::rc::Rc<std::cell::RefCell<Vec<u8>>>);
        impl Write for Sink {
            fn write(&mut self, b: &[u8]) -> io::Result<usize> {
                self.0.borrow_mut().extend_from_slice(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut w = l
            .writer(Box::new(Sink(out.clone())), level, threads)
            .unwrap();
        // Escrituras de tamaño irregular, como hace un escritor real.
        for chunk in data.chunks(7919) {
            w.write_all(chunk).unwrap();
        }
        w.finish().unwrap();
        let v = out.borrow().clone();
        v
    }

    fn decompress(l: &dyn Layer, data: &[u8]) -> io::Result<Vec<u8>> {
        let mut r = l.reader(Box::new(data)).unwrap();
        let mut v = Vec::new();
        r.read_to_end(&mut v)?;
        Ok(v)
    }

    /// Datos con partes repetitivas y partes que no se comprimen, de varios megas.
    fn sample(n: usize) -> Vec<u8> {
        let mut x: u32 = 0x1234_5678;
        (0..n)
            .map(|i| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                if (i / 50_000) % 2 == 0 {
                    (i % 251) as u8
                } else {
                    x as u8
                }
            })
            .collect()
    }

    #[test]
    fn ida_y_vuelta_de_cada_capa() {
        let data = sample(300_000);
        for l in all() {
            let z = compress(l.as_ref(), &data, None, 1);
            assert_eq!(
                decompress(l.as_ref(), &z).unwrap(),
                data,
                "{}",
                l.compression()
            );
            assert_eq!(
                Compression::sniff(&z),
                Some(l.compression()),
                "la firma se reconoce"
            );
            // Vacío y de un byte.
            for tiny in [&b""[..], &b"x"[..]] {
                let z = compress(l.as_ref(), tiny, None, 1);
                assert_eq!(
                    decompress(l.as_ref(), &z).unwrap(),
                    tiny,
                    "{}",
                    l.compression()
                );
            }
        }
    }

    #[test]
    fn zstd_con_varios_marcos_y_mas_de_un_trozo() {
        let data = sample(ZST_CHUNK * 2 + 12_345);
        let z = compress(&Zst, &data, None, 1);
        assert_eq!(decompress(&Zst, &z).unwrap(), data);
        // Marco saltable en medio: se ignora.
        let mut with_skip = compress(&Zst, b"uno", None, 1);
        with_skip.extend_from_slice(&[0x50, 0x2A, 0x4D, 0x18, 3, 0, 0, 0, 9, 9, 9]);
        with_skip.extend_from_slice(&compress(&Zst, b"dos", None, 1));
        assert_eq!(decompress(&Zst, &with_skip).unwrap(), b"unodos");
    }

    #[test]
    fn flujos_concatenados_se_leen_como_uno() {
        for l in all() {
            let mut z = compress(l.as_ref(), b"AAAA\n", None, 1);
            z.extend(compress(l.as_ref(), b"BBBB\n", None, 1));
            assert_eq!(
                decompress(l.as_ref(), &z).unwrap(),
                b"AAAA\nBBBB\n",
                "{}",
                l.compression()
            );
        }
    }

    #[test]
    fn niveles_validos_y_errores_claros() {
        let data = sample(100_000);
        let big = |l: &dyn Layer, lv| compress(l, &data, Some(lv), 1).len();
        assert!(big(&Gz, 9) <= big(&Gz, 1));
        assert!(big(&Xz, 9) <= big(&Xz, 0));
        for (l, bad) in [(&Gz as &dyn Layer, 10), (&Bz2, 0), (&Xz, 10), (&Zst, 3)] {
            let e = l.writer(Box::new(Vec::new()), Some(bad), 1).err().unwrap();
            assert!(e.to_string().contains("nivel"), "{e}");
        }
    }

    #[test]
    fn xz_en_paralelo_es_un_xz_valido() {
        let data = sample(3_000_000);
        let z = compress(&Xz, &data, Some(1), 3);
        assert_eq!(decompress(&Xz, &z).unwrap(), data);
    }

    #[test]
    fn datos_corruptos_o_truncados_dan_error_sin_panico() {
        let data = sample(50_000);
        for l in all() {
            let z = compress(l.as_ref(), &data, None, 1);
            let cut = &z[..z.len() / 2];
            assert!(
                decompress(l.as_ref(), cut).is_err(),
                "{} truncado",
                l.compression()
            );
            let mut bad = z.clone();
            let mid = bad.len() / 2;
            bad[mid] ^= 0xFF;
            // Puede detectarse como error o dar datos distintos, pero nunca entrar en pánico.
            if let Ok(out) = decompress(l.as_ref(), &bad) {
                assert_ne!(out, data, "{}", l.compression());
            }
        }
    }
}
