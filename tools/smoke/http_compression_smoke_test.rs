use std::io::Write;
use std::time::Duration;

use flate2::write::{GzEncoder, ZlibEncoder};
use flate2::Compression;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Mutex;

const PAYLOAD: &[u8] = b"{\"bridge-1\":[{\"id\":\"light-1\",\"on\":true,\"brightness\":80}]}";

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data).expect("gzip write");
    encoder.finish().expect("gzip finish")
}

fn deflate(data: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data).expect("deflate write");
    encoder.finish().expect("deflate finish")
}

fn brotli(data: &[u8]) -> Vec<u8> {
    let mut output = Vec::new();
    {
        let mut writer = brotli::CompressorWriter::new(&mut output, 4096, 5, 22);
        writer.write_all(data).expect("brotli write");
    }
    output
}

#[test]
fn client_builder_accepts_compression_and_http2_features() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let mutex = Mutex::new(7_u8);
        let mut guard = mutex.lock().await;
        *guard += 1;
        assert_eq!(*guard, 8);
        drop(guard);
        tokio::time::sleep(Duration::from_millis(0)).await;
        let (mut reader, mut writer) = tokio::io::duplex(16);
        writer.write_all(b"io").await.expect("duplex write");
        let mut buffer = [0_u8; 2];
        reader.read_exact(&mut buffer).await.expect("duplex read");
        assert_eq!(&buffer, b"io");
        let client = reqwest::Client::builder()
            .gzip(true)
            .brotli(true)
            .deflate(true)
            .http2_prior_knowledge()
            .build()
            .expect("client");
        let request = client
            .get("http://127.0.0.1:1/")
            .build()
            .expect("request");
        assert_eq!(request.method(), reqwest::Method::GET);
        assert_eq!(request.url().path(), "/");
    });
}

#[test]
fn compression_roundtrips_with_enabled_encoders() {
    for (compressed, expected) in [
        (gzip(PAYLOAD), PAYLOAD),
        (deflate(PAYLOAD), PAYLOAD),
        (brotli(PAYLOAD), PAYLOAD),
    ] {
        assert_ne!(compressed, expected);
        assert!(!compressed.is_empty());
    }
    let compressed_gzip = gzip(PAYLOAD);
    let mut decoder = flate2::read::GzDecoder::new(compressed_gzip.as_slice());
    let mut decoded = Vec::new();
    std::io::Read::read_to_end(&mut decoder, &mut decoded).expect("gzip decode");
    assert_eq!(decoded, PAYLOAD);
    let compressed_deflate = deflate(PAYLOAD);
    let mut decoder = flate2::read::ZlibDecoder::new(compressed_deflate.as_slice());
    let mut decoded = Vec::new();
    std::io::Read::read_to_end(&mut decoder, &mut decoded).expect("deflate decode");
    assert_eq!(decoded, PAYLOAD);
    let compressed_brotli = brotli(PAYLOAD);
    let mut decoder = brotli::Decompressor::new(compressed_brotli.as_slice(), 4096);
    let mut decoded = Vec::new();
    std::io::Read::read_to_end(&mut decoder, &mut decoded).expect("brotli decode");
    assert_eq!(decoded, PAYLOAD);
}

#[test]
fn reqwest_decodes_gzip_deflate_and_brotli_over_loopback() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let server = tokio::spawn(async move {
            for _ in 0..3 {
                let (mut socket, _) = listener.accept().await.expect("accept");
                let mut request = vec![0_u8; 2048];
                let read = socket.read(&mut request).await.expect("read request");
                let text = String::from_utf8_lossy(&request[..read]);
                let path = text
                    .split_whitespace()
                    .nth(1)
                    .expect("request path")
                    .to_string();
                let (encoding, body) = match path.as_str() {
                    "/gzip" => ("gzip", gzip(PAYLOAD)),
                    "/deflate" => ("deflate", deflate(PAYLOAD)),
                    "/br" => ("br", brotli(PAYLOAD)),
                    other => panic!("unexpected path {other}"),
                };
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Encoding: {encoding}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                socket.write_all(header.as_bytes()).await.expect("header");
                socket.write_all(&body).await.expect("body");
                socket.flush().await.expect("flush");
            }
        });
        let client = reqwest::Client::builder()
            .gzip(true)
            .brotli(true)
            .deflate(true)
            .build()
            .expect("client");
        for path in ["/gzip", "/deflate", "/br"] {
            let response = client
                .get(format!("http://{address}{path}"))
                .send()
                .await
                .expect("send");
            assert!(response.status().is_success());
            let body = response.bytes().await.expect("body");
            assert_eq!(body.as_ref(), PAYLOAD);
        }
        server.await.expect("server");
    });
}
