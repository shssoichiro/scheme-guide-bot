#[cfg(test)]
mod tests;

use crate::league::{ImageFormat, SubmissionImage};
use serenity::all::Attachment;
use std::{io::Cursor, time::Duration};

const MAX_ENCODED: usize = 10_485_760;
const MAX_DECODED: usize = 64 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum MediaError {
    Invalid,
    Unavailable,
}

pub(super) struct DownloadTarget {
    url: reqwest::Url,
    size: usize,
}

pub(super) fn validate_attachment(attachment: &Attachment) -> Result<DownloadTarget, MediaError> {
    let size = attachment.size as usize;
    if !(1..=MAX_ENCODED).contains(&size) {
        return Err(MediaError::Invalid);
    }
    // URL normalization removes an empty userinfo, so check the original authority too.
    let authority = attachment
        .url
        .split_once("://")
        .map(|(_, rest)| rest.split(['/', '?', '#']).next().unwrap_or(""));
    if authority.is_none_or(|part| part.contains('@')) {
        return Err(MediaError::Invalid);
    }
    let url = reqwest::Url::parse(&attachment.url).map_err(|_| MediaError::Invalid)?;
    if url.scheme() != "https"
        || url.host_str() != Some("cdn.discordapp.com")
        || url.port_or_known_default() != Some(443)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(MediaError::Invalid);
    }
    Ok(DownloadTarget { url, size })
}

pub(super) fn cdn_client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(15))
}

async fn read_download(
    mut response: reqwest::Response,
    expected_size: usize,
) -> Result<Vec<u8>, MediaError> {
    if response.status() != reqwest::StatusCode::OK {
        return Err(MediaError::Unavailable);
    }
    if response
        .content_length()
        .is_some_and(|size| size != expected_size as u64)
        || response
            .headers()
            .get_all(reqwest::header::CONTENT_ENCODING)
            .iter()
            .any(|encoding| !encoding.as_bytes().eq_ignore_ascii_case(b"identity"))
        || !(1..=MAX_ENCODED).contains(&expected_size)
    {
        return Err(MediaError::Invalid);
    }
    let mut bytes = Vec::with_capacity(expected_size);
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| MediaError::Unavailable)?
    {
        if chunk.len() > expected_size - bytes.len() {
            return Err(MediaError::Invalid);
        }
        bytes.extend_from_slice(&chunk);
    }
    if bytes.len() != expected_size {
        return Err(MediaError::Invalid);
    }
    Ok(bytes)
}

fn dimensions_within_limit(width: usize, height: usize) -> bool {
    width > 0
        && height > 0
        && width <= 8192
        && height <= 8192
        && width
            .checked_mul(height)
            .is_some_and(|pixels| pixels <= 16_777_216)
}

fn valid_jpeg_container(bytes: &[u8]) -> bool {
    let mut pos = 2;
    let mut scanning = false;
    let mut scans = 0;
    let mut sequential = None;
    let mut frame_components = [false; 256];
    let mut scanned_components = [false; 256];
    while pos < bytes.len() {
        if scanning {
            while pos < bytes.len() && bytes[pos] != 0xff {
                pos += 1;
            }
        }
        if bytes.get(pos) != Some(&0xff) {
            return false;
        }
        while bytes.get(pos) == Some(&0xff) {
            pos += 1;
        }
        let Some(&marker) = bytes.get(pos) else {
            return false;
        };
        pos += 1;
        if scanning && (marker == 0 || (0xd0..=0xd7).contains(&marker)) {
            continue;
        }
        if marker == 0xd9 {
            return scans > 0
                && pos == bytes.len()
                && (sequential == Some(false) || scanned_components == frame_components);
        }
        if marker == 0x01 {
            continue;
        }
        if marker == 0 || marker == 0xd8 || (0xd0..=0xd7).contains(&marker) {
            return false;
        }
        let Some(length) = bytes.get(pos..pos + 2) else {
            return false;
        };
        let length = u16::from_be_bytes([length[0], length[1]]) as usize;
        if length < 2 || length > bytes.len() - pos {
            return false;
        }
        if matches!(marker, 0xc0..=0xc2) {
            if sequential.is_some() || length < 8 {
                return false;
            }
            let count = bytes[pos + 7] as usize;
            if !(1..=4).contains(&count) || length != 8 + 3 * count {
                return false;
            }
            for i in 0..count {
                let id = bytes[pos + 8 + 3 * i] as usize;
                if frame_components[id] {
                    return false;
                }
                frame_components[id] = true;
            }
            sequential = Some(marker != 0xc2);
        }
        if marker == 0xda {
            let Some(is_sequential) = sequential else {
                return false;
            };
            if length < 6 {
                return false;
            }
            let count = bytes[pos + 2] as usize;
            if !(1..=4).contains(&count) || length != 6 + 2 * count {
                return false;
            }
            let mut scan_components = [false; 256];
            for i in 0..count {
                let id = bytes[pos + 3 + 2 * i] as usize;
                // Sequential scans partition the frame; progressive scans revisit components.
                if !frame_components[id]
                    || scan_components[id]
                    || (is_sequential && scanned_components[id])
                {
                    return false;
                }
                scan_components[id] = true;
                scanned_components[id] = true;
            }
        }
        pos += length;
        scanning = marker == 0xda;
        if scanning {
            scans += 1;
            if scans > 64 {
                return false;
            }
        }
    }
    false
}

