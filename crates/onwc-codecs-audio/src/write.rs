//! Escritores WAV, AIFF y FLAC.
use crate::{Decoded, Info};
use flacenc::error::Verify;
use onwc_core::{Error, Result};
use std::io::Write;

fn too_big() -> Error {
    Error::Invalid("el audio es demasiado largo para este formato (más de 4 GiB)".into())
}

/// Entrega a `out` exactamente `total` fotogramas: recorta lo que sobre y rellena con silencio lo que falte.
fn stream(d: Decoded, info: Info, total: u64, big_endian: bool, out: &mut dyn Write) -> Result<()> {
    let bytes = (info.bits / 8) as usize;
    let mut remaining = total * u64::from(info.channels);
    let mut buf: Vec<u8> = Vec::with_capacity(64 * 1024);
    let enc = |v: i32, buf: &mut Vec<u8>| {
        let b = v.to_le_bytes();
        if big_endian {
            for i in (0..bytes).rev() {
                buf.push(b[i]);
            }
        } else {
            buf.extend_from_slice(&b[..bytes]);
        }
    };
    d.for_each(info.bits, |chunk| {
        buf.clear();
        let take = (chunk.len() as u64).min(remaining) as usize;
        for &v in &chunk[..take] {
            enc(v, &mut buf);
        }
        remaining -= take as u64;
        out.write_all(&buf)?;
        Ok(())
    })?;
    // Menos muestras de las declaradas: silencio hasta completar.
    let zeros = vec![0u8; 4096];
    let mut pad = remaining * bytes as u64;
    while pad > 0 {
        let n = pad.min(zeros.len() as u64) as usize;
        out.write_all(&zeros[..n])?;
        pad -= n as u64;
    }
    Ok(())
}

pub fn wav(d: Decoded, info: Info, out: &mut dyn Write) -> Result<()> {
    let frames = info.declared_frames.unwrap_or(0);
    let bps = u64::from(info.bits / 8);
    let block = u64::from(info.channels) * bps;
    let data_len = frames * block;
    let extensible = info.channels > 2 || info.bits > 16;
    let fmt_len: u64 = if extensible { 40 } else { 16 };
    let riff_len = 4 + (8 + fmt_len) + (8 + data_len) + (data_len & 1);
    if riff_len > u64::from(u32::MAX) {
        return Err(too_big());
    }
    out.write_all(b"RIFF")?;
    out.write_all(&(riff_len as u32).to_le_bytes())?;
    out.write_all(b"WAVEfmt ")?;
    out.write_all(&(fmt_len as u32).to_le_bytes())?;
    out.write_all(&(if extensible { 0xFFFEu16 } else { 1 }).to_le_bytes())?;
    out.write_all(&info.channels.to_le_bytes())?;
    out.write_all(&info.rate.to_le_bytes())?;
    out.write_all(
        &(u64::from(info.rate) * block)
            .min(u64::from(u32::MAX))
            .to_le_bytes()[..4],
    )?;
    out.write_all(&(block as u16).to_le_bytes())?;
    out.write_all(&(info.bits as u16).to_le_bytes())?;
    if extensible {
        let mask: u32 = if info.channels <= 18 {
            ((1u64 << info.channels) - 1) as u32
        } else {
            0
        };
        out.write_all(&22u16.to_le_bytes())?;
        out.write_all(&(info.bits as u16).to_le_bytes())?;
        out.write_all(&mask.to_le_bytes())?;
        // GUID de PCM: 00000001-0000-0010-8000-00AA00389B71
        out.write_all(&[
            1, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71,
        ])?;
    }
    out.write_all(b"data")?;
    out.write_all(&(data_len as u32).to_le_bytes())?;
    stream(d, info, frames, false, out)?;
    if data_len & 1 == 1 {
        out.write_all(&[0])?;
    }
    Ok(())
}

/// Número entero → coma flotante IEEE de 80 bits (como exige AIFF para la frecuencia).
fn extended80(v: u32) -> [u8; 10] {
    if v == 0 {
        return [0; 10];
    }
    let e = 31 - v.leading_zeros();
    let mant = u64::from(v) << (63 - e);
    let exp = (16383 + e) as u16;
    let mut b = [0u8; 10];
    b[..2].copy_from_slice(&exp.to_be_bytes());
    b[2..].copy_from_slice(&mant.to_be_bytes());
    b
}

pub fn aiff(d: Decoded, info: Info, out: &mut dyn Write) -> Result<()> {
    let frames = info.declared_frames.unwrap_or(0);
    let block = u64::from(info.channels) * u64::from(info.bits / 8);
    let data_len = frames * block;
    let pad = data_len & 1;
    let form_len = 4 + (8 + 18) + (8 + 8 + data_len) + pad;
    if form_len > u64::from(u32::MAX) || frames > u64::from(u32::MAX) {
        return Err(too_big());
    }
    out.write_all(b"FORM")?;
    out.write_all(&(form_len as u32).to_be_bytes())?;
    out.write_all(b"AIFFCOMM")?;
    out.write_all(&18u32.to_be_bytes())?;
    out.write_all(&info.channels.to_be_bytes())?;
    out.write_all(&(frames as u32).to_be_bytes())?;
    out.write_all(&(info.bits as u16).to_be_bytes())?;
    out.write_all(&extended80(info.rate))?;
    out.write_all(b"SSND")?;
    out.write_all(&((8 + data_len) as u32).to_be_bytes())?;
    out.write_all(&[0; 8])?;
    stream(d, info, frames, true, out)?;
    if pad == 1 {
        out.write_all(&[0])?;
    }
    Ok(())
}

