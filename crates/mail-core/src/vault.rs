//! 仅保护本机当前 Windows 用户的授权和 MIME 原件。失败时绝不回退为明文。
use crate::Result;
use zeroize::Zeroizing;

pub fn seal(data: &[u8], purpose: &str) -> Result<Vec<u8>> {
    transform(data, purpose, true)
}

pub fn open(data: &[u8], purpose: &str) -> Result<Zeroizing<Vec<u8>>> {
    Ok(Zeroizing::new(transform(data, purpose, false)?))
}

#[cfg(windows)]
fn transform(data: &[u8], purpose: &str, protect: bool) -> Result<Vec<u8>> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
        },
    };
    use zeroize::Zeroize;
    let blob = |v: &[u8]| -> Result<_> {
        Ok(CRYPT_INTEGER_BLOB {
            cbData: v.len().try_into().map_err(|_| "邮箱数据过大")?,
            pbData: v.as_ptr().cast_mut(),
        })
    };
    let input = blob(data)?;
    let context = blob(purpose.as_bytes())?;
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    // SAFETY: 输入与上下文在调用期间始终有效。DPAPI 分配的结果在复制和清零后由 LocalFree 释放。
    unsafe {
        let success = if protect {
            CryptProtectData(
                &input,
                null(),
                &context,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                &context,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if success == 0 || output.pbData.is_null() {
            return Err(
                "无法在当前 Windows 用户下保护或读取邮箱数据，请检查用户环境或重新授权".into(),
            );
        }
        let bytes = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
        let result = bytes.to_vec();
        bytes.zeroize();
        LocalFree(output.pbData.cast());
        Ok(result)
    }
}

#[cfg(not(windows))]
fn transform(_data: &[u8], _purpose: &str, _protect: bool) -> Result<Vec<u8>> {
    Err("邮箱数据保护需要 Windows 当前用户环境".into())
}

#[cfg(all(test, windows))]
#[test]
fn data_is_bound_to_object_and_channel() {
    let sealed = seal(b"example", "one:IMAP").unwrap();
    assert_ne!(sealed, b"example");
    assert_eq!(&**open(&sealed, "one:IMAP").unwrap(), b"example");
    assert!(open(&sealed, "one:SERVICE").is_err());
}
