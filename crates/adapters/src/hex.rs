use std::fmt::Write as _;

/// 字节转小写十六进制。
pub fn encode(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

pub fn md5(text: &str) -> String {
    use md5::{Digest as _, Md5};
    encode(&Md5::digest(text.as_bytes()))
}

pub fn sha256(bytes: &[u8]) -> String {
    use sha2::{Digest as _, Sha256};
    encode(&Sha256::digest(bytes))
}
