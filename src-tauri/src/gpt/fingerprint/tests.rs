use super::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

/// 摘要由直接编译 qq-code 的 BrowserFingerprintPool.java 后枚举生成。
#[test]
fn every_device_profile_matches_the_qq_code_pool() {
    let mut rows = BTreeSet::new();
    let mut add = |picks| {
        let f = Fingerprint::from_picks(picks).unwrap();
        rows.insert(
            [
                f.name,
                f.impersonate,
                f.user_agent,
                f.sec_ch_ua,
                f.sec_ch_ua_mobile,
                f.sec_ch_ua_platform,
                f.viewport_width.to_string(),
                f.viewport_height.to_string(),
                f.locale.clone(),
                f.timezone,
                format!("{},en;q=0.9", f.locale),
            ]
            .join("|"),
        );
    };
    for version in 0..5 {
        for os in 0..2 {
            for locale in 0..6 {
                for viewport in 0..8 {
                    add([0, version, os, locale, viewport, 0]);
                }
            }
        }
    }
    for device in 0..6 {
        for locale in 0..3 {
            for os in 0..5 {
                add([60, device, locale, os, 0, 0]);
            }
        }
    }
    for version in 0..2 {
        for device in 0..8 {
            for locale in 0..4 {
                add([85, device, locale, version, 0, 0]);
            }
        }
    }
    assert_eq!(rows.len(), 634);
    let canonical = rows.into_iter().collect::<Vec<_>>().join("\n");
    assert_eq!(
        hex::encode(Sha256::digest(canonical.as_bytes())),
        "5108850aaeb0406c44a16b62d9ca93446692844b9b12f1af6528f5e46902b977"
    );
}
