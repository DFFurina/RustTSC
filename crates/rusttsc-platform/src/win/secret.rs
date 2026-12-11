//! Windows 凭据保管：默认内存；开 `disk-store` 后落盘并用 DPAPI（当前用户）加密。

use crate::secret::{MemStore, SecureStore};

/// 默认内存实现；开 `disk-store` 后走 DPAPI 文件存储。
pub fn new_store() -> Box<dyn SecureStore> {
    #[cfg(feature = "disk-store")]
    {
        Box::new(DpapiStore::open())
    }
    #[cfg(not(feature = "disk-store"))]
    {
        Box::new(MemStore::new())
    }
}

#[cfg(feature = "disk-store")]
pub use dpapi::DpapiStore;

#[cfg(feature = "disk-store")]
mod dpapi {
    use std::path::PathBuf;

    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    use crate::secret::SecureStore;
    use crate::PlatformError;

    /// DPAPI 加密的文件凭据表，落盘位置 `%LOCALAPPDATA%\RustTSC\cred.dat`。
    pub struct DpapiStore {
        path: PathBuf,
        map: Vec<(String, Vec<u8>)>,
    }

    impl DpapiStore {
        /// 打开或新建存储；文件损坏时当作空表。
        pub fn open() -> Self {
            let path = store_path();
            let map = std::fs::read(&path)
                .ok()
                .and_then(|raw| unprotect(&raw).ok())
                .map(|plain| parse(&plain))
                .unwrap_or_default();
            Self { path, map }
        }

        /// 加密后整体重写文件。
        fn save(&self) -> Result<(), PlatformError> {
            let plain = encode(&self.map);
            let enc = protect(&plain)?;
            if let Some(dir) = self.path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(&self.path, enc)?;
            Ok(())
        }
    }

    impl SecureStore for DpapiStore {
        fn put(&mut self, key: &str, val: &[u8]) -> Result<(), PlatformError> {
            match self.map.iter_mut().find(|(k, _)| k == key) {
                Some(slot) => {
                    slot.1.clear();
                    slot.1.extend_from_slice(val);
                }
                None => self.map.push((key.to_string(), val.to_vec())),
            }
            self.save()
        }

        fn get(&mut self, key: &str) -> Result<Option<Vec<u8>>, PlatformError> {
            Ok(self
                .map
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.clone()))
        }

        fn del(&mut self, key: &str) -> Result<(), PlatformError> {
            self.map.retain(|(k, _)| k != key);
            self.save()
        }
    }

    /// 存储文件路径。
    fn store_path() -> PathBuf {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        base.join("RustTSC").join("cred.dat")
    }

    /// 表编码：v1 + [keylen u16][key][vallen u32][val]...
    fn encode(map: &[(String, Vec<u8>)]) -> Vec<u8> {
        let mut out = vec![1u8];
        for (k, v) in map {
            out.extend_from_slice(&(k.len() as u16).to_le_bytes());
            out.extend_from_slice(k.as_bytes());
            out.extend_from_slice(&(v.len() as u32).to_le_bytes());
            out.extend_from_slice(v);
        }
        out
    }

    /// 表解码，坏数据返回空表。
    fn parse(mut b: &[u8]) -> Vec<(String, Vec<u8>)> {
        let mut out = Vec::new();
        if b.is_empty() || b[0] != 1 {
            return out;
        }
        b = &b[1..];
        while b.len() >= 2 {
            let kl = u16::from_le_bytes([b[0], b[1]]) as usize;
            b = &b[2..];
            if b.len() < kl {
                return Vec::new();
            }
            let k = String::from_utf8_lossy(&b[..kl]).into_owned();
            b = &b[kl..];
            if b.len() < 4 {
                return Vec::new();
            }
            let vl = u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize;
            b = &b[4..];
            if b.len() < vl {
                return Vec::new();
            }
            out.push((k, b[..vl].to_vec()));
            b = &b[vl..];
        }
        out
    }

    /// DPAPI 加密。
    fn protect(data: &[u8]) -> Result<Vec<u8>, PlatformError> {
        let mut inb = CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_ptr() as *mut u8,
        };
        let mut outb = CRYPT_INTEGER_BLOB::default();
        // SAFETY: 输入描述符指向 data，输出由系统分配，用完 LocalFree。
        let ok = unsafe {
            CryptProtectData(
                &mut inb,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut outb,
            )
        };
        if ok == 0 {
            return Err(PlatformError::Refused("CryptProtectData"));
        }
        // SAFETY: outb.pbData 由系统分配，长度 outb.cbData。
        let copy =
            unsafe { std::slice::from_raw_parts(outb.pbData, outb.cbData as usize) }.to_vec();
        // SAFETY: 释放系统分配的缓冲。
        unsafe { LocalFree(outb.pbData as *mut std::ffi::c_void) };
        Ok(copy)
    }

    /// DPAPI 解密。
    fn unprotect(data: &[u8]) -> Result<Vec<u8>, PlatformError> {
        let mut inb = CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_ptr() as *mut u8,
        };
        let mut outb = CRYPT_INTEGER_BLOB::default();
        // SAFETY: 同 protect，描述符都指向有效内存。
        let ok = unsafe {
            CryptUnprotectData(
                &mut inb,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut outb,
            )
        };
        if ok == 0 {
            return Err(PlatformError::Refused("CryptUnprotectData"));
        }
        // SAFETY: outb.pbData 由系统分配，长度 outb.cbData。
        let copy =
            unsafe { std::slice::from_raw_parts(outb.pbData, outb.cbData as usize) }.to_vec();
        // SAFETY: 释放系统分配的缓冲。
        unsafe { LocalFree(outb.pbData as *mut std::ffi::c_void) };
        Ok(copy)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn codec_roundtrip() {
            let m = vec![
                ("a".to_string(), vec![1u8, 2, 3]),
                ("bb".to_string(), Vec::new()),
            ];
            assert_eq!(parse(&encode(&m)), m);
            assert!(parse(&[]).is_empty());
            assert!(parse(&[9, 0]).is_empty());
        }

        #[test]
        fn dpapi_roundtrip() {
            let raw = b"rusttsc-secret".to_vec();
            let enc = protect(&raw).expect("protect");
            assert_ne!(enc, raw);
            assert_eq!(unprotect(&enc).expect("unprotect"), raw);
        }
    }
}
