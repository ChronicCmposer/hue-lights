use std::sync::Arc;

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use rustls::{ClientConfig, RootCertStore, ServerConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{TlsAcceptor, TlsConnector};

const CA_CERT_DER: &[u8] = include_bytes!("fixtures/tls/ca-cert.der");
const SERVER_CERT_DER: &[u8] = include_bytes!("fixtures/tls/localhost-cert.der");
const SERVER_KEY_PKCS8_DER: &[u8] = include_bytes!("fixtures/tls/localhost-key.pkcs8.der");

fn ring_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn root_store() -> RootCertStore {
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from(CA_CERT_DER.to_vec()))
        .expect("add test root certificate");
    roots
}

fn client_config(provider: Arc<rustls::crypto::CryptoProvider>) -> ClientConfig {
    ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("safe default protocol versions")
        .with_root_certificates(root_store())
        .with_no_client_auth()
}

fn server_config(provider: Arc<rustls::crypto::CryptoProvider>) -> ServerConfig {
    ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("safe default protocol versions")
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(SERVER_CERT_DER.to_vec())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(SERVER_KEY_PKCS8_DER.to_vec())),
        )
        .expect("server certificate and key")
}

#[test]
fn ring_provider_builds_rustls_configs() {
    let provider = ring_provider();
    assert!(!provider.cipher_suites.is_empty());
    assert!(!provider.kx_groups.is_empty());
    assert!(!provider.signature_verification_algorithms.all.is_empty());
    let client = client_config(provider.clone());
    assert!(!client.alpn_protocols.iter().any(|protocol| protocol.is_empty()));
    let server = server_config(provider);
    assert!(server.max_early_data_size == 0);
}

#[test]
fn ring_provider_completes_tls_handshake_over_loopback() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let provider = ring_provider();
        let client = client_config(provider.clone());
        let server = server_config(provider);
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let acceptor = TlsAcceptor::from(Arc::new(server));
        let server_task = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.expect("accept");
            let mut tls = acceptor.accept(socket).await.expect("tls accept");
            let mut request = [0_u8; 5];
            tls.read_exact(&mut request).await.expect("read request");
            assert_eq!(&request, b"hello");
            tls.write_all(b"world").await.expect("write response");
            tls.flush().await.expect("flush response");
            tls.shutdown().await.expect("shutdown server tls");
        });
        let stream = TcpStream::connect(address).await.expect("connect");
        let connector = TlsConnector::from(Arc::new(client));
        let domain = ServerName::try_from("localhost").expect("server name");
        let mut tls = connector.connect(domain, stream).await.expect("tls connect");
        tls.write_all(b"hello").await.expect("write request");
        tls.flush().await.expect("flush request");
        let mut response = [0_u8; 5];
        tls.read_exact(&mut response).await.expect("read response");
        assert_eq!(&response, b"world");
        tls.shutdown().await.expect("shutdown client tls");
        server_task.await.expect("server task");
    });
}
