//! Small configuration value types: secrets and the system locale.

/// A configured secret. `Debug` never prints the value.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretString(String);

impl SecretString {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The secret value, for handing to the client that needs it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for SecretString {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretString([redacted])")
    }
}

/// Operating system locale (`LANG`, `LC_ALL`), used to pick the currency and
/// language of the built-in self-hosted user when it is first created.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemLocale {
    pub lang: Option<String>,
    pub lc_all: Option<String>,
}

impl SystemLocale {
    /// Locale used for the default currency: `LANG`, then `LC_ALL`.
    pub fn currency_locale(&self) -> Option<&str> {
        self.lang.as_deref().or(self.lc_all.as_deref())
    }

    /// Locale used for the default language: `LANG` only.
    pub fn language_locale(&self) -> Option<&str> {
        self.lang.as_deref()
    }
}
