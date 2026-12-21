use std::cell::RefCell;
use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;

/// 密钥存不进、读不出。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretStoreError(pub String);

impl fmt::Display for SecretStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "密钥保存失败：{}", self.0)
    }
}

impl Error for SecretStoreError {}

/// 令牌、密码、私钥。
pub trait SecretStore {
    fn get(&self, key: &str) -> Result<Option<String>, SecretStoreError>;
    fn set(&self, key: &str, value: &str) -> Result<(), SecretStoreError>;
    fn delete(&self, key: &str) -> Result<(), SecretStoreError>;
}

/// 只在这次运行里记着:系统的凭据管理器用不了时退到它。
#[derive(Debug, Default)]
pub struct InMemorySecretStore {
    values: RefCell<BTreeMap<String, String>>,
}

impl SecretStore for InMemorySecretStore {
    fn get(&self, key: &str) -> Result<Option<String>, SecretStoreError> {
        Ok(self.values.borrow().get(key).cloned())
    }

    fn set(&self, key: &str, value: &str) -> Result<(), SecretStoreError> {
        self.values
            .borrow_mut()
            .insert(key.to_owned(), value.to_owned());
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<(), SecretStoreError> {
        self.values.borrow_mut().remove(key);
        Ok(())
    }
}
