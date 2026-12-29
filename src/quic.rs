//! RFC 9001 compatibility tests for the provider used by the loader.
use crate::crypto::provider;
use quinn::crypto::ServerConfig as _;
use rustls::quic;
use std::sync::Arc;
fn hex(input: &str) -> Vec<u8> {
    let digits: String = input.split_whitespace().collect();
    (0..digits.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&digits[i..i + 2], 16).unwrap())
        .collect()
}
#[test]
fn rfc9001_server_initial_and_modified_tag() {
    // Published test vector from RFC 9001, Appendix A.3.
    let cid = hex("8394c8f03e515708");
    let keys = provider(true)
        .cipher_suites
        .into_iter()
        .find(|s| s.suite() == rustls::CipherSuite::TLS13_AES_128_GCM_SHA256)
        .unwrap()
        .tls13()
        .unwrap()
        .quic_suite()
        .unwrap()
        .keys(&cid, rustls::Side::Server, quic::Version::V1);
    let plain = hex(
        "02000000000600405a020000560303ee fce7f7b37ba1d1632e96677825ddf739
                       88cfc79825df566dc5430b9a045a1200 130100002e00330024001d00209d3c94
                       0d89690b84d08a60993c144eca684d10 81287c834d5311bcf32bb9da1a002b00 020304",
    );
    let header = hex("c1000000010008f067a5502a4262b50040750001");
    let expected = hex(
        "cf000000010008f067a5502a4262b500 4075c0d95a482cd0991cd25b0aac406a
                          5816b6394100f37a1c69797554780bb3 8cc5a99f5ede4cf73c3ec2493a1839b3
                          dbcba3f6ea46c5b7684df3548e7ddeb9 c3bf9c73cc3f3bded74b562bfb19fb84
                          022f8ef4cdd93795d77d06edbb7aaf2f 58891850abbdca3d20398c276456cbc4
                          2158407dd074ee",
    );
    let mut data = plain.clone();
    let tag = keys
        .local
        .packet
        .encrypt_in_place(1, &header, &mut data)
        .unwrap();
    data.extend_from_slice(tag.as_ref());
    let mut protected = header.clone();
    let (first, number) = protected.split_at_mut(18);
    keys.local
        .header
        .encrypt_in_place(&data[2..18], &mut first[0], number)
        .unwrap();
    assert_eq!([protected.as_slice(), &data].concat(), expected);
    let (first, number) = protected.split_at_mut(18);
    keys.local
        .header
        .decrypt_in_place(&data[2..18], &mut first[0], number)
        .unwrap();
    assert_eq!(protected, header);
    let mut altered = data.clone();
    *altered.last_mut().unwrap() ^= 1;
    assert!(
        keys.local
            .packet
            .decrypt_in_place(1, &header, &mut altered)
            .is_err()
    );
    assert_eq!(
        keys.local
            .packet
            .decrypt_in_place(1, &header, &mut data)
            .unwrap(),
        plain
    );
}
#[test]
fn rfc9001_retry_packet() {
    // Published test vector from RFC 9001, Appendix A.4.
    let cid = quinn::ConnectionId::new(&hex("8394c8f03e515708"));
    let (der, key) = crate::transport_tests::fixture("127.0.0.1");
    let tls = rustls::ServerConfig::builder_with_provider(Arc::new(provider(true)))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![der], key.into())
        .unwrap();
    let cfg = quinn::crypto::rustls::QuicServerConfig::try_from(tls).unwrap();
    let packet = hex("ff000000010008f067a5502a4262b574 6f6b656e04a265ba2eff4d829058fb3f 0f2496ba");
    assert_eq!(cfg.retry_tag(1, &cid, &packet[..20]), packet[20..]);
}
