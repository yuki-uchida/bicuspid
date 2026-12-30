//! Looks at a public name the way a client does: DNS, then TLS on the TCP port.
//! What also speaks QUIC serves the same certificate there.

use std::{
    collections::BTreeMap,
    net::{SocketAddr, TcpStream, ToSocketAddrs},
    sync::{Arc, mpsc},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use rustls::{ClientConfig, ClientConnection, pki_types::ServerName};
use rustls_platform_verifier::BuilderVerifierExt;

use crate::{
    live::{Endpoint, Fetched},
    topology::host_of,
};

const TIMEOUT: Duration = Duration::from_secs(4);

pub fn probe_all(hosts: Vec<String>) -> BTreeMap<String, Fetched<Endpoint>> {
    std::thread::scope(|scope| {
        let probes: Vec<_> = hosts
            .into_iter()
            .map(|host| {
                let probe = {
                    let host = host.clone();
                    scope.spawn(move || probe(&host))
                };
                (host, probe)
            })
            .collect();
        probes
            .into_iter()
            .map(|(host, probe)| {
                let result = probe
                    .join()
                    .unwrap_or_else(|_| Err(anyhow!("確認中に異常終了しました")));
                (host, Fetched::from_result(result))
            })
            .collect()
    })
}

fn probe(host_port: &str) -> Result<Endpoint> {
    let host = host_of(host_port).to_owned();
    let port: u16 = host_port
        .rsplit_once(':')
        .and_then(|(_, port)| port.parse().ok())
        .unwrap_or(443);
    let sockets = resolve(host.clone(), port)?;
    Ok(Endpoint {
        addresses: sockets.iter().map(SocketAddr::ip).collect(),
        tls: Fetched::from_result(handshake(&host, &sockets)),
    })
}

/// The resolver has no deadline of its own.
fn resolve(host: String, port: u16) -> Result<Vec<SocketAddr>> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send((host.as_str(), port).to_socket_addrs().map(Vec::from_iter));
    });
    let sockets = receiver
        .recv_timeout(TIMEOUT)
        .map_err(|_| anyhow!("DNS の応答がありません"))?
        .map_err(|_| anyhow!("DNS に登録がありません"))?;
    if sockets.is_empty() {
        bail!("DNS に登録がありません");
    }
    Ok(sockets)
}

fn handshake(host: &str, sockets: &[SocketAddr]) -> Result<()> {
    let mut stream = sockets
        .iter()
        .find_map(|socket| TcpStream::connect_timeout(socket, TIMEOUT).ok())
        .context("TCP で接続できません")?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_platform_verifier()?
        .with_no_client_auth();
    let name = ServerName::try_from(host.to_owned()).context("ホスト名の形が正しくありません")?;
    let mut connection = ClientConnection::new(Arc::new(config), name)?;
    while connection.is_handshaking() {
        connection.complete_io(&mut stream).map_err(|error| {
            match error
                .get_ref()
                .and_then(|inner| inner.downcast_ref::<rustls::Error>())
            {
                Some(rustls::Error::InvalidCertificate(reason)) => certificate_error(reason),
                _ => anyhow!("TLS で接続できません: {error}"),
            }
        })?;
    }
    Ok(())
}

fn certificate_error(reason: &rustls::CertificateError) -> anyhow::Error {
    use rustls::CertificateError::{
        Expired, ExpiredContext, NotValidForName, NotValidForNameContext, UnknownIssuer,
    };
    match reason {
        NotValidForName | NotValidForNameContext { .. } => anyhow!("証明書にこの名前がありません"),
        Expired | ExpiredContext { .. } => anyhow!("証明書の期限が切れています"),
        UnknownIssuer => anyhow!("証明書の発行元を信頼できません"),
        other => anyhow!("証明書が正しくありません: {other}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_without_dns_says_so() {
        let error = probe("relay.invalid:443").unwrap_err().to_string();
        assert!(error.contains("DNS"), "{error}");
    }

    #[test]
    fn a_port_that_does_not_speak_tls_is_not_trusted() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || drop(listener.accept()));
        let endpoint = probe(&format!("127.0.0.1:{port}")).unwrap();
        assert_eq!(
            endpoint.addresses,
            ["127.0.0.1".parse::<std::net::IpAddr>().unwrap()]
        );
        assert!(endpoint.tls.known().is_none());
    }
}
