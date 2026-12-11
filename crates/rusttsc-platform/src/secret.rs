//! 凭据保管。默认只在内存里，落盘必须显式开启（AGENTS：凭据落地默认关闭）。

use crate::PlatformError;

/// 凭据后端。
pub trait SecureStore: Send {
    /// 写入或覆盖一项。
    fn put(&mut self, key: &str, val: &[u8]) -> Result<(), PlatformError>;
    /// 读取一项，不存在返回 None。
    fn get(&mut self, key: &str) -> Result<Option<Vec<u8>>, PlatformError>;
    /// 删除一项，不存在也算成功。
    fn del(&mut self, key: &str) -> Result<(), PlatformError>;
}

/// 进程内内存实现，默认使用；进程退出即丢失。
#[derive(Default)]
pub struct MemStore {
    items: Vec<(String, Vec<u8>)>,
}

impl MemStore {
    /// 空表。
    pub fn new() -> Self {
        Self::default()
    }

    /// 当前条数。
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

impl SecureStore for MemStore {
    fn put(&mut self, key: &str, val: &[u8]) -> Result<(), PlatformError> {
        if let Some(i) = self.items.iter().position(|(k, _)| k == key) {
            let v = &mut self.items[i].1;
            v.clear();
            v.extend_from_slice(val);
        } else {
            self.items.push((key.to_string(), val.to_vec()));
        }
        Ok(())
    }

    fn get(&mut self, key: &str) -> Result<Option<Vec<u8>>, PlatformError> {
        Ok(self
            .items
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone()))
    }

    fn del(&mut self, key: &str) -> Result<(), PlatformError> {
        self.items.retain(|(k, _)| k != key);
        Ok(())
    }
}
