//! Connection, TLS, and the read-only session (spec 10, section 3).

use anyhow::{Context, Result};
use postgres::config::SslMode;
use postgres::Client;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use std::sync::Arc;
use tokio_postgres_rustls::MakeRustlsConnect;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TlsMode {
    Disable,
    /// TLS if the server has it. No certificate check (as libpq).
    Prefer,
    /// TLS. No certificate check (as libpq).
    Require,
    /// TLS. The certificate must chain to a trusted root and match the host name.
    VerifyFull,
}

impl std::str::FromStr for TlsMode {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        Ok(match s {
            "disable" => TlsMode::Disable,
            "prefer" => TlsMode::Prefer,
            "require" => TlsMode::Require,
            "verify-full" => TlsMode::VerifyFull,
            _ => anyhow::bail!("unknown TLS mode {s}"),
        })
    }
}

pub struct ConnOpts {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub dbname: String,
    pub tls: TlsMode,
    /// Extra trusted CA certificates (PEM), for `verify-full` with a private CA.
    pub ca_file: Option<String>,
    /// The session time zone (IANA name). Tabellica uses the time zone of the PC.
    pub time_zone: String,
}

pub fn tls_connector(o: &ConnOpts) -> Result<MakeRustlsConnect> {
    // `ring` builds without cmake or NASM. rustls marks it deprecated (no post-quantum key exchange).
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = ClientConfig::builder_with_provider(provider.clone()).with_safe_default_protocol_versions()?;
    let config = match o.tls {
        TlsMode::VerifyFull => {
            let mut roots = RootCertStore::empty();
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            if let Some(path) = &o.ca_file {
                for cert in CertificateDer::pem_file_iter(path).context("read the CA file")? {
                    roots.add(cert?)?;
                }
            }
            builder.with_root_certificates(roots).with_no_client_auth()
        }
        _ => builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(NoVerify(provider)))
            .with_no_client_auth(),
    };
    Ok(MakeRustlsConnect::new(config))
}

pub fn connect(o: &ConnOpts) -> Result<Client> {
    let mut cfg = postgres::Config::new();
    cfg.host(&o.host)
        .port(o.port)
        .user(&o.user)
        .password(&o.password)
        .dbname(&o.dbname)
        .application_name("Tabellica")
        .connect_timeout(std::time::Duration::from_secs(10))
        .ssl_mode(match o.tls {
            TlsMode::Disable => SslMode::Disable,
            TlsMode::Prefer => SslMode::Prefer,
            TlsMode::Require | TlsMode::VerifyFull => SslMode::Require,
        });
    // Startup options: the session is read-only from the first statement, and the text output is
    // the same on every server.
    cfg.options(&format!(
        "-c default_transaction_read_only=on -c DateStyle=ISO -c IntervalStyle=postgres \
         -c bytea_output=hex -c extra_float_digits=3 -c TimeZone={}",
        o.time_zone
    ));
    let client = cfg.connect(tls_connector(o)?)?;
    Ok(client)
}

/// `require` and `prefer` do not check the certificate, as in libpq.
#[derive(Debug)]
struct NoVerify(Arc<rustls::crypto::CryptoProvider>);

impl ServerCertVerifier for NoVerify {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}
