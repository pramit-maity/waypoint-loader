//! Two providers, one explicit rustls configuration per transport. No global
//! provider installation, TLS downgrade, or retry with different cryptography.
use crate::LoadError;
use rustls::{
    CipherSuite, ClientConfig, RootCertStore,
    crypto::{CryptoProvider, aws_lc_rs},
};
use std::sync::Arc;

pub(crate) fn roots() -> Result<RootCertStore, LoadError> {
    let native = rustls_native_certs::load_native_certs();
    let mut roots = RootCertStore::empty();
    let (count, _) = roots.add_parsable_certificates(native.certs);
    if count == 0 {
        return Err(LoadError::NoRoots);
    }
    Ok(roots)
}

/// Use complete, unmodified suites. Keep AWS-LC's ordering, key exchange,
/// certificate signature verification and key provider. The RustCrypto
/// random source delegates to the operating system on both transports.
pub(crate) fn provider(quic: bool) -> CryptoProvider {
    let mut mixed = aws_lc_rs::default_provider();
    mixed.secure_random = rustls_rustcrypto::provider().secure_random;
    if quic {
        // RustCrypto's suites do not implement QUIC packet protection.
        mixed
            .cipher_suites
            .retain(|suite| suite.tls13().and_then(|s| s.quic_suite()).is_some());
    } else {
        use rustls_rustcrypto as rc;
        for suite in &mut mixed.cipher_suites {
            *suite = match suite.suite() {
                CipherSuite::TLS13_CHACHA20_POLY1305_SHA256 => rc::TLS13_CHACHA20_POLY1305_SHA256,
                CipherSuite::TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256 => {
                    rc::TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256
                }
                CipherSuite::TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256 => {
                    rc::TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256
                }
                _ => *suite,
            };
        }
    }
    mixed
}

pub(crate) fn client(roots: RootCertStore, quic: bool) -> Result<ClientConfig, LoadError> {
    let (versions, alpn) = if quic {
        (&[&rustls::version::TLS13][..], vec![b"h3".to_vec()])
    } else {
        (
            rustls::DEFAULT_VERSIONS,
            vec![b"h2".to_vec(), b"http/1.1".to_vec()],
        )
    };
    let mut tls = ClientConfig::builder_with_provider(Arc::new(provider(quic)))
        .with_protocol_versions(versions)
        .map_err(LoadError::TlsConfig)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    tls.alpn_protocols = alpn;
    Ok(tls)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::{NamedGroup, SignatureScheme};

    #[test]
    fn x25519_invalid_peer_is_rejected() {
        let p = provider(false);
        let kx = p
            .kx_groups
            .iter()
            .find(|group| group.name() == NamedGroup::X25519)
            .unwrap();
        for input in [&[0u8; 32][..], &[1u8; 31][..]] {
            assert!(kx.start().unwrap().complete(input).is_err());
        }
    }

    #[test]
    fn p521_rejects_altered_messages_and_invalid_signatures() {
        use p521::ecdsa::{Signature, SigningKey, signature::Signer};
        let key = SigningKey::from_slice(&[1u8; 66]).unwrap();
        let public = key.verifying_key().to_sec1_point(false);
        let sig: Signature = key.sign(b"test only");
        let der = sig.to_der();
        for quic in [false, true] {
            let p = provider(quic);
            let alg = p
                .signature_verification_algorithms
                .mapping
                .iter()
                .find(|(scheme, _)| *scheme == SignatureScheme::ECDSA_NISTP521_SHA512)
                .unwrap()
                .1[0];
            alg.verify_signature(public.as_ref(), b"test only", der.as_bytes())
                .unwrap();
            assert!(
                alg.verify_signature(public.as_ref(), b"test edit", der.as_bytes())
                    .is_err()
            );
            assert!(
                alg.verify_signature(public.as_ref(), b"test only", &[0, 1])
                    .is_err()
            );
        }
    }

    #[test]
    fn tcp_uses_rustcrypto_chacha_and_native_aes_in_the_default_order() {
        let mixed = provider(false);
        let native = aws_lc_rs::default_provider();
        assert_eq!(mixed.cipher_suites.len(), native.cipher_suites.len());
        let mut chacha = 0;
        for (a, b) in mixed.cipher_suites.iter().zip(&native.cipher_suites) {
            assert_eq!(a.suite(), b.suite());
            let replaced = matches!(
                a.suite(),
                CipherSuite::TLS13_CHACHA20_POLY1305_SHA256
                    | CipherSuite::TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256
                    | CipherSuite::TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256
            );
            if replaced {
                chacha += 1;
            }
            use rustls::SupportedCipherSuite::*;
            let same = match (a, b) {
                (Tls12(x), Tls12(y)) => std::ptr::eq(*x, *y),
                (Tls13(x), Tls13(y)) => std::ptr::eq(*x, *y),
                _ => panic!("changed protocol version"),
            };
            assert_eq!(same, !replaced);
        }
        assert_eq!(chacha, 3);
    }

    #[test]
    fn quic_has_three_packet_protection_suites_and_no_tls12() {
        let p = provider(true);
        assert_eq!(p.cipher_suites.len(), 3);
        for id in [
            CipherSuite::TLS13_AES_128_GCM_SHA256,
            CipherSuite::TLS13_AES_256_GCM_SHA384,
            CipherSuite::TLS13_CHACHA20_POLY1305_SHA256,
        ] {
            let suite = p.cipher_suites.iter().find(|s| s.suite() == id).unwrap();
            assert!(suite.tls13().unwrap().quic_suite().is_some());
        }
    }
}
