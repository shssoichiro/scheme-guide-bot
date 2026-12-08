use super::*;
use image::{
    ColorType, DynamicImage, Frame, ImageDecoder, ImageEncoder, ImageFormat, Rgb, Rgba, RgbaImage,
    codecs::{
        gif::GifEncoder,
        hdr::HdrEncoder,
        png::{CompressionType, FilterType, PngDecoder, PngEncoder},
    },
};
use serde_json::json;
use serenity::all::Attachment;

fn attachment(size: usize, url: &str) -> Attachment {
    serde_json::from_value(json!({
        "id": "42", "filename": "image.png", "size": size,
        "url": url, "proxy_url": "https://media.discordapp.net/proxy"
    }))
    .expect("attachment fixture")
}

#[test]
fn resolved_attachment_requires_discord_cdn_with_bounded_size() {
    let url = "https://cdn.discordapp.com/attachments/1/2/file.png?ex=123&sig=abc";
    assert_eq!(
        validate_attachment(&attachment(10_485_760, url))
            .expect("valid")
            .url
            .as_str(),
        url
    );
    assert!(validate_attachment(&attachment(10_485_761, url)).is_err());
    assert!(validate_attachment(&attachment(0, url)).is_err());
    for url in [
        "http://cdn.discordapp.com/a",
        "https://cdn.discordapp.com:444/a",
        "https://user@cdn.discordapp.com/a",
        "https://@cdn.discordapp.com/a",
        "https://cdn.discordapp.com.evil.test/a",
        "https://evil.test/a",
        "https://cdn.discordapp.com/a#fragment",
    ] {
        assert!(validate_attachment(&attachment(1, url)).is_err(), "{url}");
    }
}

fn encode(pixels: &DynamicImage, format: ImageFormat) -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    pixels.write_to(&mut bytes, format).expect("fixture image");
    bytes.into_inner()
}

fn decode_png(bytes: &[u8]) -> DynamicImage {
    image::load_from_memory_with_format(bytes, ImageFormat::Png).expect("stored PNG")
}

#[test]
fn detected_format_takes_priority_over_filename_hint() {
    let jpeg = include_bytes!("../../../tests/fixtures/static.jpg");
    let source = image::load_from_memory_with_format(jpeg, ImageFormat::Jpeg)
        .expect("read JPEG")
        .into_rgba8();
    let card = normalize_image(jpeg, Some(ImageFormat::Png)).expect("normalize mislabeled JPEG");
    assert_eq!(decode_png(&card.bytes).into_rgba8(), source);
}

#[test]
fn extended_lossy_webp_is_deferred() {
    // A valid 2×2 translucent red WebP with an extended header and lossy pixels.
    let bytes = b"RIFF\x5c\0\0\0WEBPVP8X\x0a\0\0\0\x10\0\0\0\x01\0\0\x01\0\0\
        ALPH\x05\0\0\0\0\x80\x80\x80\x80\0VP8 \x30\0\0\0\
        \xd0\x01\0\x9d\x01\x2a\x02\0\x02\0\x02\0\x34\x25\xa0\x02\x74\xba\x01\xf8\
        \0\x03\xb0\0\xfe\xf0\xc4\x0b\xff\x20\xb9\x61\x75\xc8\xd7\xff\x20\x3f\xe4\
        \x07\xfc\x80\xff\xf8\xf2\0\0\0";
    assert!(matches!(
        normalize_image(bytes, None),
        Err(MediaError::Invalid)
    ));
}

#[test]
fn tiff_with_associated_alpha_is_refused() {
    use tiff::{
        encoder::{TiffEncoder, colortype::RGB8},
        tags::ExtraSamples,
    };

    let mut bytes = Cursor::new(Vec::new());
    let mut encoder = TiffEncoder::new(&mut bytes).expect("TIFF encoder");
    let mut image = encoder.new_image::<RGB8>(1, 1).expect("RGBA fixture");
    image
        .extra_samples(&[ExtraSamples::AssociatedAlpha])
        .expect("alpha tag");
    image
        .write_data(&[32, 64, 96, 128])
        .expect("premultiplied pixels");
    assert!(matches!(
        normalize_image(bytes.get_ref(), None),
        Err(MediaError::Invalid)
    ));
}

