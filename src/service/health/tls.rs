//! An opted-in remote health request gets its own one-host verifier. The
//! normal verifier still checks the handshake signature. Only an untrusted
//! issuer may be accepted, with independent name, time and usage checks.
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, Error, RootCertStore, SignatureScheme,
    client::{
        WebPkiServerVerifier,
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
        verify_server_name,
    },
    pki_types::{CertificateDer, ServerName, UnixTime},
    server::ParsedCertificate,
};
use std::sync::Arc;
use x509_parser::prelude::{ASN1Time, FromDer, X509Certificate};

#[derive(Debug)]
struct HealthVerifier {
    name: ServerName<'static>,
    standard: Arc<WebPkiServerVerifier>,
}

fn leaf_valid(der: &CertificateDer<'_>, now: UnixTime, require_self_signed: bool) -> bool {
    let Ok(([], cert)) = X509Certificate::from_der(der.as_ref()) else {
        return false;
    };
    let Ok(time) = ASN1Time::from_timestamp(now.as_secs() as i64) else {
        return false;
    };
    if !cert.validity().is_valid_at(time)
        || !cert
            .extended_key_usage()
            .is_ok_and(|u| u.is_none_or(|e| e.value.any || e.value.server_auth))
        || !cert
            .key_usage()
            .is_ok_and(|u| u.is_none_or(|e| e.value.digital_signature()))
    {
        return false;
    }
    if cert.subject() == cert.issuer() {
        return cert.verify_signature(None).is_ok();
    }
    !require_self_signed
}

impl ServerCertVerifier for HealthVerifier {
    fn verify_server_cert(
        &self,
        leaf: &CertificateDer<'_>,
        issuers: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        if name != &self.name {
            return Err(CertificateError::NotValidForName.into());
        }
        let failure = match self
            .standard
            .verify_server_cert(leaf, issuers, name, ocsp, now)
        {
            Ok(verified) => return Ok(verified),
            Err(err) => err,
        };
        let self_signed = match &failure {
            Error::InvalidCertificate(CertificateError::UnknownIssuer) => false,
            // OpenSSL's default self-signed server certificate sets CA:TRUE.
            // WebPKI reports this before it can report the missing issuer.
            Error::InvalidCertificate(CertificateError::Other(err))
                if issuers.is_empty()
                    && matches!(
                        err.0.downcast_ref::<webpki::Error>(),
                        Some(webpki::Error::CaUsedAsEndEntity)
                    ) =>
            {
                true
            }
            _ => return Err(failure),
        };
        if !leaf_valid(leaf, now, self_signed) {
            return Err(failure);
        }
        verify_server_name(&ParsedCertificate::try_from(leaf)?, name)?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.standard
            .verify_tls12_signature(message, cert, signature)
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.standard
            .verify_tls13_signature(message, cert, signature)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.standard.supported_verify_schemes()
    }
}

// Match reqwest's configured provider on all six supported native targets.
#[expect(
    deprecated,
    reason = "Rustls 0.23 deprecates its ring provider. Keep the same explicit provider as reqwest."
)]
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn verifier(name: ServerName<'static>) -> anyhow::Result<HealthVerifier> {
    let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let standard =
        WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider()).build()?;
    Ok(HealthVerifier { name, standard })
}

pub(super) fn config(host: &str) -> anyhow::Result<ClientConfig> {
    let name = ServerName::try_from(host.trim_matches(['[', ']']).to_owned())?;
    Ok(ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier(name)?))
        .with_no_client_auth())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::{
        BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair,
        date_time_ymd,
    };
    use rustls::{ServerConfig, ServerConnection, StreamOwned, pki_types::PrivatePkcs8KeyDer};
    use std::io::{BufRead, BufReader, Write};
    use tokio::net::TcpListener;

    #[test]
    fn rejects_mismatch_bad_dates_partial_wildcards_and_other_purposes() -> anyhow::Result<()> {
        let name = ServerName::try_from("a0.example.com")?;
        let checker = verifier(name.clone())?;
        let key = KeyPair::generate()?;
        let check = |cert: CertificateParams| -> anyhow::Result<bool> {
            let cert = cert.self_signed(&key)?;
            Ok(checker
                .verify_server_cert(cert.der(), &[], &name, &[], UnixTime::now())
                .is_ok())
        };
        let params = CertificateParams::new(vec!["a0.example.com".into()])?;
        assert!(check(params.clone())?);
        let mut cn = CertificateParams::default();
        cn.distinguished_name
            .push(DnType::CommonName, "a0.example.com");
        assert!(!check(cn)?);
        assert!(!check(CertificateParams::new(vec![
            "a*.example.com".into()
        ])?)?);
        assert!(!check(CertificateParams::new(vec![
            "b.example.com".into()
        ])?)?);
        let mut expired = params.clone();
        expired.not_after = date_time_ymd(2010, 1, 1);
        assert!(!check(expired)?);
        let mut future = params.clone();
        future.not_before = date_time_ymd(3000, 1, 1);
        assert!(!check(future)?);
        let mut client = params;
        client.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
        assert!(!check(client)?);
        Ok(())
    }

    #[tokio::test]
    async fn only_opted_in_health_get_accepts_a_matching_self_signed_server() -> anyhow::Result<()>
    {
        use crate::service::health::{TIMEOUT, probe, target};
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let origin = listener.local_addr()?;
        let key = KeyPair::generate()?;
        let mut params = CertificateParams::new(vec!["127.0.0.1".into()])?;
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let cert = params.self_signed(&key)?;
        let config = Arc::new(
            ServerConfig::builder_with_provider(provider())
                .with_safe_default_protocol_versions()?
                .with_no_client_auth()
                .with_single_cert(
                    vec![cert.der().clone()],
                    PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
                )?,
        );
        let mut approved = 0;
        for opted_in in [false, true, true, false] {
            let config = config.clone();
            let server = async {
                let (sock, _) = listener.accept().await?;
                let sock = sock.into_std()?;
                tokio::task::spawn_blocking(move || -> anyhow::Result<bool> {
                    sock.set_nonblocking(false)?;
                    sock.set_read_timeout(Some(TIMEOUT))?;
                    sock.set_write_timeout(Some(TIMEOUT))?;
                    let mut server = StreamOwned::new(ServerConnection::new(config)?, sock);
                    let mut reader = BufReader::new(&mut server);
                    let mut req = String::new();
                    loop {
                        match reader.read_line(&mut req) {
                            Err(_) | Ok(0) => return Ok(false),
                            _ if req.ends_with("\r\n\r\n") => break,
                            _ => {}
                        }
                    }
                    assert!(req.starts_with("GET /agent/api/health HTTP/1.1\r\n"));
                    assert!(!req.to_lowercase().contains("authorization:"));
                    assert!(!req.to_lowercase().contains("cookie:"));
                    server.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                    )?;
                    server.flush()?;
                    Ok(true)
                })
                .await?
            };
            let row = serde_json::json!({"url":format!("https://{origin}/agent/?private=1"),"allowUntrustedCertificate":opted_in});
            let target = target("remote:abc", &row).unwrap();
            let (result, received) =
                tokio::join!(probe(&target), tokio::time::timeout(TIMEOUT * 2, server));
            assert_eq!(result.is_ok(), opted_in, "{result:?}");
            approved += usize::from(received??);
        }
        assert_eq!(approved, 2);
        Ok(())
    }
}
