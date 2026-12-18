//! Secure local storage for the OpenRouter / OpenAI-compatible API key.
//!
//! On Windows, credentials are saved to **Windows Credential Manager**
//! (`CredWriteW` / `CredReadW` / `CredDeleteW`) under the generic target
//! `ScreenCraft/OpenRouterApiKey` — never in plaintext `settings.json` or logs.
//! Environment variables (`OPENROUTER_API_KEY`, `OPENAI_API_KEY`) serve as an
//! optional fallback when no stored credential is present.

pub const OPENROUTER_CRED_TARGET: &str = "ScreenCraft/OpenRouterApiKey";

#[cfg(windows)]
pub fn save_secret(target: &str, value: &str) -> Result<(), String> {
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Security::Credentials::{
        CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
    };

    let target_w: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
    let mut blob: Vec<u8> = value.as_bytes().to_vec();
    let cred = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(target_w.as_ptr() as *mut u16),
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        ..Default::default()
    };
    let _ = PCWSTR::null();
    unsafe { CredWriteW(&cred, 0) }.map_err(|e| format!("could not save credential: {e}"))
}

#[cfg(windows)]
pub fn load_secret(target: &str) -> Option<String> {
    use windows::core::PCWSTR;
    use windows::Win32::Security::Credentials::{CredFree, CredReadW, CREDENTIALW, CRED_TYPE_GENERIC};

    let target_w: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
    let mut ptr: *mut CREDENTIALW = std::ptr::null_mut();
    unsafe {
        if CredReadW(PCWSTR(target_w.as_ptr()), CRED_TYPE_GENERIC, Some(0), &mut ptr).is_err() || ptr.is_null() {
            return None;
        }
        let cred = &*ptr;
        let out = if cred.CredentialBlobSize > 0 && !cred.CredentialBlob.is_null() {
            let slice = std::slice::from_raw_parts(cred.CredentialBlob, cred.CredentialBlobSize as usize);
            String::from_utf8(slice.to_vec()).ok().filter(|s| !s.trim().is_empty())
        } else {
            None
        };
        CredFree(ptr as *const _);
        out
    }
}

#[cfg(windows)]
pub fn delete_secret(target: &str) -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::Security::Credentials::{CredDeleteW, CRED_TYPE_GENERIC};

    let target_w: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { CredDeleteW(PCWSTR(target_w.as_ptr()), CRED_TYPE_GENERIC, Some(0)) }
        .map_err(|e| format!("could not delete credential: {e}"))
}

#[cfg(not(windows))]
pub fn save_secret(_target: &str, _value: &str) -> Result<(), String> {
    Err("secure credential storage is only implemented on Windows".into())
}

#[cfg(not(windows))]
pub fn load_secret(_target: &str) -> Option<String> {
    None
}

#[cfg(not(windows))]
pub fn delete_secret(_target: &str) -> Result<(), String> {
    Ok(())
}

/// Resolve the active AI API key: Windows Credential Manager first, then env vars.
pub fn resolve_ai_api_key() -> Option<String> {
    resolve_ai_api_key_from(OPENROUTER_CRED_TARGET)
}

pub fn resolve_ai_api_key_from(target: &str) -> Option<String> {
    if let Some(k) = load_secret(target) {
        return Some(k);
    }
    for name in ["OPENROUTER_API_KEY", "OPENAI_API_KEY"] {
        if let Ok(v) = std::env::var(name) {
            let t = v.trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
    }
    None
}

pub fn has_stored_ai_key() -> bool {
    load_secret(OPENROUTER_CRED_TARGET).is_some()
}

pub fn save_ai_api_key(key: &str) -> Result<(), String> {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return Err("API key cannot be empty".into());
    }
    save_secret(OPENROUTER_CRED_TARGET, trimmed)
}

pub fn clear_ai_api_key() -> Result<(), String> {
    delete_secret(OPENROUTER_CRED_TARGET)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_TARGET: &str = "ScreenCraft/TestOpenRouterApiKey";

    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = delete_secret(TEST_TARGET);
        }
    }

    #[cfg(windows)]
    #[test]
    fn credential_manager_round_trip_and_overwrite() {
        let _g = Guard;
        let _ = delete_secret(TEST_TARGET);
        assert_eq!(load_secret(TEST_TARGET), None);

        save_secret(TEST_TARGET, "sk-test-first").unwrap();
        assert_eq!(load_secret(TEST_TARGET).as_deref(), Some("sk-test-first"));

        save_secret(TEST_TARGET, "sk-test-second").unwrap();
        assert_eq!(load_secret(TEST_TARGET).as_deref(), Some("sk-test-second"));

        delete_secret(TEST_TARGET).unwrap();
        assert_eq!(load_secret(TEST_TARGET), None);
    }

    #[cfg(windows)]
    #[test]
    fn env_fallback_used_when_no_stored_credential() {
        let _g = Guard;
        let _ = delete_secret(TEST_TARGET);
        let prev = std::env::var_os("OPENROUTER_API_KEY");
        std::env::set_var("OPENROUTER_API_KEY", "sk-env-fallback");
        let got = resolve_ai_api_key_from(TEST_TARGET);
        match prev {
            Some(v) => std::env::set_var("OPENROUTER_API_KEY", v),
            None => std::env::remove_var("OPENROUTER_API_KEY"),
        }
        assert_eq!(got.as_deref(), Some("sk-env-fallback"));
    }
}
