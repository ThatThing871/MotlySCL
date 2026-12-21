// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Per-user encryption helpers for sensitive credentials persisted in `config.json`.
//!
//! Credentials never touch `config.json` in plaintext. Each platform stores the
//! secret in the OS credential store and keeps only an opaque slot reference in
//! the JSON file:
//!
//! * Windows: DPAPI (`CryptProtectData` / `CryptUnprotectData` with
//!   `CRYPTPROTECT_UI_FORBIDDEN`) bound to the current account, encoded as
//!   `dpapi:v1:<base64>`.
//! * Linux: Secret Service / libsecret keyring (`secret-service:v1:<slot>`),
//!   falling back automatically to the ChaCha20-Poly1305 local keystore
//!   (`local:v1:<base64>` + `0600` `secrets.key`) when no Secret Service daemon
//!   is running or unlocked, so users stay signed in across restarts.
//! * macOS: a ChaCha20-Poly1305 envelope (`local:v1:<base64>`) whose random key
//!   lives in `secrets.key` (mode `0600`) next to `config.json`.
//!
//! The login Keychain is intentionally *not* used on macOS: every read and write
//! of a Keychain item owned by an ad-hoc/unsigned build raises a system
//! authorization dialog, and the app re-saves credentials on every config write,
//! so the Keychain produced an endless stream of prompts. The local keystore
//! keeps secrets out of `config.json` without any user interaction.

pub const DPAPI_PREFIX: &str = "dpapi:v1:";
const SECRET_SERVICE_PREFIX: &str = "secret-service:v1:";
/// macOS: ChaCha20-Poly1305 envelope whose key lives in a `0600` file inside the
/// app's config directory. Deliberately *not* the login Keychain — see the module
/// docs in `platform/secrets.rs`.
const LOCAL_PREFIX: &str = "local:v1:";

