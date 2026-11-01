//! A non-replayable upload. TLS, the HTTP/2 connection, and the body reader
//! belong to the same future; dropping it closes the connection.
use crate::{ParsedUrl, RawHttpExchange};
use bytes::{Bytes, BytesMut};
use http::{Request, Version};
use std::{
    future::poll_fn,
    io,
    sync::{Arc, OnceLock},
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio_rustls::{
    TlsConnector,
    rustls::{ClientConfig, RootCertStore, pki_types::ServerName},
};

pub async fn upload(
    policy: &crate::NetworkPolicy,
    url: &ParsedUrl,
    method: &str,
    headers: &[(String, String)],
    body: impl AsyncRead + Unpin,
    max_response_bytes: usize,
) -> io::Result<RawHttpExchange> {
    if url.scheme != "https" {
        return Err(io::Error::other(
            "Streaming uploads require HTTPS and HTTP/2",
        ));
    }
    policy.check_url(url).map_err(io::Error::other)?;
    let host = url.host.trim_start_matches('[').trim_end_matches(']');
    let name = ServerName::try_from(host.to_owned()).map_err(io::Error::other)?;
    let uri = url.href();
    let mut request = Request::builder()
        .version(Version::HTTP_2)
        .method(method)
        .uri(uri.split('#').next().unwrap());
    for (name, value) in headers {
        // The authority comes from the URL. Neither a caller-supplied length
        // nor HTTP/1 connection framing describes this streaming body.
        if !matches!(
            name.to_ascii_lowercase().as_str(),
            "host"
                | "content-length"
                | "transfer-encoding"
                | "connection"
                | "proxy-connection"
                | "upgrade"
                | "keep-alive"
                | "te"
        ) {
            request = request.header(name, value);
        }
    }
    let request = request.body(()).map_err(io::Error::other)?;
    static TLS: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    let tls = match TLS.get() {
        Some(config) => config,
        None => {
            let mut roots = RootCertStore::empty();
            roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
            if roots.is_empty() {
                return Err(io::Error::other("No trusted TLS roots"));
            }
            let config = tls_config(roots)?;
            TLS.get_or_init(|| Arc::new(config))
        }
    };
    // Connect to the exact address that passed policy; never resolve it a second time.
    let addresses: Vec<_> = tokio::net::lookup_host((host, url.effective_port().unwrap_or(443)))
        .await?
        .filter(|addr| allowed_address(policy, &url.host, addr.ip()))
        .collect();
    if addresses.is_empty() {
        return Err(io::Error::other("No permitted upload address"));
    }
    let socket = tokio::net::TcpStream::connect(addresses.as_slice()).await?;
    exchange(socket, tls.clone(), name, request, body, max_response_bytes).await
}

fn allowed_address(policy: &crate::NetworkPolicy, host: &str, ip: std::net::IpAddr) -> bool {
    use crate::policy::{host_matches_pattern, is_private_or_loopback_host};
    let addr = ip.to_string();
    !policy.blocked_hosts.iter().any(|p| {
        host_matches_pattern(&addr, p)
            || (ip.is_ipv6() && host_matches_pattern(&format!("[{addr}]"), p))
    }) && (!policy.block_private_hosts
        || !is_private_or_loopback_host(&addr)
        || policy
            .allowed_hosts
            .iter()
            .any(|p| host_matches_pattern(host, p)))
}

fn tls_config(roots: RootCertStore) -> io::Result<ClientConfig> {
    let mut tls = ClientConfig::builder_with_provider(Arc::new(
        tokio_rustls::rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(io::Error::other)?
    .with_root_certificates(roots)
    .with_no_client_auth();
    tls.alpn_protocols = vec![b"h2".to_vec()];
    Ok(tls)
}

async fn exchange(
    socket: impl AsyncRead + AsyncWrite + Unpin,
    tls: Arc<ClientConfig>,
    name: ServerName<'static>,
    request: Request<()>,
    mut body: impl AsyncRead + Unpin,
    max_response_bytes: usize,
) -> io::Result<RawHttpExchange> {
    let tls = TlsConnector::from(tls).connect(name, socket).await?;
    if tls.get_ref().1.alpn_protocol() != Some(b"h2") {
        return Err(io::Error::other("Server did not negotiate HTTP/2"));
    }
    let (client, connection) = h2::client::handshake(tls).await.map_err(io::Error::other)?;
    let transfer = async {
        let mut client = client.ready().await.map_err(io::Error::other)?;
        let (response, mut send) = client
            .send_request(request, false)
            .map_err(io::Error::other)?;
        let write = async {
            loop {
                let mut chunk = BytesMut::with_capacity(16 * 1024);
                let count = tokio::select! {
                    read = body.read_buf(&mut chunk) => read?,
                    reset = poll_fn(|cx| send.poll_reset(cx)) => {
                        let reason = reset.map_err(io::Error::other)?;
                        if reason == h2::Reason::NO_ERROR { return Ok(()); }
                        return Err(io::Error::other(format!("HTTP/2 reset: {reason:?}")));
                    }
                };
                if count == 0 {
                    return send.send_data(Bytes::new(), true).map_err(io::Error::other);
                }
                let mut bytes = chunk.freeze();
                send.reserve_capacity(count);
                while !bytes.is_empty() {
                    if send.capacity() == 0 {
                        poll_fn(|cx| send.poll_capacity(cx))
                            .await
                            .ok_or_else(|| io::Error::other("HTTP/2 upload closed"))?
                            .map_err(io::Error::other)?;
                    }
                    let n = bytes.len().min(send.capacity());
                    send.send_data(bytes.split_to(n), false)
                        .map_err(io::Error::other)?;
                }
            }
        };
        let read = async {
            let response = response.await.map_err(io::Error::other)?;
            let (parts, mut recv) = response.into_parts();
            let mut body = Vec::new();
            while let Some(chunk) = recv.data().await {
                let chunk = chunk.map_err(io::Error::other)?;
                if chunk.len() > max_response_bytes - body.len() {
                    return Err(io::Error::other("HTTP/2 response exceeds byte limit"));
                }
                body.extend_from_slice(&chunk);
                recv.flow_control()
                    .release_capacity(chunk.len())
                    .map_err(io::Error::other)?;
            }
            Ok(RawHttpExchange {
                status: parts.status.as_u16(),
                headers: parts
                    .headers
                    .iter()
                    .map(|(k, v)| {
                        (
                            k.as_str().to_owned(),
                            v.as_bytes().iter().copied().map(char::from).collect(),
                        )
                    })
                    .collect(),
                body,
            })
        };
        let ((), response) = tokio::try_join!(write, read)?;
        Ok(response)
    };
    tokio::pin!(transfer);
    tokio::select! {
        result = &mut transfer => result,
        closed = connection => { closed.map_err(io::Error::other)?; transfer.await }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::Response;
    use std::time::Duration;
    use tokio::io::{AsyncWriteExt, DuplexStream, duplex};
    use tokio::sync::oneshot;
    use tokio::time::timeout;
    use tokio_rustls::{
        TlsAcceptor,
        rustls::{
            ServerConfig,
            pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
        },
    };

    #[test]
    fn resolved_address_respects_policy_before_connect() {
        let mut policy = crate::NetworkPolicy::default();
        let host = "upload.fixture.test";
        for ip in ["127.0.0.1", "169.254.169.254", "::ffff:127.0.0.1", "::1"] {
            assert!(!allowed_address(&policy, host, ip.parse().unwrap()));
        }
        policy.allowed_hosts.push(host.into());
        assert!(allowed_address(&policy, host, "::1".parse().unwrap()));
        policy.blocked_hosts.push("[::1]".into());
        assert!(!allowed_address(&policy, host, "::1".parse().unwrap()));
    }

    fn configs(alpn: bool) -> (TlsAcceptor, Arc<ClientConfig>) {
        let ca = CertificateDer::from_pem_slice(include_bytes!("../../../fixtures/tls/cert.pem"))
            .unwrap();
        let leaf =
            CertificateDer::from_pem_slice(include_bytes!("../../../fixtures/tls/upload-cert.pem"))
                .unwrap();
        let key =
            PrivateKeyDer::from_pem_slice(include_bytes!("../../../fixtures/tls/key.pem")).unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(ca).unwrap();
        let mut server = ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![leaf], key)
            .unwrap();
        if alpn {
            server.alpn_protocols = vec![b"h2".to_vec()];
        }
        (
            TlsAcceptor::from(Arc::new(server)),
            Arc::new(tls_config(roots).unwrap()),
        )
    }

    fn start(
        socket: DuplexStream,
        config: Arc<ClientConfig>,
        body: DuplexStream,
        limit: usize,
    ) -> tokio::task::JoinHandle<io::Result<RawHttpExchange>> {
        let request = Request::post("https://upload.fixture.test/echo")
            .version(Version::HTTP_2)
            .body(())
            .unwrap();
        tokio::spawn(exchange(
            socket,
            config,
            "upload.fixture.test".try_into().unwrap(),
            request,
            body,
            limit,
        ))
    }

    async fn peer(
        socket: DuplexStream,
        tls: TlsAcceptor,
    ) -> (
        h2::RecvStream,
        h2::server::SendResponse<Bytes>,
        tokio::task::JoinHandle<()>,
    ) {
        let mut conn = h2::server::Builder::new()
            .initial_window_size(1024)
            .handshake(tls.accept(socket).await.unwrap())
            .await
            .unwrap();
        let (req, resp) = conn.accept().await.unwrap().unwrap();
        assert_eq!(req.method(), "POST");
        assert_eq!(req.uri().path(), "/echo");
        let driver = tokio::spawn(async move {
            if let Some(Ok(_)) = conn.accept().await {
                panic!("unexpected request replay");
            }
        });
        (req.into_body(), resp, driver)
    }

    #[tokio::test]
    async fn sends_before_eof_and_respects_the_peer_window() {
        timeout(Duration::from_secs(5), async {
            let (client, server) = duplex(8192);
            let (mut producer, body) = duplex(1024);
            let (tls, config) = configs(true);
            let upload = start(client, config, body, 4);
            let (mut recv, mut resp, driver) = peer(server, tls).await;
            producer.write_all(b"first").await.unwrap();
            let first = recv.data().await.unwrap().unwrap();
            assert_eq!(first.as_ref(), b"first");

            let data: Vec<_> = (0..262144).map(|i| i as u8).collect();
            let rest = data.clone();
            let (done_tx, mut done_rx) = oneshot::channel();
            let writer = tokio::spawn(async move {
                producer.write_all(&rest).await.unwrap();
                producer.shutdown().await.unwrap();
                done_tx.send(()).unwrap();
            });
            // The peer has only granted 1 KiB and has not returned any credit.
            // An unbounded client could finish draining this producer already.
            assert!(
                timeout(Duration::from_millis(30), &mut done_rx)
                    .await
                    .is_err()
            );
            recv.flow_control().release_capacity(first.len()).unwrap();
            let mut received = Vec::new();
            while let Some(bytes) = recv.data().await {
                let bytes = bytes.unwrap();
                received.extend_from_slice(&bytes);
                recv.flow_control().release_capacity(bytes.len()).unwrap();
            }
            assert_eq!(received, data);
            let mut reply = resp
                .send_response(Response::builder().status(421).body(()).unwrap(), false)
                .unwrap();
            reply.send_data(Bytes::from_static(b"done"), true).unwrap();
            let result = upload.await.unwrap().unwrap();
            assert_eq!(result.status, 421);
            assert_eq!(result.body, b"done");
            writer.await.unwrap();
            driver.await.unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn cancelling_a_stalled_upload_closes_the_connection_and_body() {
        timeout(Duration::from_secs(5), async {
            let (client, server) = duplex(8192);
            let (mut producer, body) = duplex(1);
            let (tls, config) = configs(true);
            let upload = start(client, config, body, 1024);
            let (mut recv, _resp, driver) = peer(server, tls).await;
            producer.write_all(b"x").await.unwrap();
            assert_eq!(&recv.data().await.unwrap().unwrap()[..], b"x");
            upload.abort();
            assert!(upload.await.unwrap_err().is_cancelled());
            assert!(producer.write_all(b"y").await.is_err());
            assert!(recv.data().await.transpose().is_err());
            driver.await.unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn empty_body_and_response_limit() {
        for limit in [3, 2] {
            timeout(Duration::from_secs(5), async {
                let (client, server) = duplex(8192);
                let (tx, body) = duplex(16);
                drop(tx);
                let (tls, config) = configs(true);
                let upload = start(client, config, body, limit);
                let (mut recv, mut resp, driver) = peer(server, tls).await;
                while let Some(bytes) = recv.data().await {
                    assert!(bytes.unwrap().is_empty());
                }
                resp.send_response(Response::new(()), false)
                    .unwrap()
                    .send_data(Bytes::from_static(b"yes"), true)
                    .unwrap();
                let result = upload.await.unwrap();
                if limit == 3 {
                    assert_eq!(result.unwrap().body, b"yes");
                } else {
                    assert!(result.unwrap_err().to_string().contains("byte limit"));
                }
                driver.await.unwrap();
            })
            .await
            .unwrap();
        }
    }

    #[tokio::test]
    async fn tls_requires_a_trusted_name_and_h2_before_http_bytes() {
        for (name, alpn) in [("upload.fixture.test", false), ("wrong.fixture.test", true)] {
            timeout(Duration::from_secs(5), async {
                let (client, server) = duplex(8192);
                let (tls, config) = configs(alpn);
                let peer = tokio::spawn(async move {
                    if let Ok(mut tls) = tls.accept(server).await {
                        let mut byte = [0];
                        assert!(!matches!(tls.read(&mut byte).await, Ok(1)));
                    }
                });
                let error = exchange(
                    client,
                    config,
                    name.try_into().unwrap(),
                    Request::new(()),
                    tokio::io::empty(),
                    1024,
                )
                .await
                .unwrap_err();
                if !alpn {
                    assert!(error.to_string().contains("negotiate HTTP/2"));
                } else {
                    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
                }
                peer.await.unwrap();
            })
            .await
            .unwrap();
        }
    }
}