fn valid_png_zlib(bytes: &[u8]) -> bool {
    use flate2::{Decompress, FlushDecompress, Status};

    // Interlaced and packed rows have filter bytes and padding beyond decoded pixels.
    const MAX_RAW: u64 = (MAX_DECODED + 16 * 8192) as u64;
    let mut decoder = Decompress::new(true);
    let mut scratch = [0u8; 8192];
    let mut pos = 8;
    let mut finished = false;
    while let Some(header) = bytes.get(pos..pos + 8) {
        let length = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
        let Some(end) = pos.checked_add(8).and_then(|n| n.checked_add(length)) else {
            return false;
        };
        let Some(data) = bytes.get(pos + 8..end) else {
            return false;
        };
        if bytes.get(end..end.saturating_add(4)).is_none() {
            return false;
        }
        if &header[4..] == b"IDAT" {
            let mut input = data;
            while !input.is_empty() {
                if finished {
                    return false;
                }
                let before_in = decoder.total_in();
                let before_out = decoder.total_out();
                let Ok(status) = decoder.decompress(input, &mut scratch, FlushDecompress::None)
                else {
                    return false;
                };
                let consumed = (decoder.total_in() - before_in) as usize;
                let produced = decoder.total_out() - before_out;
                input = &input[consumed..];
                if decoder.total_out() > MAX_RAW || (consumed == 0 && produced == 0) {
                    return false;
                }
                if status == Status::StreamEnd {
                    finished = true;
                }
            }
        }
        pos = end + 4;
        if &header[4..] == b"IEND" {
            if pos != bytes.len() {
                return false;
            }
            // The inflater can consume the last input while retaining decoded output.
            while !finished {
                let before_out = decoder.total_out();
                let Ok(status) = decoder.decompress(&[], &mut scratch, FlushDecompress::None)
                else {
                    return false;
                };
                if decoder.total_out() > MAX_RAW {
                    return false;
                }
                finished = status == Status::StreamEnd;
                if !finished && decoder.total_out() == before_out {
                    return false;
                }
            }
            return true;
        }
    }
    false
}

fn validate_image(bytes: &[u8]) -> Result<ImageFormat, MediaError> {
    if bytes.is_empty() || bytes.len() > MAX_ENCODED {
        return Err(MediaError::Invalid);
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        let mut options = png::DecodeOptions::default();
        options.set_ignore_adler32(false);
        options.set_skip_ancillary_crc_failures(false);
        let mut decoder = png::Decoder::new_with_options(Cursor::new(bytes), options);
        decoder.set_limits(png::Limits { bytes: MAX_DECODED });
        decoder.set_ignore_text_chunk(true);
        decoder.set_ignore_iccp_chunk(true);
        let header = decoder
            .read_header_info()
            .map_err(|_| MediaError::Invalid)?;
        if !dimensions_within_limit(header.width as usize, header.height as usize) {
            return Err(MediaError::Invalid);
        }
        let mut reader = decoder.read_info().map_err(|_| MediaError::Invalid)?;
        if reader.info().animation_control.is_some() {
            return Err(MediaError::Invalid);
        }
        let size = reader
            .output_buffer_size()
            .filter(|&size| size <= MAX_DECODED)
            .ok_or(MediaError::Invalid)?;
        let mut output = vec![0; size];
        reader
            .next_frame(&mut output)
            .map_err(|_| MediaError::Invalid)?;
        reader.finish().map_err(|_| MediaError::Invalid)?;
        // png may finish after the pixels without consuming the zlib trailer.
        if !valid_png_zlib(bytes) {
            return Err(MediaError::Invalid);
        }
        Ok(ImageFormat::Png)
    } else if bytes.starts_with(b"\xff\xd8") && bytes.ends_with(b"\xff\xd9") {
        // zune's scan budget only covers progressive images and decoding may stop at the first EOI.
        if !valid_jpeg_container(bytes) {
            return Err(MediaError::Invalid);
        }
        use zune_jpeg::{
            JpegDecoder,
            zune_core::{bytestream::ZCursor, options::DecoderOptions},
        };
        let options = DecoderOptions::default()
            .set_strict_mode(true)
            .set_max_width(8192)
            .set_max_height(8192)
            .jpeg_set_max_scans(64);
        let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
        decoder.decode_headers().map_err(|_| MediaError::Invalid)?;
        let info = decoder.info().ok_or(MediaError::Invalid)?;
        if !dimensions_within_limit(info.width as usize, info.height as usize)
            || !(1..=4).contains(&info.components)
        {
            return Err(MediaError::Invalid);
        }
        let size = decoder
            .output_buffer_size()
            .filter(|&size| size <= MAX_DECODED)
            .ok_or(MediaError::Invalid)?;
        decoder
            .decode_into(&mut vec![0; size])
            .map_err(|_| MediaError::Invalid)?;
        Ok(ImageFormat::Jpeg)
    } else {
        Err(MediaError::Invalid)
    }
}

pub(super) async fn load_image(
    client: &reqwest::Client,
    target: DownloadTarget,
) -> Result<SubmissionImage, MediaError> {
    let response = client
        .get(target.url)
        .header(reqwest::header::ACCEPT_ENCODING, "identity")
        .send()
        .await
        .map_err(|_| MediaError::Unavailable)?;
    let bytes = read_download(response, target.size).await?;
    tokio::task::spawn_blocking(move || {
        let format = validate_image(&bytes)?;
        Ok(SubmissionImage { format, bytes })
    })
    .await
    .map_err(|_| MediaError::Unavailable)?
}
