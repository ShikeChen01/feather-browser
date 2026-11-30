//! FIPS 180-4 example vectors (NIST CSRC "Examples with Intermediate Values"),
//! streaming against one-shot, duplication and the random generator.

use feather_wincrypto::{
    Algorithm, Hasher, digest, digest_into, random_bytes, sha1, sha256, sha384, sha512,
};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

const MSG_448: &[u8] = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
const MSG_896: &[u8] = b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu";

#[test]
fn sha1_vectors() {
    assert_eq!(
        hex(&sha1(b"").unwrap()),
        "da39a3ee5e6b4b0d3255bfef95601890afd80709"
    );
    assert_eq!(
        hex(&sha1(b"abc").unwrap()),
        "a9993e364706816aba3e25717850c26c9cd0d89d"
    );
    assert_eq!(
        hex(&sha1(MSG_448).unwrap()),
        "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
    );
}

#[test]
fn sha256_vectors() {
    assert_eq!(
        hex(&sha256(b"").unwrap()),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        hex(&sha256(b"abc").unwrap()),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        hex(&sha256(MSG_448).unwrap()),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
}

#[test]
fn sha384_vectors() {
    assert_eq!(
        hex(&sha384(b"abc").unwrap()),
        "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7"
    );
    assert_eq!(
        hex(&sha384(MSG_896).unwrap()),
        "09330c33f71147e83d192fc782cd1b4753111b173b3b05d22fa08086e3b0f712fcc7c71a557e2db966c3e9fa91746039"
    );
}

#[test]
fn sha512_vectors() {
    assert_eq!(
        hex(&sha512(b"abc").unwrap()),
        "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
    );
    assert_eq!(
        hex(&sha512(MSG_896).unwrap()),
        "8e959b75dae313da8cf4f72814fc143f8f7779c6eb9f7fa17299aeadb6889018501d289e4900f7e4331b99dec4b5433ac7d329eeb6dd26545e96e55b874be909"
    );
}

#[test]
fn million_a_streamed_matches_one_shot() {
    let data = vec![b'a'; 1_000_000];
    let one_shot = sha256(&data).unwrap();
    assert_eq!(
        hex(&one_shot),
        "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
    );
    let mut h = Hasher::new(Algorithm::Sha256).unwrap();
    for chunk in data.chunks(997) {
        h.update(chunk).unwrap();
    }
    assert_eq!(h.finish().unwrap(), one_shot.to_vec());
}

#[test]
fn clone_mid_stream_is_independent() {
    for alg in [
        Algorithm::Sha1,
        Algorithm::Sha256,
        Algorithm::Sha384,
        Algorithm::Sha512,
    ] {
        let mut h = Hasher::new(alg).unwrap();
        h.update(b"ab").unwrap();
        let mut copy = h.try_clone().unwrap();
        h.update(b"c").unwrap();
        copy.update(b"x").unwrap();
        assert_eq!(h.finish().unwrap(), digest(alg, b"abc").unwrap());
        assert_eq!(copy.finish().unwrap(), digest(alg, b"abx").unwrap());
    }
}

#[test]
fn wrong_output_length_is_an_error() {
    let mut short = [0u8; 31];
    assert!(digest_into(Algorithm::Sha256, b"abc", &mut short).is_err());
    let h = Hasher::new(Algorithm::Sha512).unwrap();
    let mut out = [0u8; 32];
    assert!(h.finish_into(&mut out).is_err());
}

#[test]
fn random_bytes_fill_and_differ() {
    let mut a = [0u8; 32];
    let mut b = [0u8; 32];
    random_bytes(&mut a).unwrap();
    random_bytes(&mut b).unwrap();
    assert_ne!(a, b);
    assert_ne!(a, [0u8; 32]);
    random_bytes(&mut []).unwrap();
}

#[test]
fn hasher_is_send_and_sync() {
    fn check<T: Send + Sync>() {}
    check::<Hasher>();
}
