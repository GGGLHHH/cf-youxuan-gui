use keyring::{Entry, Error as KeyringError};
use yx_core::{SecretStore, SecretStoreError};

const SERVICE: &str = "cf-youxuan-app";
/// Windows 凭据管理器一条最多 2560 字节,私钥会超:长的拆成几段存。
const CHUNK_CHARS: usize = 1000;
const CHUNKED: &str = "chunks:";

/// 系统的凭据管理器(Windows 凭据管理器、macOS 钥匙串)。
#[derive(Clone, Copy, Debug, Default)]
pub struct KeyringSecretStore;

fn entry(key: &str) -> Result<Entry, SecretStoreError> {
    Entry::new(SERVICE, key).map_err(|error| SecretStoreError(error.to_string()))
}

fn read(key: &str) -> Result<Option<String>, SecretStoreError> {
    match entry(key)?.get_password() {
        Ok(value) => Ok(Some(value)),
        Err(KeyringError::NoEntry) => Ok(None),
        Err(error) => Err(SecretStoreError(error.to_string())),
    }
}

fn write(key: &str, value: &str) -> Result<(), SecretStoreError> {
    entry(key)?
        .set_password(value)
        .map_err(|error| SecretStoreError(error.to_string()))
}

fn remove(key: &str) -> Result<(), SecretStoreError> {
    match entry(key)?.delete_credential() {
        Ok(()) | Err(KeyringError::NoEntry) => Ok(()),
        Err(error) => Err(SecretStoreError(error.to_string())),
    }
}

impl KeyringSecretStore {
    /// 存一个再删掉,看凭据管理器能不能用。
    ///
    /// # Errors
    /// 凭据管理器用不了。
    pub fn check(&self) -> Result<(), SecretStoreError> {
        write("check", "ok")?;
        remove("check")
    }
}

impl SecretStore for KeyringSecretStore {
    fn get(&self, key: &str) -> Result<Option<String>, SecretStoreError> {
        let Some(head) = read(key)? else {
            return Ok(None);
        };
        let Some(count) = head.strip_prefix(CHUNKED) else {
            return Ok(Some(head));
        };
        let count: usize = count
            .parse()
            .map_err(|_| SecretStoreError(format!("{key} 已损坏")))?;
        let mut value = String::new();
        for index in 0..count {
            let part = read(&format!("{key}#{index}"))?
                .ok_or_else(|| SecretStoreError(format!("{key} 缺了第 {index} 段")))?;
            value.push_str(&part);
        }
        Ok(Some(value))
    }

    fn set(&self, key: &str, value: &str) -> Result<(), SecretStoreError> {
        self.delete(key)?;
        let characters: Vec<char> = value.chars().collect();
        if characters.len() <= CHUNK_CHARS && !value.starts_with(CHUNKED) {
            return write(key, value);
        }
        let chunks: Vec<String> = characters
            .chunks(CHUNK_CHARS)
            .map(|chunk| chunk.iter().collect())
            .collect();
        for (index, chunk) in chunks.iter().enumerate() {
            write(&format!("{key}#{index}"), chunk)?;
        }
        write(key, &format!("{CHUNKED}{}", chunks.len()))
    }

    fn delete(&self, key: &str) -> Result<(), SecretStoreError> {
        if let Some(head) = read(key)?
            && let Some(count) = head.strip_prefix(CHUNKED)
        {
            let count: usize = count.parse().unwrap_or(0);
            for index in 0..count {
                remove(&format!("{key}#{index}"))?;
            }
        }
        remove(key)
    }
}
