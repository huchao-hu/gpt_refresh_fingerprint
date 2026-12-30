//! qq-code BrowserFingerprintPool 的设备与区域参数。
use super::R;
use serde::{Deserialize, Serialize};

#[cfg(test)]
#[path = "fingerprint/tests.rs"]
mod tests;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Fingerprint {
    pub name: String,
    pub impersonate: String,
    pub user_agent: String,
    pub sec_ch_ua: String,
    pub sec_ch_ua_mobile: String,
    pub sec_ch_ua_platform: String,
    pub locale: String,
    pub timezone: String,
    pub viewport_width: u32,
    pub viewport_height: u32,
}

impl Default for Fingerprint {
    fn default() -> Self {
        // qq-code BrowserFingerprintPool 的 Chrome 146 Windows 档案。
        Self {
            name: "chrome146_windows".into(),
            impersonate: "chrome146".into(),
            user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/146.0.0.0 Safari/537.36".into(),
            sec_ch_ua: "\"Chromium\";v=\"146\", \"Google Chrome\";v=\"146\", \"Not/A)Brand\";v=\"99\"".into(),
            sec_ch_ua_mobile: "?0".into(),
            sec_ch_ua_platform: "\"Windows\"".into(),
            locale: "en-US".into(),
            timezone: "America/New_York".into(),
            viewport_width: 1920,
            viewport_height: 1080,
        }
    }
}

impl Fingerprint {
    /// 与 qq-code BrowserFingerprintPool 相同的设备、区域和版本分布。
    pub fn random() -> R<Self> {
        let mut choices = [0_u8; 24];
        getrandom::fill(&mut choices).map_err(|_| "无法生成登录指纹")?;
        let picks = std::array::from_fn(|n| {
            let bytes: [u8; 4] = choices[n * 4..n * 4 + 4].try_into().expect("fixed bytes");
            u32::from_le_bytes(bytes)
        });
        Self::from_picks(picks)
    }

    fn from_picks(picks: [u32; 6]) -> R<Self> {
        let index = |n: usize, size: usize| picks[n] as usize % size;
        let roll = index(0, 100);
        if roll < 60 {
            let version = [124, 131, 136, 145, 146][index(1, 5)];
            let windows = index(2, 2) == 0;
            let (locale, timezone) = [
                ("en-US", "America/New_York"),
                ("en-US", "America/Chicago"),
                ("en-US", "America/Los_Angeles"),
                ("en-GB", "Europe/London"),
                ("en-CA", "America/Toronto"),
                ("en-AU", "Australia/Sydney"),
            ][index(3, 6)];
            let (width, height) = [
                (1920, 1080),
                (1366, 768),
                (1440, 900),
                (1536, 864),
                (1280, 720),
                (1512, 982),
                (1680, 1050),
                (2560, 1440),
            ][index(4, 8)];
            let platform = if windows { "Windows" } else { "macOS" };
            let os = if windows {
                "Windows NT 10.0; Win64; x64"
            } else {
                "Macintosh; Intel Mac OS X 10_15_7"
            };
            return Ok(Self {
                name: format!("chrome{version}_{}", platform.to_lowercase()),
                impersonate: format!("chrome{version}"),
                user_agent: format!("Mozilla/5.0 ({os}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{version}.0.0.0 Safari/537.36"),
                sec_ch_ua: format!("\"Chromium\";v=\"{version}\", \"Google Chrome\";v=\"{version}\", \"Not/A)Brand\";v=\"99\""),
                sec_ch_ua_mobile: "?0".into(),
                sec_ch_ua_platform: format!("\"{platform}\""),
                locale: locale.into(),
                timezone: timezone.into(),
                viewport_width: width,
                viewport_height: height,
            });
        }
        if roll < 85 {
            let (device, width, height) = [
                ("SM-G973F", 412, 869),
                ("SM-G998B", 412, 915),
                ("Pixel 5", 393, 851),
                ("Pixel 7 Pro", 412, 915),
                ("SM-S908U", 412, 915),
                ("2210132G", 393, 873),
            ][index(1, 6)];
            let (locale, timezone) = [
                ("en-US", "America/New_York"),
                ("en-GB", "Europe/London"),
                ("en-CA", "America/Toronto"),
            ][index(2, 3)];
            let android = ["10", "11", "12", "13", "14"][index(3, 5)];
            return Ok(Self {
                name: format!("chrome131_android_{}", device.to_lowercase().replace(' ', "_")),
                impersonate: "chrome131_android".into(),
                user_agent: format!("Mozilla/5.0 (Linux; Android {android}; {device}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36"),
                sec_ch_ua: "\"Chromium\";v=\"131\", \"Google Chrome\";v=\"131\", \"Not/A)Brand\";v=\"99\"".into(),
                sec_ch_ua_mobile: "?1".into(),
                sec_ch_ua_platform: "\"Android\"".into(),
                locale: locale.into(),
                timezone: timezone.into(),
                viewport_width: width,
                viewport_height: height,
            });
        }
        let (device, width, height) = [
            ("iPhone14,2", 390, 844),
            ("iPhone14,5", 390, 844),
            ("iPhone15,2", 393, 852),
            ("iPhone15,3", 430, 932),
            ("iPhone15,4", 393, 852),
            ("iPhone15,5", 430, 932),
            ("iPad13,1", 820, 1180),
            ("iPad14,5", 834, 1194),
        ][index(1, 8)];
        let (locale, timezone) = [
            ("en-US", "America/New_York"),
            ("en-GB", "Europe/London"),
            ("en-CA", "America/Toronto"),
            ("en-AU", "Australia/Sydney"),
        ][index(2, 4)];
        let (major, minor) = [(17, 2), (18, 0)][index(3, 2)];
        let ipad = device.starts_with("iPad");
        let platform = if ipad { "iPad" } else { "iPhone" };
        Ok(Self {
            name: format!("safari{major}_{minor}_ios_{}", device.to_lowercase()),
            impersonate: format!("safari{major}_{minor}_ios"),
            user_agent: format!("Mozilla/5.0 ({platform}; CPU {platform} OS {major}_{minor} like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/{major}.{minor} Mobile/15E148 Safari/604.1"),
            sec_ch_ua: format!("\"{platform} Web Browser\";v=\"{major}\", \"Safari\";v=\"{major}\", \"Not/A)Brand\";v=\"99\""),
            sec_ch_ua_mobile: if ipad { "?0" } else { "?1" }.into(),
            sec_ch_ua_platform: format!("\"{platform}\""),
            locale: locale.into(),
            timezone: timezone.into(),
            viewport_width: width,
            viewport_height: height,
        })
    }

    pub fn common_headers(&self, referer: &str) -> Vec<(String, String)> {
        vec![
            ("accept".into(), "*/*".into()),
            (
                "accept-language".into(),
                format!("{},en;q=0.9", self.locale),
            ),
            ("referer".into(), referer.into()),
            ("user-agent".into(), self.user_agent.clone()),
            ("sec-ch-ua".into(), self.sec_ch_ua.clone()),
            ("sec-ch-ua-mobile".into(), self.sec_ch_ua_mobile.clone()),
            ("sec-ch-ua-platform".into(), self.sec_ch_ua_platform.clone()),
            ("sec-fetch-dest".into(), "empty".into()),
            ("sec-fetch-mode".into(), "cors".into()),
            ("sec-fetch-site".into(), "same-origin".into()),
        ]
    }
}
