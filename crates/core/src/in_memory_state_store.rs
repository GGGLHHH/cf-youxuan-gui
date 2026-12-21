use std::cell::RefCell;
use std::collections::BTreeMap;

use crate::host_state::HostState;
use crate::state_store::{StateStore, StoreError};

/// 存在内存里的准备记录:测试和试用时用。
#[derive(Debug, Default)]
pub struct InMemoryStateStore {
    states: RefCell<BTreeMap<String, HostState>>,
}

impl StateStore for InMemoryStateStore {
    fn load(&self, host: &str) -> Result<Option<HostState>, StoreError> {
        Ok(self.states.borrow().get(host).cloned())
    }

    fn save(&self, host: &str, state: &HostState) -> Result<(), StoreError> {
        self.states
            .borrow_mut()
            .insert(host.to_owned(), state.clone());
        Ok(())
    }

    fn remove(&self, host: &str) -> Result<(), StoreError> {
        self.states.borrow_mut().remove(host);
        Ok(())
    }

    fn hosts(&self) -> Result<Vec<String>, StoreError> {
        Ok(self.states.borrow().keys().cloned().collect())
    }
}
