use super::*;
use std::{sync::Arc, time::Duration};
use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::TcpListener};
use tokio_rustls::{rustls, TlsAcceptor};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

const HOST: &str = "api.nrd.nie.163.com";

fn tls() -> (TlsAcceptor, reqwest::Certificate) {
    let cert = rcgen::generate_simple_self_signed(vec![HOST.into()]).unwrap();
    let der = cert.serialize_der().unwrap();
    let root = reqwest::Certificate::from_der(&der).unwrap();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions().unwrap().with_no_client_auth()
        .with_single_cert(vec![CertificateDer::from(der)],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(cert.serialize_private_key_der()))).unwrap();
    (TlsAcceptor::from(Arc::new(config)), root)
}

#[tokio::test]
async fn room_https_keeps_original_sni_host_and_signed_json_and_does_not_retry_http_errors() {
    let (acceptor, root) = tls();
    let routed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let unused = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let routed_port = routed.local_addr().unwrap().port();
    let unused_port = unused.local_addr().unwrap().port();
    let direct = UUAuthClient::room_tunnel_builder(unused_port).add_root_certificate(root.clone()).build().unwrap();
    let client = UUAuthClient { http: direct, creds: Credentials { sign_key: "fixture-key".into(), ..Default::default() }, guest_id: None };
    let verifier = UUAuthClient::new(client.creds.clone());
    tokio::time::timeout(Duration::from_secs(5), async {
        let server = tokio::spawn(async move {
            let (tcp, _) = routed.accept().await.unwrap();
            let mut stream = acceptor.accept(tcp).await.unwrap();
            assert_eq!(stream.get_ref().1.server_name(), Some(HOST));
            let mut bytes = Vec::new();
            while !bytes.ends_with(b"\r\n\r\n") {
                bytes.push(stream.read_u8().await.unwrap());
                assert!(bytes.len() < 16384);
            }
            let headers = std::str::from_utf8(&bytes).unwrap();
            let value = |name: &str| headers.lines().filter_map(|l| l.split_once(':'))
                .find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.trim());
            assert!(headers.starts_with("POST /api/v1/room/create HTTP/1.1\r\n"));
            assert_eq!(value("host"), Some(HOST));
            assert_eq!(value("content-length"), Some("2"));
            let params = headers.lines().filter_map(|l| l.split_once(':'))
                .filter(|(key, _)| key.to_ascii_lowercase().starts_with("x-param-"))
                .map(|(key, val)| (key.to_owned(), val.trim().to_owned())).collect();
            let mut body = [0; 2];
            stream.read_exact(&mut body).await.unwrap();
            assert_eq!(&body, b"{}");
            let signature = verifier.sign_request("POST", UUAuthClient::ROOM_PATH, &params, std::str::from_utf8(&body).unwrap());
            assert_eq!(value("x-param-sign"), Some(signature.as_str()));
            stream.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 10\r\nConnection: close\r\n\r\n{\"code\":7}").await.unwrap();
        });
        let tunnel = UUAuthClient::room_tunnel_builder(routed_port).add_root_certificate(root).build().unwrap();
        let (status, body) = client.request_room_via(Some(&tunnel)).await.unwrap();
        assert_eq!(status, 403);
        assert_eq!(body["code"], 7);
        assert!(tokio::time::timeout(Duration::from_millis(120), unused.accept()).await.is_err());
        server.await.unwrap();
    }).await.unwrap();
}

#[tokio::test]
async fn unavailable_room_tunnel_uses_original_client_once_and_custom_api_skips_tunnel() {
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_port = closed.local_addr().unwrap().port();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    drop(closed);
    let url = format!("http://{}", listener.local_addr().unwrap());
    let direct = reqwest::Client::builder().no_proxy().build().unwrap();
    let client = UUAuthClient { http: direct, creds: Credentials { base_url: Some(url), sign_key: "fixture-key".into(), ..Default::default() }, guest_id: None };
    assert_eq!(client.room_tunnel_port(Some(dead_port)), None);
    assert_eq!(UUAuthClient::new(Credentials::default()).room_tunnel_port(Some(0)), None);
    let tunnel = UUAuthClient::room_tunnel_builder(dead_port).build().unwrap();
    tokio::time::timeout(Duration::from_secs(6), async {
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n{}") {
                request.push(stream.read_u8().await.unwrap());
                assert!(request.len() < 16384);
            }
            assert!(request.starts_with(b"POST /api/v1/room/create HTTP/1.1\r\n"));
            stream.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 10\r\nConnection: close\r\n\r\n{\"code\":7}").await.unwrap();
            assert!(tokio::time::timeout(Duration::from_millis(120), listener.accept()).await.is_err());
        });
        let (status, _) = client.request_room_via(Some(&tunnel)).await.unwrap();
        assert_eq!(status, 403);
        server.await.unwrap();
    }).await.unwrap();
}