/// Returns `true` when `value` already carries a platform credential-store prefix.
pub fn is_protected_secret(value: &str) -> bool {
    value.starts_with(DPAPI_PREFIX)
        || value.starts_with(SECRET_SERVICE_PREFIX)
        || value.starts_with(LOCAL_PREFIX)
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    if input.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn decode_base64(encoded: &str) -> Result<Vec<u8>, String> {
    if encoded.is_empty() {
        return Ok(Vec::new());
    }
    let bytes = encoded.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return Err("Invalid base64 length".to_string());
    }
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    let (quads, _) = bytes.as_chunks::<4>();
    let num_quads = quads.len();
    for (idx, quad) in quads.iter().enumerate() {
        let is_last = idx + 1 == num_quads;
        let c0 = decode_b64_char(quad[0])?;
        let c1 = decode_b64_char(quad[1])?;
        let pad2 = quad[2] == b'=';
        let pad3 = quad[3] == b'=';

        if !is_last && (pad2 || pad3) {
            return Err("Unexpected base64 padding".to_string());
        }
        if pad2 && !pad3 {
            return Err("Malformed base64 padding".to_string());
        }

        let c2 = if pad2 { 0 } else { decode_b64_char(quad[2])? };
        let c3 = if pad3 { 0 } else { decode_b64_char(quad[3])? };
        let triple = ((c0 as u32) << 18) | ((c1 as u32) << 12) | ((c2 as u32) << 6) | (c3 as u32);

        out.push(((triple >> 16) & 0xff) as u8);
        if !pad2 {
            out.push(((triple >> 8) & 0xff) as u8);
        }
        if !pad3 {
            out.push((triple & 0xff) as u8);
        }
    }
    Ok(out)
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn decode_b64_char(b: u8) -> Result<u8, String> {
    match b {
        b'A'..=b'Z' => Ok(b - b'A'),
        b'a'..=b'z' => Ok(b - b'a' + 26),
        b'0'..=b'9' => Ok(b - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err(format!("Invalid base64 byte: 0x{b:02x}")),
    }
}

#[cfg(target_os = "windows")]
mod imp {
    use windows_sys::Win32::Foundation::{LocalFree, HLOCAL};
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    use super::{decode_base64, encode_base64, is_protected_secret, DPAPI_PREFIX};

    fn zeroize_and_free(ptr: *mut u8, len: usize) {
        if ptr.is_null() {
            return;
        }
        if len > 0 {
            // Volatile writes prevent dead-store elimination of plaintext before LocalFree.
            unsafe {
                let slice = std::slice::from_raw_parts_mut(ptr, len);
                for byte in slice {
                    std::ptr::write_volatile(byte, 0);
                }
            }
        }
        unsafe {
            LocalFree(ptr as HLOCAL);
        }
    }

    pub fn protect_secret(_slot: &str, plaintext: &str) -> Result<String, String> {
        if plaintext.is_empty() || is_protected_secret(plaintext) {
            return Ok(plaintext.to_string());
        }
        let cb_data = u32::try_from(plaintext.len())
            .map_err(|_| "Secret exceeds DPAPI maximum length".to_string())?;
        let in_blob = CRYPT_INTEGER_BLOB {
            cbData: cb_data,
            pbData: plaintext.as_ptr() as *mut u8,
        };
        let mut out_blob = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };

        let ok = unsafe {
            CryptProtectData(
                &in_blob,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 {
            if !out_blob.pbData.is_null() {
                unsafe {
                    LocalFree(out_blob.pbData as HLOCAL);
                }
            }
            return Err("Windows DPAPI CryptProtectData failed".to_string());
        }

        let cipher = if !out_blob.pbData.is_null() && out_blob.cbData > 0 {
            let bytes =
                unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) }
                    .to_vec();
            unsafe {
                LocalFree(out_blob.pbData as HLOCAL);
            }
            bytes
        } else {
            if !out_blob.pbData.is_null() {
                unsafe {
                    LocalFree(out_blob.pbData as HLOCAL);
                }
            }
            return Err("Windows DPAPI returned empty ciphertext".to_string());
        };

        Ok(format!("{DPAPI_PREFIX}{}", encode_base64(&cipher)))
    }

    pub fn unprotect_secret(stored: &str) -> Result<String, String> {
        if let Some(b64) = stored.strip_prefix(DPAPI_PREFIX) {
            return unprotect_dpapi(b64);
        }
        if stored.starts_with(super::SECRET_SERVICE_PREFIX) {
            return Err("Linux Secret Service secret cannot be decrypted on Windows".to_string());
        }
        if stored.starts_with(super::LOCAL_PREFIX) {
            return Err("macOS local keystore secret cannot be decrypted on Windows".to_string());
        }
        Ok(stored.to_string())
    }

    fn unprotect_dpapi(b64: &str) -> Result<String, String> {
        let mut cipher = decode_base64(b64)?;
        if cipher.is_empty() {
            return Err("Encrypted secret payload is empty".to_string());
        }
        let cb_data = u32::try_from(cipher.len())
            .map_err(|_| "Ciphertext exceeds DPAPI maximum length".to_string())?;
        let in_blob = CRYPT_INTEGER_BLOB {
            cbData: cb_data,
            pbData: cipher.as_mut_ptr(),
        };
        let mut out_blob = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };

        let ok = unsafe {
            CryptUnprotectData(
                &in_blob,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 {
            if !out_blob.pbData.is_null() {
                unsafe {
                    LocalFree(out_blob.pbData as HLOCAL);
                }
            }
            return Err("Windows DPAPI CryptUnprotectData failed".to_string());
        }

        let plain_bytes = if !out_blob.pbData.is_null() && out_blob.cbData > 0 {
            let len = out_blob.cbData as usize;
            let bytes = unsafe { std::slice::from_raw_parts(out_blob.pbData, len) }.to_vec();
            zeroize_and_free(out_blob.pbData, len);
            bytes
        } else {
            zeroize_and_free(out_blob.pbData, 0);
            Vec::new()
        };

        String::from_utf8(plain_bytes)
            .map_err(|e| format!("Decrypted DPAPI secret is not valid UTF-8: {e}"))
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use std::path::Path;
    #[cfg(not(test))]
    use std::sync::{Arc, Mutex, OnceLock};

    use super::{local_keystore, LOCAL_PREFIX, SECRET_SERVICE_PREFIX};
    #[cfg(test)]
    use keyring_core as _;
    #[cfg(not(test))]
    use keyring_core::api::CredentialStoreApi;
    #[cfg(test)]
    use std::collections::HashMap;
    #[cfg(test)]
    use std::sync::Mutex;
    #[cfg(test)]
    use zbus_secret_service_keyring_store as _;
    #[cfg(not(test))]
    use zbus_secret_service_keyring_store::Store;

    #[cfg(test)]
    static TEST_STORE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, String>>,
    > = std::sync::OnceLock::new();

    #[cfg(not(test))]
    static SECRET_SERVICE_STORE: OnceLock<Mutex<Option<Arc<Store>>>> = OnceLock::new();

    #[cfg(not(test))]
    fn get_store() -> Result<Arc<Store>, String> {
        let cell = SECRET_SERVICE_STORE.get_or_init(|| Mutex::new(None));
        let mut guard = cell.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(store) = guard.as_ref() {
            return Ok(Arc::clone(store));
        }
        let store = Store::new().map_err(|e| format!("Secret Service unavailable: {e}"))?;
        *guard = Some(Arc::clone(&store));
        Ok(store)
    }

    #[cfg(test)]
    fn store(name: &str, value: &str) -> Result<(), String> {
        if value == "2-secret-service-fail" || value == "2-secret-service-fallback-test" {
            return Err("simulated Secret Service outage".to_string());
        }
        TEST_STORE
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name.to_string(), value.to_string());
        Ok(())
    }

    #[cfg(not(test))]
    fn store(name: &str, value: &str) -> Result<(), String> {
        let backend = get_store()?;
        backend
            .build("org.motlysuana.MotlySCL", name, None)
            .map_err(|e| format!("Secret Service unavailable: {e}"))?
            .set_password(value)
            .map_err(|e| format!("Could not save credential to Secret Service: {e}"))
    }

    #[cfg(test)]
    fn load(name: &str) -> Result<String, String> {
        TEST_STORE
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
            .cloned()
            .ok_or_else(|| "Credential not found in test Secret Service".to_string())
    }

    #[cfg(not(test))]
    fn load(name: &str) -> Result<String, String> {
        let backend = get_store()?;
        backend
            .build("org.motlysuana.MotlySCL", name, None)
            .map_err(|e| format!("Secret Service unavailable: {e}"))?
            .get_password()
            .map_err(|e| format!("Could not read credential from Secret Service: {e}"))
    }

    pub fn protect_secret_for(
        mode: crate::paths::StorageMode,
        slot: &str,
        plaintext: &str,
        cfg_dir: Option<&Path>,
    ) -> Result<String, String> {
        if plaintext.is_empty() || super::is_protected_secret(plaintext) {
            return Ok(plaintext.to_string());
        }
        if mode == crate::paths::StorageMode::Portable {
            // Portable mode on Linux MUST stay 100% self-contained inside `<data_dir>/secrets.key`
            // and never read/write the host OS Secret Service keyring (prevents leaking tokens
            // to the host or colliding with an installed instance's keyring slots).
            return local_keystore::protect_secret_at(slot, plaintext, cfg_dir);
        }
        match store(slot, plaintext) {
            Ok(()) => Ok(format!("{SECRET_SERVICE_PREFIX}{slot}")),
            Err(err) => {
                #[cfg(test)]
                if plaintext == "2-secret-service-fail" {
                    return Err(err);
                }
                local_keystore::protect_secret_at(slot, plaintext, cfg_dir)
                    .map_err(|local_err| format!("{err}; local keystore fallback failed: {local_err}"))
            }
        }
    }

    pub fn protect_secret_at(
        slot: &str,
        plaintext: &str,
        cfg_dir: Option<&Path>,
    ) -> Result<String, String> {
        protect_secret_for(crate::paths::StorageMode::Installed, slot, plaintext, cfg_dir)
    }

    pub fn unprotect_secret_for(
        mode: crate::paths::StorageMode,
        stored: &str,
        cfg_dir: Option<&Path>,
    ) -> Result<String, String> {
        if let Some(name) = stored.strip_prefix(SECRET_SERVICE_PREFIX) {
            if mode == crate::paths::StorageMode::Portable {
                return Err(
                    "Host Secret Service credentials are isolated from Portable mode".to_string(),
                );
            }
            return load(name);
        }
        if stored.starts_with(LOCAL_PREFIX) {
            return local_keystore::unprotect_secret_at(stored, cfg_dir);
        }
        if stored.starts_with(super::DPAPI_PREFIX) {
            return Err("Windows DPAPI secret cannot be decrypted on Linux".to_string());
        }
        Ok(stored.to_string())
    }

    pub fn unprotect_secret_at(stored: &str, cfg_dir: Option<&Path>) -> Result<String, String> {
        unprotect_secret_for(crate::paths::StorageMode::Installed, stored, cfg_dir)
    }

    #[allow(dead_code)]
    pub fn protect_secret(slot: &str, plaintext: &str) -> Result<String, String> {
        protect_secret_at(slot, plaintext, None)
    }

    #[allow(dead_code)]
    pub fn unprotect_secret(stored: &str) -> Result<String, String> {
        unprotect_secret_at(stored, None)
    }

    pub fn delete_secret_for_reset(
        mode: crate::paths::StorageMode,
        slot: &str,
        expect_secret_service: bool,
    ) -> Result<(), String> {
        if mode == crate::paths::StorageMode::Portable {
            // Portable secrets live exclusively inside `<data_dir>/secrets.key` + `config.json`.
            return Ok(());
        }
        delete_secret_checked(slot, expect_secret_service)
    }

    pub fn delete_secret_for(mode: crate::paths::StorageMode, slot: &str) -> Result<(), String> {
        delete_secret_for_reset(mode, slot, false)
    }

    pub fn delete_secret_checked(slot: &str, expect_secret_service: bool) -> Result<(), String> {
        #[cfg(test)]
        {
            if slot == "test_delete_backend_fail" {
                return Err("simulated Secret Service delete failure".to_string());
            }
            if slot == "test_delete_daemon_unavailable" {
                return if expect_secret_service {
                    Err("Secret Service unavailable (simulated)".to_string())
                } else {
                    Ok(())
                };
            }
            let _ = TEST_STORE
                .get_or_init(|| Mutex::new(HashMap::new()))
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(slot);
            Ok(())
        }
        #[cfg(not(test))]
        {
            let res = (|| -> Result<(), String> {
                let backend = match get_store() {
                    Ok(store) => store,
                    Err(err) => {
                        // On minimal Linux setups without `org.freedesktop.secrets`, MotlySCL
                        // falls back to `local:v1:` (`secrets.key`). Do not report a false reset
                        // failure when no `secret-service:v1:` credential was ever stored.
                        return if expect_secret_service { Err(err) } else { Ok(()) };
                    }
                };
                let entry = backend
                    .build("org.motlysuana.MotlySCL", slot, None)
                    .map_err(|e| format!("Secret Service unavailable for '{slot}': {e}"))?;
                match entry.delete_credential() {
                    Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
                    Err(e) => Err(format!(
                        "Could not delete credential '{slot}' from Secret Service: {e}"
                    )),
                }
            })();
            release_cached_store();
            res
        }
    }

    pub fn release_cached_store() {
        #[cfg(not(test))]
        if let Some(cell) = SECRET_SERVICE_STORE.get() {
            let mut guard = cell.lock().unwrap_or_else(|e| e.into_inner());
            let _ = guard.take();
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod local_keystore {
    use std::fs;
    use std::io::{ErrorKind, Write};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{compiler_fence, AtomicU64, Ordering};

    use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305, NONCE_LEN};
    use ring::rand::{SecureRandom, SystemRandom};

    use super::{decode_base64, encode_base64, DPAPI_PREFIX, LOCAL_PREFIX, SECRET_SERVICE_PREFIX};

    const KEY_LEN: usize = 32;

    fn zeroize_bytes(bytes: &mut [u8]) {
        for byte in bytes {
            unsafe {
                std::ptr::write_volatile(byte, 0);
            }
        }
        compiler_fence(Ordering::SeqCst);
    }

    /// `secrets.key` beside the active `config.json`; `MOTLY_SECRETS_KEY_PATH` overrides it.
    fn resolve_key_path(cfg_dir: Option<&Path>) -> PathBuf {
        if let Some(custom) = std::env::var_os("MOTLY_SECRETS_KEY_PATH").filter(|v| !v.is_empty()) {
            return PathBuf::from(custom);
        }
        if let Some(dir) = cfg_dir.filter(|p| !p.as_os_str().is_empty()) {
            return dir.join("secrets.key");
        }
        crate::config::secret_key_path()
    }

    enum LoadKeyOutcome {
        Loaded([u8; KEY_LEN]),
        NotFound,
    }

    fn try_load_key(path: &Path) -> Result<LoadKeyOutcome, String> {
        let meta = match fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(LoadKeyOutcome::NotFound),
            Err(err) => {
                return Err(format!(
                    "Credential key {} cannot be inspected: {err}",
                    path.display()
                ))
            }
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(format!(
                "Credential key {} must be a regular non-symlink file",
                path.display()
            ));
        }
        match fs::read(path) {
            Ok(mut bytes) => {
                if bytes.len() != KEY_LEN {
                    let len = bytes.len();
                    zeroize_bytes(&mut bytes);
                    return Err(format!(
                        "Credential key {} is corrupt ({len} bytes)",
                        path.display()
                    ));
                }
                let mut key = [0u8; KEY_LEN];
                key.copy_from_slice(&bytes);
                zeroize_bytes(&mut bytes);
                Ok(LoadKeyOutcome::Loaded(key))
            }
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(LoadKeyOutcome::NotFound),
            Err(err) => Err(format!("Credential key {} cannot be read: {err}", path.display())),
        }
    }

    fn load_key(path: &Path) -> Result<[u8; KEY_LEN], String> {
        match try_load_key(path)? {
            LoadKeyOutcome::Loaded(key) => Ok(key),
            LoadKeyOutcome::NotFound => {
                Err(format!("Credential key {} is unavailable", path.display()))
            }
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) enum KeyPublishOutcome {
        Published,
        AlreadyExists,
    }

    /// Fallback for writable filesystems that do not support POSIX hard links (e.g. exFAT / FAT32
    /// USB drives): creates `path` exclusively (`create_new(true)`, mode `0o600`) without ever
    /// overwriting an existing key.
    pub(super) fn create_new_key_direct(
        path: &Path,
        key: &[u8; KEY_LEN],
    ) -> Result<KeyPublishOutcome, String> {
        use std::os::unix::fs::OpenOptionsExt;

        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true).mode(0o600);
        let mut file = match opts.open(path) {
            Ok(f) => f,
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {
                return Ok(KeyPublishOutcome::AlreadyExists);
            }
            Err(err) => {
                return Err(format!("Failed to create {}: {err}", path.display()));
            }
        };
        let write_res = file.write_all(key).and_then(|()| file.sync_all());
        drop(file);
        if let Err(err) = write_res {
            let _ = fs::remove_file(path);
            return Err(format!("Failed to write {}: {err}", path.display()));
        }
        Ok(KeyPublishOutcome::Published)
    }

    fn load_or_create_key(path: &Path) -> Result<[u8; KEY_LEN], String> {
        use std::os::unix::fs::OpenOptionsExt;

        static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

        match try_load_key(path)? {
            LoadKeyOutcome::Loaded(key) => Ok(key),
            LoadKeyOutcome::NotFound => {
                let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
                if let Some(dir) = parent {
                    fs::create_dir_all(dir)
                        .map_err(|e| format!("Failed to create secrets directory: {e}"))?;
                }
                let mut key = [0u8; KEY_LEN];
                if SystemRandom::new().fill(&mut key).is_err() {
                    zeroize_bytes(&mut key);
                    return Err("System RNG is unavailable".to_string());
                }
                let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
                let tmp_name = format!(".secrets.key.tmp.{}.{}", std::process::id(), seq);
                let tmp_path = match parent {
                    Some(dir) => dir.join(tmp_name),
                    None => PathBuf::from(tmp_name),
                };
                let mut opts = fs::OpenOptions::new();
                opts.write(true).create_new(true).mode(0o600);
                let mut file = match opts.open(&tmp_path) {
                    Ok(f) => f,
                    Err(err) => {
                        zeroize_bytes(&mut key);
                        return Err(format!("Failed to stage {}: {err}", tmp_path.display()));
                    }
                };
                let write_res = file.write_all(&key).and_then(|()| file.sync_all());
                drop(file);
                if let Err(err) = write_res {
                    let _ = fs::remove_file(&tmp_path);
                    zeroize_bytes(&mut key);
                    return Err(format!("Failed to write {}: {err}", tmp_path.display()));
                }
                let link_res = fs::hard_link(&tmp_path, path);
                let _ = fs::remove_file(&tmp_path);
                match link_res {
                    Ok(()) => Ok(key),
                    Err(err) if err.kind() == ErrorKind::AlreadyExists => {
                        zeroize_bytes(&mut key);
                        load_key(path)
                    }
                    Err(_) => {
                        // Filesystems without hard-link support (e.g. exFAT/FAT32 portable USBs)
                        // reject `hard_link`; fall back to atomic `create_new(true)` publication.
                        match create_new_key_direct(path, &key) {
                            Ok(KeyPublishOutcome::Published) => Ok(key),
                            Ok(KeyPublishOutcome::AlreadyExists) => {
                                zeroize_bytes(&mut key);
                                load_key(path)
                            }
                            Err(err) => {
                                zeroize_bytes(&mut key);
                                Err(err)
                            }
                        }
                    }
                }
            }
        }
    }

    fn sealing_key(key: &[u8]) -> Result<LessSafeKey, String> {
        let unbound = UnboundKey::new(&CHACHA20_POLY1305, key)
            .map_err(|_| "Invalid credential key length".to_string())?;
        Ok(LessSafeKey::new(unbound))
    }

    /// Produces `nonce || ciphertext || tag`.
    fn seal(key: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, String> {
        let mut nonce_bytes = [0u8; NONCE_LEN];
        SystemRandom::new()
            .fill(&mut nonce_bytes)
            .map_err(|_| "System RNG is unavailable".to_string())?;
        let mut out = plaintext.to_vec();
        if sealing_key(key)?
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce_bytes),
                Aad::empty(),
                &mut out,
            )
            .is_err()
        {
            zeroize_bytes(&mut out);
            return Err("Could not encrypt credential".to_string());
        }
        let mut blob = Vec::with_capacity(NONCE_LEN + out.len());
        blob.extend_from_slice(&nonce_bytes);
        blob.extend_from_slice(&out);
        Ok(blob)
    }

    fn open(key: &[u8], blob: &[u8]) -> Result<Vec<u8>, String> {
        if blob.len() <= NONCE_LEN {
            return Err("Encrypted credential is truncated".to_string());
        }
        let (nonce_bytes, ciphertext) = blob.split_at(NONCE_LEN);
        let mut nonce = [0u8; NONCE_LEN];
        nonce.copy_from_slice(nonce_bytes);
        let mut buf = ciphertext.to_vec();
        let res = sealing_key(key)?
            .open_in_place(Nonce::assume_unique_for_key(nonce), Aad::empty(), &mut buf)
            .map(|plain| plain.to_vec())
            .map_err(|_| "Could not decrypt credential (wrong key or tampered data)".to_string());
        zeroize_bytes(&mut buf);
        res
    }

    pub fn protect_secret_at(
        _slot: &str,
        plaintext: &str,
        cfg_dir: Option<&Path>,
    ) -> Result<String, String> {
        if plaintext.is_empty() || super::is_protected_secret(plaintext) {
            return Ok(plaintext.to_string());
        }
        let key_path = resolve_key_path(cfg_dir);
        let mut key = load_or_create_key(&key_path)?;
        let blob_res = seal(&key, plaintext.as_bytes());
        zeroize_bytes(&mut key);
        let blob = blob_res?;
        Ok(format!("{LOCAL_PREFIX}{}", encode_base64(&blob)))
    }

    pub fn unprotect_secret_at(stored: &str, cfg_dir: Option<&Path>) -> Result<String, String> {
        if let Some(b64) = stored.strip_prefix(LOCAL_PREFIX) {
            let blob = decode_base64(b64)?;
            let key_path = resolve_key_path(cfg_dir);
            let mut key = load_key(&key_path)?;
            let plain_res = open(&key, &blob);
            zeroize_bytes(&mut key);
            let mut plain = plain_res?;
            let text = std::str::from_utf8(&plain)
                .map(str::to_string)
                .map_err(|e| format!("Decrypted credential is not valid UTF-8: {e}"));
            zeroize_bytes(&mut plain);
            return text;
        }
        if stored.starts_with(DPAPI_PREFIX) {
            return Err("Windows DPAPI secret cannot be decrypted on macOS".to_string());
        }
        if stored.starts_with(SECRET_SERVICE_PREFIX) {
            return Err("Linux Secret Service secret cannot be decrypted on macOS".to_string());
        }
        Ok(stored.to_string())
    }

    #[allow(dead_code)]
    pub fn protect_secret(slot: &str, plaintext: &str) -> Result<String, String> {
        protect_secret_at(slot, plaintext, None)
    }

    #[allow(dead_code)]
    pub fn unprotect_secret(stored: &str) -> Result<String, String> {
        unprotect_secret_at(stored, None)
    }

    /// Nothing to purge outside `config.json`; the envelope disappears when the
    /// config is rewritten without it.
    #[allow(dead_code)]
    pub fn delete_secret(_slot: &str) {}
}

#[cfg(target_os = "macos")]
use local_keystore as imp;

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
mod imp {
    use super::is_protected_secret;

    pub fn protect_secret(_slot: &str, plaintext: &str) -> Result<String, String> {
        Ok(plaintext.to_string())
    }

    pub fn unprotect_secret(stored: &str) -> Result<String, String> {
        if is_protected_secret(stored) {
            return Err(
                "Windows DPAPI secret cannot be decrypted on non-Windows platform".to_string(),
            );
        }
        Ok(stored.to_string())
    }

    pub fn delete_secret(_slot: &str) {}
}

/// Drops any cached OS credential-store handle (on Linux, releases the `zbus`
/// Secret Service D-Bus connection & reactor threads so Tray idle stays lean).
pub fn release_cached_store() {
    #[cfg(target_os = "linux")]
    imp::release_cached_store();
}

/// Deletes a credential slot during Factory Reset, distinguishing an absent Secret Service
/// daemon (when `expect_secret_service` is `false`, e.g. minimal Linux WMs using `local:v1:`)
/// from genuine backend lock/delete errors.
pub fn delete_secret_for_reset(
    mode: crate::paths::StorageMode,
    slot: &str,
    expect_secret_service: bool,
) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        imp::delete_secret_for_reset(mode, slot, expect_secret_service)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (mode, slot, expect_secret_service);
        Ok(())
    }
}

