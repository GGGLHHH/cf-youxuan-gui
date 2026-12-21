use std::error::Error;
use std::fmt;

use crate::host_state::HostState;

/// 本机存储读写失败。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreError(pub String);

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "本机记录读写失败：{}", self.0)
    }
}

impl Error for StoreError {}

/// 每个域名的准备记录。
pub trait StateStore {
    fn load(&self, host: &str) -> Result<Option<HostState>, StoreError>;
    fn save(&self, host: &str, state: &HostState) -> Result<(), StoreError>;
    fn remove(&self, host: &str) -> Result<(), StoreError>;
    /// 有记录的所有域名。
    fn hosts(&self) -> Result<Vec<String>, StoreError>;
}
