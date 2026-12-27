//! TLS 1.3 on every byte, with certificates from both sides.
//!
//! There is no certificate authority here. The handshake proves the other side
//! holds the key for the certificate it showed; `engine` then checks that
//! certificate's id against the paired list before anything else happens.

use crate::identity::{id_of, DeviceId, Identity};
use rustls::{
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{ring, verify_tls13_signature, CryptoProvider},
    pki_types::{CertificateDer, ServerName, UnixTime},
    server::danger::{ClientCertVerified, ClientCertVerifier},
    CertificateError, ClientConfig, DigitallySignedStruct, DistinguishedName, Error, ServerConfig, SignatureScheme,
};
use std::{io, sync::Arc, time::Duration};
use tokio::net::TcpStream;
use tokio_rustls::{TlsAcceptor, TlsConnector, TlsStream};

#[allow(deprecated)] // ring builds for every target here without extra tools.
fn provider() -> Arc<CryptoProvider> {
    let mut p = ring::default_provider();
    // AES-128 first: both ends have AES in hardware and it is the fastest one.
    p.cipher_suites = vec![
        ring::cipher_suite::TLS13_AES_128_GCM_SHA256,
        ring::cipher_suite::TLS13_CHACHA20_POLY1305_SHA256,
        ring::cipher_suite::TLS13_AES_256_GCM_SHA384,
    ];
    Arc::new(p)
}

#[derive(Debug)]
struct ProofOnly {
    p: Arc<CryptoProvider>,
    /// When set, only this device is accepted (used when dialing).
    pin: Option<DeviceId>,
}

impl ProofOnly {
    fn check(&self, cert: &CertificateDer) -> Result<(), Error> {
        match &self.pin {
            Some(id) if *id != id_of(cert) => {
                Err(Error::InvalidCertificate(CertificateError::ApplicationVerificationFailure))
            }
            _ => Ok(()),
        }
    }
    fn sig(&self, m: &[u8], c: &CertificateDer, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(m, c, d, &self.p.signature_verification_algorithms)
    }
}

impl ServerCertVerifier for ProofOnly {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer,
        _: &[CertificateDer],
        _: &ServerName,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        self.check(cert).map(|_| ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(Error::General("TLS 1.3 only".into()))
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.sig(m, c, d)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.p.signature_verification_algorithms.supported_schemes()
    }
}

impl ClientCertVerifier for ProofOnly {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }
    fn verify_client_cert(
        &self,
        cert: &CertificateDer,
        _: &[CertificateDer],
        _: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        self.check(cert).map(|_| ClientCertVerified::assertion())
    }
    fn client_auth_mandatory(&self) -> bool {
        true
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(Error::General("TLS 1.3 only".into()))
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.sig(m, c, d)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.p.signature_verification_algorithms.supported_schemes()
    }
}

pub type Stream = TlsStream<TcpStream>;

#[derive(Clone)]
pub struct Tls {
    id: Arc<Identity>,
    p: Arc<CryptoProvider>,
    server: Arc<ServerConfig>,
}

const HANDSHAKE: Duration = Duration::from_secs(8);

impl Tls {
    pub fn new(id: Arc<Identity>) -> io::Result<Self> {
        let p = provider();
        let mut server = ServerConfig::builder_with_provider(p.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(io::Error::other)?
            .with_client_cert_verifier(Arc::new(ProofOnly { p: p.clone(), pin: None }))
            .with_single_cert(vec![id.cert.clone()], id.key())
            .map_err(io::Error::other)?;
        server.send_tls13_tickets = 0;
        Ok(Self { id, p, server: Arc::new(server) })
    }

    pub async fn accept(&self, tcp: TcpStream) -> io::Result<(Stream, DeviceId)> {
        let _ = tcp.set_nodelay(true);
        let s = tokio::time::timeout(HANDSHAKE, TlsAcceptor::from(self.server.clone()).accept(tcp)).await??;
        let id = peer_id(s.get_ref().1.peer_certificates())?;
        Ok((s.into(), id))
    }

    /// `pin`: the only device to accept. None is used for typed-code pairing only.
    pub async fn connect(&self, tcp: TcpStream, pin: Option<&str>) -> io::Result<(Stream, DeviceId)> {
        let _ = tcp.set_nodelay(true);
        let mut c = ClientConfig::builder_with_provider(self.p.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(io::Error::other)?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(ProofOnly { p: self.p.clone(), pin: pin.map(Into::into) }))
            .with_client_auth_cert(vec![self.id.cert.clone()], self.id.key())
            .map_err(io::Error::other)?;
        c.resumption = rustls::client::Resumption::disabled();
        c.enable_sni = false;
        let name = ServerName::try_from("device").unwrap();
        let s = tokio::time::timeout(HANDSHAKE, TlsConnector::from(Arc::new(c)).connect(name, tcp)).await??;
        let id = peer_id(s.get_ref().1.peer_certificates())?;
        Ok((s.into(), id))
    }
}

fn peer_id(certs: Option<&[CertificateDer]>) -> io::Result<DeviceId> {
    certs.and_then(|c| c.first()).map(|c| id_of(c)).ok_or_else(|| io::Error::other("no certificate"))
}