/// Deletes any stored credential slot on the platform credential store, respecting
/// [`crate::paths::StorageMode`] so Portable mode never touches host OS keyrings.
/// Returns `Ok(())` when deleted or absent (`NoEntry`), and `Err` on backend failures.
pub fn delete_secret_for(mode: crate::paths::StorageMode, slot: &str) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        imp::delete_secret_for(mode, slot)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (mode, slot);
        Ok(())
    }
}

/// Deletes any stored credential slot on the platform credential store
/// (no-op on DPAPI-only targets, where the ciphertext lives in the config file).
#[allow(dead_code)]
pub fn delete_secret(slot: &str) {
    let _ = delete_secret_for(crate::paths::StorageMode::Installed, slot);
}

/// Encrypts `plaintext` for local persistence (`dpapi:v1:<base64>` on Windows,
/// `secret-service:v1:<slot>` on Linux Installed, `local:v1:<base64>` on macOS & Linux Portable).
#[allow(dead_code)]
pub fn protect_secret(slot: &str, plaintext: &str) -> Result<String, String> {
    imp::protect_secret(slot, plaintext)
}

/// Encrypts `plaintext` using the storage-mode-appropriate backend rooted beside `cfg_dir`.
pub fn protect_secret_for(
    mode: crate::paths::StorageMode,
    slot: &str,
    plaintext: &str,
    cfg_dir: Option<&std::path::Path>,
) -> Result<String, String> {
    #[cfg(target_os = "linux")]
    {
        imp::protect_secret_for(mode, slot, plaintext, cfg_dir)
    }
    #[cfg(target_os = "macos")]
    {
        let _ = mode;
        imp::protect_secret_at(slot, plaintext, cfg_dir)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (mode, cfg_dir);
        imp::protect_secret(slot, plaintext)
    }
}

