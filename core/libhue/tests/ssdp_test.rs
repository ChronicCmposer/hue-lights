use std::net::SocketAddr;
use std::time::{Duration, Instant};

use libhue::{
    BridgeAdvertisement, ErrorCategory, SSDP_M_SEARCH_REQUEST, discover_bridge_at,
    parse_ssdp_response, select_bridge,
};
use tokio::net::UdpSocket;

fn response_with(location: &str, bridge_id: Option<&str>) -> Vec<u8> {
    let mut text = String::from(
        "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=100\r\nEXT:\r\nSERVER: Hue/1.0 UPnP/1.0 IpBridge/1.64.0\r\n",
    );
    text.push_str(&format!("location: {location}\r\n"));
    if let Some(bridge_id) = bridge_id {
        text.push_str(&format!("hue-bridgeid: {bridge_id}\r\n"));
    }
    text.push_str("ST: urn:schemas-upnp-org:device:basic:1\r\nUSN: uuid:test\r\n\r\n");
    text.into_bytes()
}

#[test]
fn m_search_request_is_a_well_formed_ssdp_datagram() {
    assert!(SSDP_M_SEARCH_REQUEST.starts_with("M-SEARCH * HTTP/1.1\r\n"));
    assert!(SSDP_M_SEARCH_REQUEST.contains("HOST: 239.255.255.250:1900\r\n"));
    assert!(SSDP_M_SEARCH_REQUEST.contains("MAN: \"ssdp:discover\"\r\n"));
    assert!(SSDP_M_SEARCH_REQUEST.contains("MX: 1\r\n"));
    assert!(
        SSDP_M_SEARCH_REQUEST.contains("ST: urn:schemas-upnp-org:device:basic:1\r\n")
    );
    assert!(SSDP_M_SEARCH_REQUEST.ends_with("\r\n\r\n"));
}

#[test]
fn parse_ssdp_response_extracts_bridge_endpoint_and_bridge_id() {
    let packet = response_with(
        "http://192.168.1.42:80/description.xml",
        Some("001788FFFE123456"),
    );
    let advertisement = parse_ssdp_response(&packet).expect("valid advertisement");
    assert_eq!(advertisement.endpoint().authority(), "192.168.1.42:443");
    assert_eq!(advertisement.bridge_id(), Some("001788FFFE123456"));
}

#[test]
fn parse_ssdp_response_accepts_https_hostname_and_ipv6_locations() {
    let packet = response_with("https://bridge.local:8443/description.xml", None);
    let advertisement = parse_ssdp_response(&packet).expect("valid hostname advertisement");
    assert_eq!(advertisement.endpoint().authority(), "bridge.local:443");
    assert_eq!(advertisement.bridge_id(), None);
    let packet = response_with("http://[fd00::2]:80/description.xml", None);
    let advertisement = parse_ssdp_response(&packet).expect("valid ipv6 advertisement");
    assert_eq!(advertisement.endpoint().authority(), "[fd00::2]:443");
}

#[test]
fn parse_ssdp_response_rejects_malformed_packets() {
    let too_many_headers = format!(
        "HTTP/1.1 200 OK\r\n{}{}\r\n",
        "X-Test: value\r\n".repeat(65),
        "LOCATION: http://192.168.1.2/description.xml\r\n"
    );
    let cases: Vec<Vec<u8>> = vec![
        Vec::new(),
        vec![0xff, 0xfe, 0xfd],
        b"HTTP/1.0 404 Not Found\r\nLOCATION: http://192.168.1.2/\r\n\r\n".to_vec(),
        b"HTTP/1.1 200 OK\r\nSERVER: bridge\r\n\r\n".to_vec(),
        b"HTTP/1.1 200 OK\r\nLOCATION http://192.168.1.2/\r\n\r\n".to_vec(),
        b"HTTP/1.1 200 OK\r\nLOCATION: http://192.168.1.2/\r\nLOCATION: http://192.168.1.3/\r\n\r\n".to_vec(),
        b"HTTP/1.1 200 OK\r\nLOCATION: \r\n\r\n".to_vec(),
        b"HTTP/1.1 200 OK\r\nLOCATION: ftp://192.168.1.2/\r\n\r\n".to_vec(),
        b"HTTP/1.1 200 OK\r\nLOCATION: http://user@192.168.1.2/\r\n\r\n".to_vec(),
        b"HTTP/1.1 200 OK\r\nLOCATION: http://192.168.1.2:0/\r\n\r\n".to_vec(),
        b"HTTP/1.1 200 OK\r\nLOCATION: http://192.168.1.2:99999/\r\n\r\n".to_vec(),
        b"HTTP/1.1 200 OK\r\nLOCATION: http://[fd00::2/\r\n\r\n".to_vec(),
        b"HTTP/1.1 200 OK\r\nLOCATION: http://192.168.1.2/\r\nhue-bridgeid: bad id\r\n\r\n".to_vec(),
        b"HTTP/1.1 200 OK\r\nLOCATION: http://192.168.1.2/\r\nhue-bridgeid: one\r\nhue-bridgeid: two\r\n\r\n".to_vec(),
        too_many_headers.into_bytes(),
        vec![b'A'; 4097],
    ];
    for packet in cases {
        let error = parse_ssdp_response(&packet).expect_err("malformed packet");
        assert_eq!(error.category(), ErrorCategory::Discovery);
    }
}