#[test]
fn gif_keeps_the_default_still() {
    let red = RgbaImage::from_pixel(8, 8, Rgba([255, 0, 0, 255]));
    let blue = RgbaImage::from_pixel(8, 8, Rgba([0, 0, 255, 255]));
    let mut gif = Vec::new();
    GifEncoder::new(&mut gif)
        .encode_frames([Frame::new(red.clone()), Frame::new(blue)])
        .expect("two-frame GIF");

    let card = normalize_image(&gif, None).expect("normalize GIF");
    assert_eq!(decode_png(&card.bytes).into_rgba8(), red);
    assert!(
        !PngDecoder::new(Cursor::new(&card.bytes))
            .expect("PNG header")
            .is_apng()
            .expect("read animation flag")
    );
}

#[test]
fn png_strips_metadata_and_preserves_orientation_and_pixels() {
    let source = RgbaImage::from_fn(4, 2, |x, y| Rgba([33 * x as u8, 64 * y as u8, 17, 82]));
    let mut bytes = Vec::new();
    let mut encoder = PngEncoder::new(&mut bytes);
    // Little-endian TIFF EXIF block containing one SHORT Orientation tag, set to 6.
    encoder
        .set_exif_metadata(
            b"II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0".to_vec(),
        )
        .expect("EXIF");
    encoder
        .write_image(source.as_raw(), 4, 2, ColorType::Rgba8.into())
        .expect("oriented PNG fixture");

    let card = normalize_image(&bytes, None).expect("normalize oriented PNG");
    assert_eq!(
        decode_png(&card.bytes).into_rgba8(),
        image::imageops::rotate90(&source)
    );
    let mut output_decoder = PngDecoder::new(Cursor::new(&card.bytes)).expect("PNG header");
    assert!(output_decoder.exif_metadata().expect("read EXIF").is_none());
}

#[test]
fn png_retains_sixteen_bit_samples() {
    let source = image::ImageBuffer::from_pixel(2, 2, Rgba([0x1234, 0x5678, 0x9abc, 0xdef0]));
    let bytes = encode(&DynamicImage::ImageRgba16(source.clone()), ImageFormat::Png);
    let card = normalize_image(&bytes, None).expect("normalize 16-bit PNG");
    assert_eq!(decode_png(&card.bytes).into_rgba16(), source);
}

#[test]
fn hdr_is_quantized_to_sixteen_bit_png() {
    let mut bytes = Vec::new();
    HdrEncoder::new(&mut bytes)
        .encode(&[Rgb([0.5, 0.25, 2.0])], 1, 1)
        .expect("HDR fixture");
    let decoded_hdr =
        image::load_from_memory_with_format(&bytes, ImageFormat::Hdr).expect("read HDR");
    let card = normalize_image(&bytes, None).expect("normalize HDR");
    let decoded = decode_png(&card.bytes);
    assert_eq!(
        decoded.color().bytes_per_pixel() / decoded.color().channel_count(),
        2
    );
    assert_eq!(decoded.into_rgb16(), decoded_hdr.into_rgb16());
}

#[test]
fn flat_uncompressed_png_shrinks() {
    let mut bytes = Vec::new();
    PngEncoder::new_with_quality(
        &mut bytes,
        CompressionType::Uncompressed,
        FilterType::NoFilter,
    )
    .write_image(&[17; 64 * 64], 64, 64, ColorType::L8.into())
    .expect("uncompressed PNG fixture");
    let card = normalize_image(&bytes, None).expect("normalize flat PNG");
    assert!(card.bytes.len() < bytes.len());
}