/// Encrypts `plaintext` using a keystore rooted beside `cfg_dir` when applicable (macOS/Linux).
#[allow(dead_code)]
pub fn protect_secret_at(
    slot: &str,
    plaintext: &str,
    cfg_dir: Option<&std::path::Path>,
) -> Result<String, String> {
    protect_secret_for(crate::paths::StorageMode::Installed, slot, plaintext, cfg_dir)
}

/// Decrypts a persisted secret or returns legacy plaintext as-is.
#[allow(dead_code)]
pub fn unprotect_secret(stored: &str) -> Result<String, String> {
    imp::unprotect_secret(stored)
}

/// Decrypts a persisted secret using the storage-mode-appropriate backend rooted beside `cfg_dir`.
pub fn unprotect_secret_for(
    mode: crate::paths::StorageMode,
    stored: &str,
    cfg_dir: Option<&std::path::Path>,
) -> Result<String, String> {
    #[cfg(target_os = "linux")]
    {
        imp::unprotect_secret_for(mode, stored, cfg_dir)
    }
    #[cfg(target_os = "macos")]
    {
        let _ = mode;
        imp::unprotect_secret_at(stored, cfg_dir)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (mode, cfg_dir);
        imp::unprotect_secret(stored)
    }
}

/// Decrypts a persisted secret using a keystore rooted beside `cfg_dir` when applicable (macOS/Linux).
#[allow(dead_code)]
pub fn unprotect_secret_at(
    stored: &str,
    cfg_dir: Option<&std::path::Path>,
) -> Result<String, String> {
    unprotect_secret_for(crate::paths::StorageMode::Installed, stored, cfg_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_roundtrip_covers_padding_and_utf8() {
        let cases: &[&[u8]] = &[
            b"",
            b"a",
            b"ab",
            b"abc",
            b"2-298612-123456-AbCdEfGh",
            "xin chào motly".as_bytes(),
        ];
        for &raw in cases {
            let enc = encode_base64(raw);
            let dec = decode_base64(&enc).expect("valid base64 must decode");
            assert_eq!(dec, raw);
        }
    }

    #[test]
    fn decode_base64_rejects_malformed_inputs() {
        assert!(decode_base64("abc").is_err());
        assert!(decode_base64("ab=c").is_err());
        assert!(decode_base64("a=cd").is_err());
        assert!(decode_base64("ab!d").is_err());
    }

    #[test]
    fn detects_dpapi_prefix_and_handles_legacy_plaintext() {
        assert!(is_protected_secret("dpapi:v1:AAAA"));
        assert!(is_protected_secret("secret-service:v1:oauth_token"));
        assert!(is_protected_secret("local:v1:AAAAAAAAAAAAAAAAAAAAAA=="));
        assert!(!is_protected_secret("2-raw-token"));
        assert_eq!(
            unprotect_secret("2-legacy-token").as_deref(),
            Ok("2-legacy-token")
        );
        assert!(unprotect_secret("dpapi:v1:not-valid-cipher!!!").is_err());
    }

    #[test]
    fn rejects_foreign_platform_envelopes() {
        assert!(unprotect_secret("dpapi:v1:not-valid-cipher!!!").is_err());
        #[cfg(not(target_os = "linux"))]
        assert!(unprotect_secret("secret-service:v1:oauth_token").is_err());
        #[cfg(not(target_os = "windows"))]
        assert!(unprotect_secret("dpapi:v1:AAAA").is_err());
        #[cfg(not(target_os = "macos"))]
        assert!(unprotect_secret("local:v1:AAAA").is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_local_keystore_roundtrip_without_os_prompts() {
        let dir = std::env::temp_dir().join(format!("motly_key_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let envelope = protect_secret_at("oauth_token", "2-secret-token", Some(&dir)).unwrap();
        assert!(envelope.starts_with("local:v1:"));
        assert!(!envelope.contains("2-secret-token"));
        assert_eq!(
            unprotect_secret_at(&envelope, Some(&dir)).unwrap(),
            "2-secret-token"
        );

        // The key file must exist and be private.
        let key_path = dir.join("secrets.key");
        let meta = std::fs::metadata(&key_path).expect("key file must exist");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        let original_key = std::fs::read(&key_path).unwrap();

        // A second envelope must use a fresh nonce, reuse the same key, and decrypt cleanly.
        let again = protect_secret_at("oauth_token", "2-secret-token", Some(&dir)).unwrap();
        assert_ne!(envelope, again);
        assert_eq!(std::fs::read(&key_path).unwrap(), original_key);
        assert_eq!(
            unprotect_secret_at(&again, Some(&dir)).unwrap(),
            "2-secret-token"
        );

        // Tampering must be rejected by the AEAD tag.
        let mut bytes = envelope.into_bytes();
        let last = bytes.len() - 2;
        bytes[last] = if bytes[last] == b'A' { b'B' } else { b'A' };
        assert!(unprotect_secret_at(&String::from_utf8(bytes).unwrap(), Some(&dir)).is_err());

        // Corrupting key length must fail without overwriting the key file.
        std::fs::write(&key_path, b"short").unwrap();
        assert!(protect_secret_at("oauth_token", "2-secret-token", Some(&dir)).is_err());
        assert_eq!(std::fs::read(&key_path).unwrap(), b"short");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_rejects_foreign_platform_envelopes() {
        assert!(unprotect_secret("secret-service:v1:oauth_token").is_err());
        assert!(unprotect_secret("dpapi:v1:AAAA").is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn delete_secret_clears_stored_credential() {
        let token_ref = protect_secret("test_logout_slot", "secret-val").unwrap();
        assert_eq!(unprotect_secret(&token_ref).unwrap(), "secret-val");
        delete_secret("test_logout_slot");
        assert!(unprotect_secret(&token_ref).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_falls_back_to_local_keystore_when_secret_service_unavailable() {
        let dir = std::env::temp_dir().join(format!("motly_linux_fallback_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let envelope = protect_secret_at(
            "oauth_session_id",
            "2-secret-service-fallback-test",
            Some(&dir),
        )
        .expect("must fall back to local keystore");
        assert!(envelope.starts_with("local:v1:"));
        assert_eq!(
            unprotect_secret_at(&envelope, Some(&dir)).unwrap(),
            "2-secret-service-fallback-test"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_portable_mode_strictly_isolates_credentials_from_host_secret_service() {
        use crate::paths::StorageMode;

        let dir = std::env::temp_dir().join(format!("motly_linux_portable_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        // Seed host Secret Service with an Installed credential in the same slot.
        let installed_ref =
            protect_secret_for(StorageMode::Installed, "portable_iso_slot", "host-secret", None)
                .expect("installed secret");
        assert_eq!(installed_ref, "secret-service:v1:portable_iso_slot");

        // Portable mode MUST encrypt with local keystore inside `dir`, never touching host keyring.
        let portable_env = protect_secret_for(
            StorageMode::Portable,
            "portable_iso_slot",
            "usb-portable-secret",
            Some(&dir),
        )
        .expect("portable secret");
        assert!(portable_env.starts_with("local:v1:"));
        assert!(dir.join("secrets.key").is_file());
        assert_eq!(
            unprotect_secret_for(StorageMode::Portable, &portable_env, Some(&dir)).as_deref(),
            Ok("usb-portable-secret")
        );

        // Portable mode MUST refuse to read host `secret-service:v1:` references.
        assert!(unprotect_secret_for(StorageMode::Portable, &installed_ref, Some(&dir)).is_err());

        // Portable delete MUST NOT remove the host Installed credential.
        assert!(delete_secret_for(StorageMode::Portable, "portable_iso_slot").is_ok());
        assert_eq!(
            unprotect_secret_for(StorageMode::Installed, &installed_ref, None).as_deref(),
            Ok("host-secret")
        );

        // Clean up host test slot and temp dir.
        assert!(delete_secret_for(StorageMode::Installed, "portable_iso_slot").is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_delete_secret_for_distinguishes_missing_slot_from_backend_failure() {
        use crate::paths::StorageMode;

        // Deleting an already-absent slot (NoEntry) succeeds cleanly.
        assert!(delete_secret_for(StorageMode::Installed, "nonexistent_reset_slot").is_ok());
        // Backend failure propagates as Err in Installed mode so Reset reports partial failure.
        assert!(delete_secret_for(StorageMode::Installed, "test_delete_backend_fail").is_err());
        // Absent Secret Service daemon does not cause false Reset failure when no secret-service
        // reference was stored, but MUST fail when a secret-service reference existed.
        assert!(delete_secret_for_reset(
            StorageMode::Installed,
            "test_delete_daemon_unavailable",
            false
        )
        .is_ok());
        assert!(delete_secret_for_reset(
            StorageMode::Installed,
            "test_delete_daemon_unavailable",
            true
        )
        .is_err());
        // Portable mode never touches the host Secret Service backend.
        assert!(delete_secret_for(StorageMode::Portable, "test_delete_backend_fail").is_ok());
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn local_keystore_direct_create_fallback_preserves_existing_key_on_no_hardlink_fs() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("motly_direct_key_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let key_path = dir.join("secrets.key");

        let key_a = [0x11u8; 32];
        let key_b = [0x22u8; 32];
        assert_eq!(
            local_keystore::create_new_key_direct(&key_path, &key_a).unwrap(),
            local_keystore::KeyPublishOutcome::Published
        );
        assert_eq!(std::fs::read(&key_path).unwrap(), key_a);
        assert_eq!(
            std::fs::metadata(&key_path).unwrap().permissions().mode() & 0o777,
            0o600
        );

        // Attempting to publish a second key MUST NOT overwrite the existing key.
        assert_eq!(
            local_keystore::create_new_key_direct(&key_path, &key_b).unwrap(),
            local_keystore::KeyPublishOutcome::AlreadyExists
        );
        assert_eq!(std::fs::read(&key_path).unwrap(), key_a);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
