//! FTP 认证：把 1.x 的配置账号展开成 libunftp 的认证/用户信息。

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use unftp_core::auth::{
    AuthenticationError, Authenticator, Credentials, Principal, UserDetail, UserDetailError,
    UserDetailProvider,
};

/// 一个可登录的 FTP 账号（已按「目录 × 账号」授权展开）。
#[derive(Debug, Clone)]
pub struct Account {
    pub ftp_username: String,
    pub password_hash: String,
    pub salt: String,
    /// 该账号登录后看到的根目录（绝对路径）。
    pub home: PathBuf,
    pub readonly: bool,
}

/// 认证通过后交给 libunftp 的用户信息。
#[derive(Debug, Clone)]
pub struct FtpUser {
    pub username: String,
    pub home: PathBuf,
    pub readonly: bool,
}

impl fmt::Display for FtpUser {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.username)
    }
}

impl UserDetail for FtpUser {
    fn account_enabled(&self) -> bool {
        true
    }

    fn home(&self) -> Option<&Path> {
        Some(&self.home)
    }
}

/// 生成 PBKDF2-HMAC-SHA256 哈希（与 1.x 的 hash_password 保持一致）。
pub fn hash_password(password: &str, salt_hex: &str) -> String {
    let Ok(salt) = hex::decode(salt_hex) else {
        return String::new();
    };
    let mut out = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<sha2::Sha256>(password.as_bytes(), &salt, 200_000, &mut out);
    hex::encode(out)
}

/// 校验 PBKDF2-HMAC-SHA256 密码（与 1.x 的 hash_password 保持一致）。
pub fn verify_password(password: &str, expected_hex: &str, salt_hex: &str) -> bool {
    if expected_hex.is_empty() || salt_hex.is_empty() {
        return false;
    }
    let Ok(salt) = hex::decode(salt_hex) else {
        return false;
    };
    let mut out = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<sha2::Sha256>(password.as_bytes(), &salt, 200_000, &mut out);
    let actual = hex::encode(out);
    // 定长比较，避免时序侧信道
    actual.len() == expected_hex.len()
        && actual
            .bytes()
            .zip(expected_hex.to_ascii_lowercase().bytes())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

/// 账号表 + 认证。clone 成本低（Arc）。
#[derive(Debug, Clone)]
pub struct ConfigAuthenticator {
    accounts: Arc<Vec<Account>>,
}

impl ConfigAuthenticator {
    pub fn new(accounts: Vec<Account>) -> Self {
        Self {
            accounts: Arc::new(accounts),
        }
    }

    pub fn accounts(&self) -> &[Account] {
        &self.accounts
    }

    fn find(&self, username: &str) -> Option<&Account> {
        self.accounts.iter().find(|a| a.ftp_username == username)
    }
}

#[async_trait]
impl Authenticator for ConfigAuthenticator {
    async fn authenticate(
        &self,
        username: &str,
        creds: &Credentials,
    ) -> Result<Principal, AuthenticationError> {
        let account = self.find(username).ok_or(AuthenticationError::BadUser)?;
        let password = creds.password.as_deref().unwrap_or("");
        if !verify_password(password, &account.password_hash, &account.salt) {
            return Err(AuthenticationError::BadPassword);
        }
        Ok(Principal {
            username: username.to_string(),
        })
    }
}

/// 把 Principal 转成带 home 的用户信息。
#[derive(Debug, Clone)]
pub struct FtpUserProvider {
    accounts: Arc<Vec<Account>>,
}

impl FtpUserProvider {
    pub fn new(accounts: Vec<Account>) -> Self {
        Self {
            accounts: Arc::new(accounts),
        }
    }
}

#[async_trait]
impl UserDetailProvider for FtpUserProvider {
    type User = FtpUser;

    async fn provide_user_detail(&self, principal: &Principal) -> Result<FtpUser, UserDetailError> {
        let account = self
            .accounts
            .iter()
            .find(|a| a.ftp_username == principal.username)
            .ok_or_else(|| UserDetailError::UserNotFound {
                username: principal.username.clone(),
            })?;
        Ok(FtpUser {
            username: account.ftp_username.clone(),
            home: account.home.clone(),
            readonly: account.readonly,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_correct_password() {
        let salt = "00112233445566778899aabbccddeeff";
        let expected = hash_password("test123", salt);
        assert!(verify_password("test123", &expected, salt));
    }

    #[test]
    fn rejects_wrong_password() {
        let salt = "00112233445566778899aabbccddeeff";
        let expected = hash_password("test123", salt);
        assert!(!verify_password("wrong", &expected, salt));
    }

    #[test]
    fn rejects_empty_credentials() {
        assert!(!verify_password("x", "", ""));
        assert!(!verify_password("x", "abc", "not-hex"));
    }
}