#[test]
fn unreadable_and_oversized_images_are_refused() {
    let wide = encode(&DynamicImage::new_luma8(8193, 1), ImageFormat::Png);
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>"#;
    for bytes in [b"not an image".as_slice(), b"\x89PNG\r\n\x1a\n", &wide, svg] {
        assert!(matches!(
            normalize_image(bytes, Some(ImageFormat::Png)),
            Err(MediaError::Invalid)
        ));
    }
    assert!(matches!(
        normalize_image(svg, None),
        Err(MediaError::Invalid)
    ));
    assert!(!within_decode_budget(8192, 8192, 64 * 1024 * 1024));
    assert!(within_decode_budget(4096, 4096, 64 * 1024 * 1024));
    assert!(!within_decode_budget(4096, 4096, 64 * 1024 * 1024 + 1));
}

#[test]
fn png_storage_limit_is_inclusive() {
    assert_eq!(
        png_for_storage(vec![0; 10_485_760])
            .expect("at the cap")
            .bytes
            .len(),
        10_485_760
    );
    assert!(matches!(
        png_for_storage(vec![0; 10_485_761]),
        Err(MediaError::OutputTooLarge)
    ));
    assert!(matches!(
        png_for_storage(Vec::new()),
        Err(MediaError::ProcessingFailed)
    ));
}

#[test]
fn renderable_png_drops_trailing_source_data() {
    let source = DynamicImage::ImageRgba8(RgbaImage::from_pixel(2, 2, Rgba([10, 20, 30, 255])));
    let mut bytes = encode(&source, ImageFormat::Png);
    let tail = b"discard-this-upload-tail";
    bytes.extend_from_slice(tail);
    let card = normalize_image(&bytes, None).expect("normalize renderable PNG");
    assert_eq!(decode_png(&card.bytes).into_rgba8(), source.into_rgba8());
    assert!(!card.bytes.windows(tail.len()).any(|window| window == tail));
}

async fn response(headers: &str, body: Vec<u8>) -> reqwest::Response {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("listener");
    let address = listener.local_addr().expect("address");
    let headers = headers.to_owned();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("connection");
        let mut request = [0; 2048];
        let _ = stream.read(&mut request);
        let _ = stream.write_all(headers.as_bytes());
        let _ = stream.write_all(&body);
    });
    cdn_client_builder()
        .https_only(false)
        .build()
        .expect("client")
        .get(format!("http://{address}/"))
        .send()
        .await
        .expect("response")
}

fn chunked(size: usize) -> Vec<u8> {
    let mut bytes = format!("{size:x}\r\n").into_bytes();
    bytes.extend(std::iter::repeat_n(b'a', size));
    bytes.extend_from_slice(b"\r\n0\r\n\r\n");
    bytes
}

#[tokio::test]
async fn download_enforces_body_limit_without_length_and_rejects_redirect() {
    let header = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
    assert_eq!(
        read_download(response(header, chunked(10_485_760)).await, 10_485_760)
            .await
            .expect("at limit")
            .len(),
        10_485_760
    );
    assert!(
        read_download(response(header, chunked(10_485_761)).await, 10_485_760)
            .await
            .is_err()
    );
    assert!(
        read_download(response(header, chunked(2)).await, 3)
            .await
            .is_err()
    );
    assert!(
        read_download(
            response(
                "HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\n",
                b"abcd".to_vec()
            )
            .await,
            3
        )
        .await
        .is_err()
    );
    assert_eq!(
        read_download(
            response(
                "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 3\r\n\r\n",
                b"abc".to_vec(),
            )
            .await,
            3,
        )
        .await,
        Err(MediaError::Invalid)
    );
    let redirect = response(
        "HTTP/1.1 302 Found\r\nLocation: https://example.com/\r\nContent-Length: 0\r\n\r\n",
        vec![],
    )
    .await;
    assert_eq!(redirect.status(), reqwest::StatusCode::FOUND);
    assert_eq!(
        read_download(redirect, 3).await,
        Err(MediaError::Unavailable)
    );
}
