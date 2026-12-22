//! Release-only tool. Verify both the artifact and the version signed by the Tauri CLI.
use base64::{engine::general_purpose::STANDARD, Engine};
use minisign_verify::{PublicKey, Signature};
use std::{env, error::Error, fs};

fn decode(text: &str) -> Result<String, Box<dyn Error>> {
    Ok(String::from_utf8(STANDARD.decode(text.trim())?)?)
}

fn main() -> Result<(), Box<dyn Error>> {
    let file = env::args().nth(1).ok_or("请指定安装包路径")?;
    let expected = env::var("VERSION")?;
    let key = PublicKey::decode(&decode(&env::var("AEGIS_UPDATE_PUBLIC_KEY")?)?)?;
    let sig = Signature::decode(&decode(&fs::read_to_string(format!("{file}.sig"))?)?)?;
    key.verify(&fs::read(&file)?, &sig, true)
        .map_err(|_| "安装包验签失败，请确认公钥与签名私钥配对")?;
    let version = sig
        .trusted_comment()
        .split('\t')
        .find_map(|s| s.strip_prefix("version:"));
    if version != Some(expected.as_str()) {
        return Err("签名中的版本与发布版本不一致".into());
    }
    println!("v{expected} 安装包验签通过");
    Ok(())
}
