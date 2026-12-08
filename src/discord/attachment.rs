#[cfg(test)]
mod tests;

use crate::league::{
    SubmissionImage,
    review::{StoredImage, StoredImageFormat},
};
use image::{
    ColorType, DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, metadata::Orientation,
};
use oxipng::{BitDepth, ColorType as PngColor, Options, RawImage};
use serenity::all::{Attachment, CreateAttachment};
use std::{io::Cursor, time::Duration};

const MAX_ENCODED: usize = 10_485_760;
const MAX_DECODED: u64 = 64 * 1024 * 1024;
const MAX_AXIS: u32 = 8192;
const MAX_PIXELS: u64 = 16_777_216;

pub(super) fn scheme_card_attachment(image: StoredImage) -> CreateAttachment {
    let name = match image.format {
        StoredImageFormat::Png => "scheme-card.png",
        StoredImageFormat::Jpeg => "scheme-card.jpg",
    };
    CreateAttachment::bytes(image.bytes, name)
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum MediaError {
    Invalid,
    Unavailable,
    OutputTooLarge,
    ProcessingFailed,
}

pub(super) struct DownloadTarget {
    url: reqwest::Url,
    size: usize,
    format_hint: Option<ImageFormat>,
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
    Ok(DownloadTarget {
        url,
        size,
        format_hint: ImageFormat::from_path(&attachment.filename).ok(),
    })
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

fn within_decode_budget(width: u32, height: u32, bytes: u64) -> bool {
    (1..=MAX_AXIS).contains(&width)
        && (1..=MAX_AXIS).contains(&height)
        && u64::from(width) * u64::from(height) <= MAX_PIXELS
        && bytes <= MAX_DECODED
}

pub(super) fn normalize_image(
    bytes: &[u8],
    format_hint: Option<ImageFormat>,
) -> Result<SubmissionImage, MediaError> {
    if !(1..=MAX_ENCODED).contains(&bytes.len()) {
        return Err(MediaError::Invalid);
    }
    // Signatures take priority; some formats (such as TGA) need a filename hint.
    let format = image::guess_format(bytes)
        .ok()
        .or(format_hint)
        .ok_or(MediaError::Invalid)?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_AXIS);
    limits.max_image_height = Some(MAX_AXIS);
    limits.max_alloc = Some(MAX_DECODED);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder().map_err(|_| MediaError::Invalid)?;
    let (width, height) = decoder.dimensions();
    let decoded_bytes = decoder.total_bytes();
    if !within_decode_budget(width, height, decoded_bytes) {
        return Err(MediaError::Invalid);
    }
    // The decoded output shares the allocation budget with codec scratch space.
    limits
        .reserve(decoded_bytes)
        .map_err(|_| MediaError::Invalid)?;
    decoder
        .set_limits(limits)
        .map_err(|_| MediaError::Invalid)?;
    if format == ImageFormat::Tiff && decoder.color_type().has_alpha() {
        check_tiff_alpha(bytes)?;
    }
    let orientation = if format == ImageFormat::WebP && bytes.get(12..16) == Some(b"VP8X") {
        extended_webp_orientation(bytes)?
    } else {
        decoder.orientation().map_err(|_| MediaError::Invalid)?
    };
    let mut pixels = DynamicImage::from_decoder(decoder).map_err(|_| MediaError::Invalid)?;
    pixels.apply_orientation(orientation);
    png_for_storage(encode_optimized_png(pixels)?)
}

fn extended_webp_orientation(bytes: &[u8]) -> Result<Orientation, MediaError> {
    let mut decoder =
        image_webp::WebPDecoder::new(Cursor::new(bytes)).map_err(|_| MediaError::Invalid)?;
    // SECURITY: Extended lossy frames can allocate against an unchecked inner size.
    if decoder.is_lossy() {
        return Err(MediaError::Invalid);
    }
    decoder.set_memory_limit(bytes.len());
    let exif = decoder.exif_metadata().map_err(|_| MediaError::Invalid)?;
    Ok(exif
        .as_deref()
        .and_then(Orientation::from_exif_chunk)
        .unwrap_or(Orientation::NoTransforms))
}

fn check_tiff_alpha(bytes: &[u8]) -> Result<(), MediaError> {
    use tiff::tags::{ExtraSamples, Tag};

    let mut decoder =
        tiff::decoder::Decoder::new(Cursor::new(bytes)).map_err(|_| MediaError::Invalid)?;
    let alpha = decoder
        .find_tag_unsigned_vec::<u16>(Tag::ExtraSamples)
        .map_err(|_| MediaError::Invalid)?;
    // image exposes associated samples unchanged; PNG would render them as straight alpha.
    if alpha.as_deref().and_then(|tags| tags.first())
        == Some(&ExtraSamples::AssociatedAlpha.to_u16())
    {
        return Err(MediaError::Invalid);
    }
    Ok(())
}

fn encode_optimized_png(pixels: DynamicImage) -> Result<Vec<u8>, MediaError> {
    let pixels = match pixels {
        DynamicImage::ImageRgb32F(_) => DynamicImage::ImageRgb16(pixels.into_rgb16()),
        DynamicImage::ImageRgba32F(_) => DynamicImage::ImageRgba16(pixels.into_rgba16()),
        _ => pixels,
    };
    let color_type = pixels.color();
    let color = match color_type {
        ColorType::L8 | ColorType::L16 => PngColor::Grayscale {
            transparent_shade: None,
        },
        ColorType::La8 | ColorType::La16 => PngColor::GrayscaleAlpha,
        ColorType::Rgb8 | ColorType::Rgb16 => PngColor::RGB {
            transparent_color: None,
        },
        ColorType::Rgba8 | ColorType::Rgba16 => PngColor::RGBA,
        _ => return Err(MediaError::ProcessingFailed),
    };
    let depth = if color_type.bits_per_pixel() / u16::from(color_type.channel_count()) == 16 {
        BitDepth::Sixteen
    } else {
        BitDepth::Eight
    };
    let (width, height) = (pixels.width(), pixels.height());
    let mut bytes = pixels.into_bytes();
    // image exposes native-endian samples; PNG requires big-endian samples.
    if cfg!(target_endian = "little") && depth == BitDepth::Sixteen {
        for pair in bytes.as_chunks_mut::<2>().0 {
            pair.swap(0, 1);
        }
    }
    let raw = RawImage::new(width, height, color, depth, bytes)
        .map_err(|_| MediaError::ProcessingFailed)?;
    let options = Options {
        timeout: Some(Duration::from_secs(3)),
        optimize_alpha: false,
        scale_16: false,
        ..Options::from_preset(2)
    };
    raw.create_optimized_png(&options)
        .map_err(|_| MediaError::ProcessingFailed)
}

fn png_for_storage(bytes: Vec<u8>) -> Result<SubmissionImage, MediaError> {
    if bytes.is_empty() {
        return Err(MediaError::ProcessingFailed);
    }
    if bytes.len() > MAX_ENCODED {
        return Err(MediaError::OutputTooLarge);
    }
    Ok(SubmissionImage { bytes })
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
    tokio::task::spawn_blocking(move || normalize_image(&bytes, target.format_hint))
        .await
        .map_err(|_| MediaError::ProcessingFailed)?
}