#[test]
fn select_bridge_returns_one_deterministic_endpoint_and_errors_on_none_or_multiple() {
    let single = response_with("http://192.168.1.42/description.xml", Some("bridge-a"));
    let duplicate = response_with("http://192.168.1.42:80/description.xml", Some("bridge-a"));
    let first = parse_ssdp_response(&single).expect("first advertisement");
    let second = parse_ssdp_response(&duplicate).expect("duplicate advertisement");
    let selected = select_bridge(&[first.clone(), second]).expect("single bridge");
    assert_eq!(selected.authority(), "192.168.1.42:443");
    let error = select_bridge(&[]).expect_err("no bridge");
    assert_eq!(error.category(), ErrorCategory::Discovery);
    let other = response_with("http://192.168.1.43/description.xml", Some("bridge-b"));
    let other = parse_ssdp_response(&other).expect("other advertisement");
    let error = select_bridge(&[first, other]).expect_err("multiple bridges");
    assert_eq!(error.category(), ErrorCategory::Discovery);
    assert!(error.context().contains('2'));
    let mut advertisements: Vec<BridgeAdvertisement> = Vec::new();
    advertisements.push(parse_ssdp_response(&single).expect("advertisement"));
    assert_eq!(
        select_bridge(&advertisements)
            .expect("single advertisement")
            .authority(),
        "192.168.1.42:443"
    );
}

#[test]
fn discover_bridge_at_roundtrips_m_search_over_loopback_udp() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let mock = UdpSocket::bind("127.0.0.1:0").await.expect("mock bind");
        let mock_address = mock.local_addr().expect("mock address");
        let client_socket = UdpSocket::bind("127.0.0.1:0").await.expect("client bind");
        let server_task = tokio::spawn(async move {
            let mut buffer = [0_u8; 2048];
            let (length, peer) = mock.recv_from(&mut buffer).await.expect("receive request");
            assert_eq!(&buffer[..length], SSDP_M_SEARCH_REQUEST.as_bytes());
            mock.send_to(b"not a valid response", peer)
                .await
                .expect("send malformed response");
            let response = response_with("http://127.0.0.1:80/description.xml", Some("loopback"));
            mock.send_to(&response, peer)
                .await
                .expect("send valid response");
        });
        let endpoint = discover_bridge_at(client_socket, mock_address, Duration::from_millis(120))
            .await
            .expect("discovered bridge");
        assert_eq!(endpoint.authority(), "127.0.0.1:443");
        server_task.await.expect("server task");
    });
}

#[test]
fn discover_bridge_at_errors_on_multiple_bridges() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let mock = UdpSocket::bind("127.0.0.1:0").await.expect("mock bind");
        let mock_address = mock.local_addr().expect("mock address");
        let client_socket = UdpSocket::bind("127.0.0.1:0").await.expect("client bind");
        let server_task = tokio::spawn(async move {
            let mut buffer = [0_u8; 2048];
            let (_, peer) = mock.recv_from(&mut buffer).await.expect("receive request");
            let first = response_with("http://127.0.0.1/description.xml", Some("bridge-a"));
            let second = response_with("http://192.168.1.99/description.xml", Some("bridge-b"));
            mock.send_to(&first, peer).await.expect("send first");
            mock.send_to(&second, peer).await.expect("send second");
        });
        let error = discover_bridge_at(client_socket, mock_address, Duration::from_millis(120))
            .await
            .expect_err("multiple bridges");
        assert_eq!(error.category(), ErrorCategory::Discovery);
        assert!(error.context().contains('2'));
        server_task.await.expect("server task");
    });
}

#[test]
fn discover_bridge_at_times_out_without_bridge_responses() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let silent = UdpSocket::bind("127.0.0.1:0").await.expect("silent bind");
        let target: SocketAddr = silent.local_addr().expect("silent address");
        let client_socket = UdpSocket::bind("127.0.0.1:0").await.expect("client bind");
        let started = Instant::now();
        let error = discover_bridge_at(client_socket, target, Duration::from_millis(60))
            .await
            .expect_err("timeout");
        let elapsed = started.elapsed();
        assert_eq!(error.category(), ErrorCategory::Timeout);
        assert!(elapsed >= Duration::from_millis(50));
        assert!(elapsed < Duration::from_secs(2));
        drop(silent);
    });
}

#[test]
fn discover_bridge_at_rejects_zero_timeout() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let client_socket = UdpSocket::bind("127.0.0.1:0").await.expect("client bind");
        let target: SocketAddr = "127.0.0.1:1900".parse().expect("target");
        let error = discover_bridge_at(client_socket, target, Duration::ZERO)
            .await
            .expect_err("zero timeout");
        assert_eq!(error.category(), ErrorCategory::Discovery);
    });
}
