//! 对齐 qq-code AppleSrpClient 的登录协议。使用 RustCrypto 定长整数和 PBKDF2，密码不出本机。
use crate::Result;
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use crypto_bigint::{
    const_residue, impl_modulus, modular::constant_mod::ResidueParams, Encoding, U2048, U256, U512,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

impl_modulus!(Group, U2048, "AC6BDB41324A9A9BF166DE5E1389582FAF72B6651987EE07FC3192943DB56050A37329CBB4A099ED8193E0757767A13DD52312AB4B03310DCD7F48A9DA04FD50E8083969EDB767B0CF6095179A163AB3661A05FBD5FAAAE82918A9962F0B93B855F97993EC975EEAA80D740ADBF4FF747359D041D5C33EA71D281E446B14773BCA97B43A23FB801676BD207A436C6481F1D2B9078717461A5B9D32E688F87748544523B524B0D57D5EA77A2775D2ECFA032CFBDBF52FB3786160279004E57AE6AF874E7303CE53299CCC041C7BC308D82A5698F3A8D0C38271AE35F8E9DBFBB694B5C803D89F7AE435DE236D525F54759B65E372FCD68EF20FA7111F9E4AFF73");
const BAD: &str = "Apple 登录参数无效，已停止验证";

pub(super) struct Exchange {
    secret: Zeroizing<U256>,
    public: [u8; 256],
}

#[derive(Deserialize)]
pub(super) struct Challenge {
    protocol: String,
    salt: String,
    b: String,
    iteration: u32,
    pub c: String,
}

fn hash(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Sha256::new();
    for part in parts {
        h.update(part);
    }
    h.finalize().into()
}

impl Exchange {
    pub fn new() -> Result<Self> {
        let mut bytes = Zeroizing::new([0u8; 32]);
        getrandom::fill(&mut *bytes).map_err(|_| BAD)?;
        Ok(Self::from_secret(&bytes))
    }
    fn from_secret(bytes: &[u8; 32]) -> Self {
        let secret = Zeroizing::new(U256::from_be_slice(bytes));
        let g = U2048::from_u8(2);
        let generator = const_residue!(g, Group);
        let public = generator.pow(&secret).retrieve().to_be_bytes();
        Self { secret, public }
    }
    pub fn public(&self) -> String {
        B64.encode(self.public)
    }
    pub fn respond(
        &self,
        username: &str,
        password: &str,
        c: &Challenge,
    ) -> Result<(String, String)> {
        let b = B64.decode(&c.b).map_err(|_| BAD)?;
        let salt = B64.decode(&c.salt).map_err(|_| BAD)?;
        if !(1..=1_000_000).contains(&c.iteration)
            || !(1..=128).contains(&salt.len())
            || c.c.is_empty()
            || c.c.len() > 4096
        {
            return Err(BAD.into());
        }
        let digest = Zeroizing::new(hash(&[password.as_bytes()]));
        let input = Zeroizing::new(match c.protocol.as_str() {
            "s2k" => digest.to_vec(),
            "s2k_fo" => hex::encode(digest.as_slice()).into_bytes(),
            _ => return Err(BAD.into()),
        });
        let key = Zeroizing::new(pbkdf2::pbkdf2_hmac_array::<pbkdf2::sha2::Sha256, 32>(
            &input,
            &salt,
            c.iteration,
        ));
        self.proofs(username, &key, &salt, &b)
    }
    fn proofs(
        &self,
        username: &str,
        key: &[u8; 32],
        salt: &[u8],
        server: &[u8],
    ) -> Result<(String, String)> {
        if server.is_empty() || server.len() > 256 {
            return Err(BAD.into());
        }
        let mut padded = [0u8; 256];
        padded[256 - server.len()..].copy_from_slice(server);
        let b = U2048::from_be_slice(&padded);
        if b == U2048::ZERO || b >= Group::MODULUS {
            return Err(BAD.into());
        }
        let n = Group::MODULUS.to_be_bytes();
        let g = U2048::from_u8(2);
        let x = Zeroizing::new(U256::from_be_slice(&hash(&[salt, &hash(&[b":", key])])));
        let k: U2048 = U256::from_be_slice(&hash(&[&n, &g.to_be_bytes()])).resize();
        let u = U256::from_be_slice(&hash(&[&self.public, &padded]));
        if u == U256::ZERO {
            return Err(BAD.into());
        }
        let base =
            const_residue!(b, Group) - const_residue!(k, Group) * const_residue!(g, Group).pow(&x);
        let product: U512 = u.mul(&x);
        let exponent = Zeroizing::new(product.wrapping_add(&self.secret.resize()));
        let shared = Zeroizing::new(base.pow(&exponent).retrieve().to_be_bytes());
        let session = Zeroizing::new(hash(&[&*shared]));
        let mut xor = hash(&[&n]);
        for (a, b) in xor.iter_mut().zip(hash(&[&g.to_be_bytes()])) {
            *a ^= b
        }
        let m1 = hash(&[
            &xor,
            &hash(&[username.as_bytes()]),
            salt,
            &self.public,
            server,
            &*session,
        ]);
        let m2 = hash(&[&self.public, &m1, &*session]);
        Ok((B64.encode(m1), B64.encode(m2)))
    }
}

#[test]
fn matches_qq_code_apple_srp_client_fixture() {
    let client = Exchange::from_secret(&std::array::from_fn(|i| i as u8 + 1));
    let key = std::array::from_fn(|i| 32 - i as u8);
    let salt: Vec<u8> = (0..16).collect();
    let (m1, m2) = client
        .proofs("user@example.com", &key, &salt, &[2; 256])
        .unwrap();
    assert_eq!(m1, "vplmfNGoSKmbzsu8tVWFCerxD3vpsIBuNO5gdkL5Nsk=");
    assert_eq!(m2, "LlTsrz7CXOI62O/Z4L6ya4tTrX3llvXrrMlFMI1GX24=");
    for bad in [&[0; 256][..], &Group::MODULUS.to_be_bytes(), &[1; 257]] {
        assert!(client.proofs("user", &key, &salt, bad).is_err());
    }
}
