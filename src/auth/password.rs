//! Hashing and checking passwords.

use std::sync::Arc;

use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{self, PasswordHasher, PasswordVerifier};
use argon2::{Algorithm, Argon2, Params, Version};
use serde::Deserialize;
use tokio::sync::Semaphore;

/// The lowest memory OWASP lists for Argon2id.
const MIN_MEMORY_KIB: u32 = 7 * 1024;
/// Far above any real password. Longer input is refused before any work is done.
const MAX_PASSWORD_LEN: usize = 4096;

/// Settings for [`Passwords`]. The defaults follow OWASP: Argon2id with 19 MiB and 2
/// passes.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct PasswordConfig {
    /// Memory for one hash, in KiB. At least 7168.
    pub memory_kib: u32,
    /// Passes over the memory. At least 2, and more below 19456 KiB: 3, then 4 below
    /// 12288 and 5 below 9216. From 47104 KiB, 1 is enough.
    pub iterations: u32,
    /// How many hashes may run at once. The rest wait, so a burst of logins cannot use
    /// up all memory. At least 1.
    pub max_concurrent: usize,
}

impl Default for PasswordConfig {
    fn default() -> Self {
        Self {
            memory_kib: 19 * 1024,
            iterations: 2,
            max_concurrent: 4,
        }
    }
}

/// Why a password could not be hashed or checked. Never holds the password or hash.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PasswordError {
    /// A setting cannot be used.
    #[error("{setting}: {message}")]
    InvalidConfig {
        /// The setting to fix, such as `iterations`.
        setting: &'static str,
        /// What is wrong with it.
        message: &'static str,
    },
    /// The password is longer than 4096 bytes.
    #[error("the password is too long")]
    TooLong,
    /// The stored hash is not an Argon2 hash in the standard `$argon2id$...` form.
    #[error("the stored password hash cannot be read")]
    InvalidHash,
    /// Hashing failed, for example because memory ran out.
    #[error("the password could not be hashed")]
    Failed,
}

impl From<PasswordError> for crate::Error {
    /// A 422 for a password that is too long, otherwise a 500 with the cause in the log.
    fn from(error: PasswordError) -> Self {
        if error == PasswordError::TooLong {
            return Self::new(crate::error::ErrorCode::TooLong, "The password is too long");
        }
        Self::from_service("passwords", &error, false)
    }
}

/// Hashes and checks passwords with Argon2id. Clones share one limit on parallel work.
///
/// Hashing is slow on purpose. It runs on tokio's blocking threads, so other requests
/// carry on.
///
/// ```
/// # #[tokio::main]
/// # async fn main() -> Result<(), dayzero::auth::PasswordError> {
/// use dayzero::auth::Passwords;
///
/// let passwords = Passwords::default();
/// let mut stored = passwords.hash("correct horse").await?;
///
/// if passwords.verify("correct horse", &stored).await? {
///     // Signed in. This is the moment to replace a hash made with older settings.
///     if passwords.is_outdated(&stored) {
///         stored = passwords.hash("correct horse").await?;
///     }
/// }
/// assert!(!passwords.verify("wrong", &stored).await?);
/// # Ok(())
/// # }
/// ```
///
/// If the user does not exist, check the password against the hash of some other
/// password anyway. Otherwise the quick answer reveals who has an account.
#[derive(Debug, Clone)]
pub struct Passwords {
    params: Params,
    slots: Arc<Semaphore>,
}

impl Default for Passwords {
    fn default() -> Self {
        Self {
            params: Params::DEFAULT,
            slots: Arc::new(Semaphore::new(PasswordConfig::default().max_concurrent)),
        }
    }
}

impl Passwords {
    /// Set up from settings. Weaker ones than OWASP recommends are refused.
    pub fn new(config: &PasswordConfig) -> Result<Self, PasswordError> {
        let invalid = |setting, message| Err(PasswordError::InvalidConfig { setting, message });
        if config.memory_kib < MIN_MEMORY_KIB {
            return invalid("memory_kib", "must be at least 7168");
        }
        let min_iterations = match config.memory_kib {
            47_104.. => 1,
            19_456.. => 2,
            12_288.. => 3,
            9_216.. => 4,
            _ => 5,
        };
        if config.iterations < min_iterations {
            return invalid("iterations", "is too low for this much memory");
        }
        if !(1..=Semaphore::MAX_PERMITS).contains(&config.max_concurrent) {
            return invalid("max_concurrent", "must be at least 1");
        }
        let Ok(params) = Params::new(config.memory_kib, config.iterations, 1, None) else {
            return invalid("memory_kib", "is out of range");
        };
        Ok(Self {
            params,
            slots: Arc::new(Semaphore::new(config.max_concurrent)),
        })
    }

    /// Hash a password with a new random salt. The result holds everything needed to
    /// check it later.
    pub async fn hash(&self, password: &str) -> Result<String, PasswordError> {
        let argon2 = self.argon2();
        self.run(password, move |password| {
            argon2
                .hash_password(password)
                .map(|hash| hash.to_string())
                .map_err(|_| PasswordError::Failed)
        })
        .await
    }

    /// Whether the password matches a stored hash, whatever settings it was made with.
    pub async fn verify(&self, password: &str, hash: &str) -> Result<bool, PasswordError> {
        let hash = PasswordHash::new(hash)
            .ok()
            // A truncated hash would otherwise look like a wrong password forever.
            .filter(|hash| hash.salt.is_some() && hash.hash.is_some())
            .ok_or(PasswordError::InvalidHash)?;
        let argon2 = self.argon2();
        self.run(password, move |password| {
            match argon2.verify_password(password, &hash) {
                Ok(()) => Ok(true),
                Err(password_hash::Error::PasswordInvalid) => Ok(false),
                Err(
                    password_hash::Error::Algorithm
                    | password_hash::Error::ParamsInvalid
                    | password_hash::Error::Version,
                ) => Err(PasswordError::InvalidHash),
                Err(_) => Err(PasswordError::Failed),
            }
        })
        .await
    }

    /// Whether a stored hash was made with other settings than the current ones, and
    /// should be replaced at the next successful login. True if it cannot be read.
    pub fn is_outdated(&self, hash: &str) -> bool {
        let Ok(hash) = PasswordHash::new(hash) else {
            return true;
        };
        let current = Params::try_from(&hash).is_ok_and(|params| {
            params.m_cost() == self.params.m_cost()
                && params.t_cost() == self.params.t_cost()
                && params.p_cost() == self.params.p_cost()
        });
        !current
            || hash.algorithm != Algorithm::Argon2id.ident()
            || hash.version != Some(Version::V0x13.into())
    }

    fn argon2(&self) -> Argon2<'static> {
        Argon2::new(Algorithm::Argon2id, Version::V0x13, self.params.clone())
    }

    async fn run<T: Send + 'static>(
        &self,
        password: &str,
        work: impl FnOnce(&[u8]) -> Result<T, PasswordError> + Send + 'static,
    ) -> Result<T, PasswordError> {
        if password.len() > MAX_PASSWORD_LEN {
            return Err(PasswordError::TooLong);
        }
        // The slot moves into the closure, so a caller that gives up does not free it
        // while the work goes on.
        let slot = Arc::clone(&self.slots)
            .acquire_owned()
            .await
            .map_err(|_| PasswordError::Failed)?;
        let password = zeroize::Zeroizing::new(password.to_owned());
        tokio::task::spawn_blocking(move || {
            let _slot = slot;
            work(password.as_bytes())
        })
        .await
        .map_err(|_| PasswordError::Failed)?
    }
}
