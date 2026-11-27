//! PAT storage: OS keychain in production, in-memory in tests.

use std::fmt;
use std::sync::{Arc, Mutex};

/// A credential that never leaks through `Debug` or `Display`.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretString(String);

impl SecretString {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Explicit, auditable access to the secret.
    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl fmt::Display for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl From<String> for SecretString {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl From<&str> for SecretString {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

/// Failures of the credential store.
#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("the operating system credential store failed: {0}")]
    Platform(String),
}

/// Persistence for the Personal Access Token.
pub trait TokenStore: Send + Sync {
    fn get_pat(&self) -> Result<Option<SecretString>, AuthError>;
    fn set_pat(&self, token: &SecretString) -> Result<(), AuthError>;
    fn clear_pat(&self) -> Result<(), AuthError>;

    /// A saved copy of one account's token, so it can be switched back to.
    fn get_account_pat(&self, _account: &str) -> Result<Option<SecretString>, AuthError> {
        Ok(None)
    }

    fn set_account_pat(&self, _account: &str, _token: &SecretString) -> Result<(), AuthError> {
        Ok(())
    }
}

/// Production store backed by the OS keychain (service `asana-rs`, user `pat`).
pub struct KeyringTokenStore {
    service: String,
    user: String,
}

impl KeyringTokenStore {
    pub const SERVICE: &'static str = "asana-rs";
    pub const USER: &'static str = "pat";

    pub fn new() -> Self {
        Self::with_names(Self::SERVICE, Self::USER)
    }

    pub fn with_names(service: impl Into<String>, user: impl Into<String>) -> Self {
        Self {
            service: service.into(),
            user: user.into(),
        }
    }

    fn entry(&self) -> Result<keyring::Entry, AuthError> {
        keyring::Entry::new(&self.service, &self.user)
            .map_err(|err| AuthError::Platform(err.to_string()))
    }
}

impl Default for KeyringTokenStore {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyringTokenStore {
    fn account_entry(account: &str) -> Result<keyring::Entry, AuthError> {
        keyring::Entry::new(Self::SERVICE, &format!("{}-{account}", Self::USER))
            .map_err(|err| AuthError::Platform(err.to_string()))
    }
}

impl TokenStore for KeyringTokenStore {
    fn get_pat(&self) -> Result<Option<SecretString>, AuthError> {
        match self.entry()?.get_password() {
            Ok(password) => Ok(Some(SecretString::new(password))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(AuthError::Platform(err.to_string())),
        }
    }

    fn set_pat(&self, token: &SecretString) -> Result<(), AuthError> {
        self.entry()?
            .set_password(token.expose())
            .map_err(|err| AuthError::Platform(err.to_string()))
    }

    fn clear_pat(&self) -> Result<(), AuthError> {
        match self.entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(AuthError::Platform(err.to_string())),
        }
    }

    fn get_account_pat(&self, account: &str) -> Result<Option<SecretString>, AuthError> {
        match Self::account_entry(account)?.get_password() {
            Ok(password) => Ok(Some(SecretString::new(password))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(AuthError::Platform(err.to_string())),
        }
    }

    fn set_account_pat(&self, account: &str, token: &SecretString) -> Result<(), AuthError> {
        Self::account_entry(account)?
            .set_password(token.expose())
            .map_err(|err| AuthError::Platform(err.to_string()))
    }
}

/// In-memory store for tests: never touches DBus, Keychain or Credential Manager.
#[derive(Default, Clone)]
pub struct MemoryTokenStore {
    inner: Arc<Mutex<Option<SecretString>>>,
}

impl MemoryTokenStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_pat(token: impl Into<String>) -> Self {
        let store = Self::default();
        *store.inner.lock().expect("token store poisoned") = Some(SecretString::new(token));
        store
    }
}

impl TokenStore for MemoryTokenStore {
    fn get_pat(&self) -> Result<Option<SecretString>, AuthError> {
        Ok(self.inner.lock().expect("token store poisoned").clone())
    }

    fn set_pat(&self, token: &SecretString) -> Result<(), AuthError> {
        *self.inner.lock().expect("token store poisoned") = Some(token.clone());
        Ok(())
    }

    fn clear_pat(&self) -> Result<(), AuthError> {
        *self.inner.lock().expect("token store poisoned") = None;
        Ok(())
    }
}
