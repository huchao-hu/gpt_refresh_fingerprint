use base64::{engine::general_purpose::STANDARD, Engine};
use minisign_verify::{PublicKey, Signature};
use std::{env, fs};

fn decode(text: &str) -> String {
    String::from_utf8(STANDARD.decode(text.trim()).unwrap()).unwrap()
}

#[test]
#[ignore = "run in release CI after signing the setup file"]
fn validate_signed_setup() {
    let file = env::var("AEGIS_VERIFY_FILE").unwrap();
    let key = PublicKey::decode(&decode(&env::var("AEGIS_UPDATE_PUBLIC_KEY").unwrap())).unwrap();
    let sig =
        Signature::decode(&decode(&fs::read_to_string(format!("{file}.sig")).unwrap())).unwrap();
    key.verify(&fs::read(file).unwrap(), &sig, true).unwrap();
    let version = sig
        .trusted_comment()
        .split('\t')
        .find_map(|s| s.strip_prefix("version:"));
    assert_eq!(version, Some(env!("CARGO_PKG_VERSION")));
}