/// FLAC en streaming: los bloques se codifican (en paralelo, por lotes) y se guardan ya como bytes;
/// la cabecera, que necesita el MD5 y los tamaños finales, se escribe al final delante de ellos.
/// La memoria queda en torno al tamaño del FLAC resultante, no al del audio sin comprimir.
pub fn flac(d: Decoded, info: Info, out: &mut dyn Write) -> Result<()> {
    use flacenc::{
        bitsink::ByteSink,
        component::{BitRepr, Stream},
        encode_fixed_size_frame,
        source::{Context, Fill, FrameBuf},
    };
    let err = |e: &dyn std::fmt::Debug| Error::Invalid(format!("FLAC: {e:?}"));
    let cfg = flacenc::config::Encoder::default()
        .into_verified()
        .map_err(|e| err(&e))?;
    let bs = cfg.block_size;
    let ch = info.channels as usize;
    let mut stream =
        Stream::new(info.rate as usize, ch, info.bits as usize).map_err(|e| err(&e))?;
    stream
        .stream_info_mut()
        .set_block_sizes(bs, bs)
        .map_err(|e| err(&e))?;
    let mut ctx = Context::new(info.bits as usize, ch);
    let workers = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .clamp(1, 4);
    let mut encoded: Vec<u8> = Vec::new();
    let mut pending: Vec<i32> = Vec::new();
    let mut batch: Vec<Vec<i32>> = Vec::new();
    let mut next_frame = 0usize;
    let mut total_samples = 0usize;

    // Codifica el lote actual en paralelo y agrega sus bytes en orden.
    let mut flush = |batch: &mut Vec<Vec<i32>>,
                     stream: &mut Stream,
                     next_frame: &mut usize|
     -> Result<()> {
        if batch.is_empty() {
            return Ok(());
        }
        let first = *next_frame;
        let si = stream.stream_info().clone();
        let results: Vec<Result<(flacenc::component::Frame, Vec<u8>)>> = std::thread::scope(|sc| {
            let handles: Vec<_> = batch
                .chunks(batch.len().div_ceil(workers))
                .enumerate()
                .map(|(ci, chunk)| {
                    let per = batch.len().div_ceil(workers);
                    let (cfg, si) = (&cfg, &si);
                    sc.spawn(move || {
                        let mut fb = FrameBuf::with_size(ch, bs)
                            .map_err(|e| Error::Invalid(format!("FLAC: {e:?}")))?;
                        let mut res = Vec::new();
                        for (k, block) in chunk.iter().enumerate() {
                            fb.fill_interleaved(block)
                                .map_err(|e| Error::Invalid(format!("FLAC: {e:?}")))?;
                            let frame = encode_fixed_size_frame(cfg, &fb, first + ci * per + k, si)
                                .map_err(|e| Error::Invalid(format!("FLAC: {e:?}")))?;
                            let mut sink = ByteSink::new();
                            frame
                                .write(&mut sink)
                                .map_err(|e| Error::Invalid(format!("FLAC: {e:?}")))?;
                            res.push(Ok((frame, sink.into_inner())));
                        }
                        Ok::<_, Error>(res)
                    })
                })
                .collect();
            let mut all = Vec::new();
            for h in handles {
                match h.join() {
                    Ok(Ok(v)) => all.extend(v),
                    Ok(Err(e)) => all.push(Err(e)),
                    Err(_) => all.push(Err(Error::Invalid(
                        "FLAC: fallo interno al codificar".into(),
                    ))),
                }
            }
            all
        });
        for r in results {
            let (frame, bytes) = r?;
            stream.stream_info_mut().update_frame_info(&frame);
            encoded.extend_from_slice(&bytes);
        }
        *next_frame += batch.len();
        batch.clear();
        Ok(())
    };

    d.for_each(info.bits, |chunk| {
        ctx.fill_interleaved(chunk).map_err(|e| err(&e))?;
        total_samples += chunk.len() / ch;
        pending.extend_from_slice(chunk);
        while pending.len() >= bs * ch {
            let rest = pending.split_off(bs * ch);
            batch.push(std::mem::replace(&mut pending, rest));
            if batch.len() >= workers * 4 {
                flush(&mut batch, &mut stream, &mut next_frame)?;
            }
        }
        Ok(())
    })?;
    if !pending.is_empty() {
        batch.push(std::mem::take(&mut pending));
    }
    flush(&mut batch, &mut stream, &mut next_frame)?;
    if total_samples == 0 {
        return Err(Error::Invalid("el audio no tiene muestras".into()));
    }
    // `update_frame_info` rebaja el mínimo con el último bloque (más corto); la especificación lo excluye.
    stream
        .stream_info_mut()
        .set_block_sizes(bs, bs)
        .map_err(|e| err(&e))?;
    stream.stream_info_mut().set_md5_digest(&ctx.md5_digest());
    stream.stream_info_mut().set_total_samples(total_samples);
    let mut head = ByteSink::new();
    stream.write(&mut head).map_err(|e| err(&e))?;
    out.write_all(head.as_slice())?;
    out.write_all(&encoded)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frecuencia_extendida() {
        // 44100 Hz según la especificación: 400E AC44 0000 0000 0000
        assert_eq!(
            extended80(44100),
            [0x40, 0x0E, 0xAC, 0x44, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(
            extended80(48000),
            [0x40, 0x0E, 0xBB, 0x80, 0, 0, 0, 0, 0, 0]
        );
    }
}
