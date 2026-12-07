use super::*;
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

fn png(width: u32, height: u32, animated: bool) -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, width, height);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.set_depth(png::BitDepth::Eight);
        if animated {
            encoder.set_animated(2, 0).expect("animation");
        }
        let mut writer = encoder.write_header().expect("header");
        writer
            .write_image_data(&vec![0; width as usize * height as usize])
            .expect("pixels");
        writer.finish().expect("finish");
    }
    bytes
}

#[test]
fn only_complete_static_images_within_decoder_budget_are_accepted() {
    use crate::league::ImageFormat;
    let valid = png(8, 8, false);
    let animated = png(8, 8, true);
    let wide = png(8193, 1, false);
    let jpeg = include_bytes!("../../../tests/fixtures/static.jpg");
    assert_eq!(validate_image(&valid), Ok(ImageFormat::Png));
    assert_eq!(validate_image(jpeg), Ok(ImageFormat::Jpeg));
    let mut bad_crc = valid.clone();
    let index = bad_crc.windows(4).position(|w| w == b"IDAT").expect("IDAT") + 4;
    bad_crc[index] ^= 1;
    for bad in [
        &animated[..],
        &valid[..valid.len() - 12],
        &bad_crc,
        &jpeg[..jpeg.len() - 2],
        &wide,
        b"GIF89a",
        b"not an image",
    ] {
        assert!(validate_image(bad).is_err());
    }
    assert!(!dimensions_within_limit(8192, 8192));
}

#[test]
fn jpeg_rejects_more_than_64_baseline_scans() {
    let jpeg = include_bytes!("../../../tests/fixtures/static.jpg");
    let start = jpeg
        .windows(2)
        .position(|w| w == b"\xff\xda")
        .expect("scan");
    let mut image = jpeg[..start].to_vec();
    for _ in 0..64 {
        image.extend_from_slice(&jpeg[start..jpeg.len() - 2]);
    }
    image.extend_from_slice(b"\xff\xd9");
    // This synthetic stream exercises the marker boundary, not JPEG scan semantics.
    assert!(valid_jpeg_container(&image));
    image.truncate(image.len() - 2);
    image.extend_from_slice(&jpeg[start..jpeg.len() - 2]);
    image.extend_from_slice(b"\xff\xd9");
    assert_eq!(validate_image(&image), Err(MediaError::Invalid));
}

#[test]
fn jpeg_rejects_data_after_first_image() {
    let jpeg = include_bytes!("../../../tests/fixtures/static.jpg");
    let mut image = jpeg.to_vec();
    image.extend_from_slice(b"extra\xff\xd9");
    assert_eq!(validate_image(&image), Err(MediaError::Invalid));
}

#[test]
fn jpeg_accepts_progressive_and_markers_inside_metadata() {
    let progressive = include_bytes!("../../../tests/fixtures/progressive.jpg");
    assert_eq!(validate_image(progressive), Ok(ImageFormat::Jpeg));
    let jpeg = include_bytes!("../../../tests/fixtures/static.jpg");
    let mut metadata = jpeg[..2].to_vec();
    metadata.extend_from_slice(b"\xff\xfe\x00\x06\xff\xd9\xff\xda");
    metadata.extend_from_slice(&jpeg[2..]);
    assert_eq!(validate_image(&metadata), Ok(ImageFormat::Jpeg));
}

#[test]
fn jpeg_marker_walk_skips_metadata_stuffed_bytes_restart_and_fill() {
    let bytes = b"\xff\xd8\xff\xfe\x00\x06\xff\xd9\xff\xda\xff\xda\x00\x02\
        \x11\xff\x00\x22\xff\xd0\x33\xff\xff\xd9";
    assert!(valid_jpeg_container(bytes));
    assert!(!valid_jpeg_container(&bytes[..bytes.len() - 1]));
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb88320 & (0u32.wrapping_sub(crc & 1)));
        }
    }
    !crc
}

#[test]
fn png_rejects_missing_zlib_checksum_even_with_valid_chunk_crc() {
    for side in [8, 128] {
        let mut image = png(side, side, false);
        let kind = image.windows(4).position(|w| w == b"IDAT").expect("IDAT");
        let length = u32::from_be_bytes(image[kind - 4..kind].try_into().expect("length")) as usize;
        let end = kind + 4 + length;
        let mut bad_adler = image.clone();
        bad_adler[end - 1] ^= 1;
        let checksum = crc32(&bad_adler[kind..end]);
        bad_adler[end..end + 4].copy_from_slice(&checksum.to_be_bytes());
        assert!(!valid_png_zlib(&bad_adler));
        image.drain(end - 4..end);
        image[kind - 4..kind].copy_from_slice(&((length - 4) as u32).to_be_bytes());
        let end = end - 4;
        let checksum = crc32(&image[kind..end]);
        image[end..end + 4].copy_from_slice(&checksum.to_be_bytes());
        assert!(!valid_png_zlib(&image));
        assert_eq!(validate_image(&image), Err(MediaError::Invalid));
    }
}

#[test]
fn png_accepts_zlib_stream_split_across_idat_chunks() {
    let image = png(8, 8, false);
    let kind = image.windows(4).position(|w| w == b"IDAT").expect("IDAT");
    let length = u32::from_be_bytes(image[kind - 4..kind].try_into().expect("length")) as usize;
    let end = kind + 4 + length;
    let mut split = image[..kind - 4].to_vec();
    for byte in &image[kind + 4..end] {
        split.extend_from_slice(&1u32.to_be_bytes());
        split.extend_from_slice(b"IDAT");
        split.push(*byte);
        split.extend_from_slice(&crc32(&[b'I', b'D', b'A', b'T', *byte]).to_be_bytes());
    }
    split.extend_from_slice(&image[end + 4..]);
    assert_eq!(validate_image(&split), Ok(ImageFormat::Png));
    assert_eq!(
        validate_image(&png(1024, 1024, false)),
        Ok(ImageFormat::Png)
    );
}

#[test]
fn png_accepts_single_idat_with_buffered_scanlines() {
    let image = png(128, 128, false);
    assert_eq!(image.windows(4).filter(|w| *w == b"IDAT").count(), 1);
    let mut reader = png::Decoder::new(Cursor::new(&image))
        .read_info()
        .expect("header");
    let mut pixels = vec![0; reader.output_buffer_size().expect("size")];
    reader.next_frame(&mut pixels).expect("valid image");
    reader.finish().expect("valid IEND");
    assert_eq!(validate_image(&image), Ok(ImageFormat::Png));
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
