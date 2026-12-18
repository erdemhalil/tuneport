//! Persistence for the Spotify refresh token.
//!
//! The token lives in `{config_dir}/tuneport/spotify_token.json` with
//! restrictive permissions, is written atomically via a temporary file in
//! the same directory plus rename, and is never logged.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// Current on-disk token file version.
const TOKEN_FILE_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct StoredToken {
    version: u32,
    refresh_token: String,
}

/// Handle to the on-disk Spotify refresh token file.
#[derive(Clone)]
pub struct TokenStore {
    path: PathBuf,
}

impl fmt::Debug for TokenStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenStore")
            .field("path", &self.path)
            .finish()
    }
}

impl TokenStore {
    /// Resolves the default token file under `{config_dir}/tuneport/`.
    pub fn default_location() -> Result<Self> {
        let config_dir = dirs::config_dir().ok_or(Error::ConfigDirUnavailable)?;
        Ok(Self {
            path: config_dir.join("tuneport").join("spotify_token.json"),
        })
    }

    /// Uses an explicit token file path (primarily for tests and injected
    /// configurations).
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// The exact file path backing this store.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Loads the persisted refresh token. A missing file is `Ok(None)` (not
    /// connected); malformed content is an error telling the user to
    /// reconnect Spotify.
    pub async fn load_refresh_token(&self) -> Result<Option<String>> {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(source) => {
                return Err(Error::TokenStore {
                    path: self.path.clone(),
                    operation: "read token file",
                    source,
                });
            }
        };

        let stored: StoredToken =
            serde_json::from_slice(&bytes).map_err(|source| Error::TokenStoreMalformed {
                path: self.path.clone(),
                source,
            })?;

        if stored.version != TOKEN_FILE_VERSION {
            return Err(Error::TokenStoreInvalid {
                path: self.path.clone(),
                reason: format!("unsupported token file version {}", stored.version),
            });
        }
        if stored.refresh_token.is_empty() {
            return Err(Error::TokenStoreInvalid {
                path: self.path.clone(),
                reason: "refresh token is empty".to_owned(),
            });
        }

        Ok(Some(stored.refresh_token))
    }

    /// Atomically persists the refresh token with restrictive permissions.
    ///
    /// The file is written to a fresh temporary file in the same directory
    /// (restrictive permissions applied before the secret is written), synced,
    /// and renamed over the destination so readers never observe a partial
    /// file.
    pub async fn save_refresh_token(&self, refresh_token: &str) -> Result<()> {
        if refresh_token.is_empty() {
            return Err(Error::TokenStoreInvalid {
                path: self.path.clone(),
                reason: "refresh token is empty".to_owned(),
            });
        }

        let encoded = serde_json::to_vec_pretty(&StoredToken {
            version: TOKEN_FILE_VERSION,
            refresh_token: refresh_token.to_owned(),
        })
        .map_err(|source| Error::TokenStoreEncode {
            path: self.path.clone(),
            source,
        })?;

        let parent = self.path.parent().ok_or_else(|| Error::TokenStore {
            path: self.path.clone(),
            operation: "resolve token directory",
            source: io::Error::new(
                io::ErrorKind::InvalidInput,
                "token file path has no parent directory",
            ),
        })?;

        fs::create_dir_all(parent).map_err(|source| Error::TokenStore {
            path: self.path.clone(),
            operation: "create token directory",
            source,
        })?;

        let temp_path = temp_file_path(parent)?;
        let write_result = write_temp_token_file(&temp_path, &encoded);
        if let Err(error) = write_result {
            let _ = fs::remove_file(&temp_path);
            return Err(error);
        }

        if let Err(source) = fs::rename(&temp_path, &self.path) {
            let _ = fs::remove_file(&temp_path);
            return Err(Error::TokenStore {
                path: self.path.clone(),
                operation: "replace token file",
                source,
            });
        }

        Ok(())
    }
}

fn temp_file_path(parent: &Path) -> Result<PathBuf> {
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|error| Error::Random(error.to_string()))?;
    let suffix = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, random);
    Ok(parent.join(format!(
        ".spotify_token.json.tmp-{}-{suffix}",
        std::process::id()
    )))
}

fn write_temp_token_file(temp_path: &Path, contents: &[u8]) -> Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }

    let mut file = options
        .open(temp_path)
        .map_err(|source| Error::TokenStore {
            path: temp_path.to_owned(),
            operation: "create temporary token file",
            source,
        })?;

    #[cfg(windows)]
    restrict_windows_permissions(temp_path).map_err(|source| Error::TokenStore {
        path: temp_path.to_owned(),
        operation: "restrict token file permissions",
        source,
    })?;

    file.write_all(contents)
        .map_err(|source| Error::TokenStore {
            path: temp_path.to_owned(),
            operation: "write temporary token file",
            source,
        })?;
    file.sync_all().map_err(|source| Error::TokenStore {
        path: temp_path.to_owned(),
        operation: "sync temporary token file",
        source,
    })?;
    drop(file);

    Ok(())
}

#[cfg(windows)]
fn windows_system_tool(name: &str) -> PathBuf {
    let system_root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    system_root.join("System32").join(name)
}

/// Removes inherited ACEs from the file and grants the current user full
/// control via a protected DACL.
///
/// On non-elevated tokens this leaves a single explicit full-control ACE for
/// the current user. On elevated Administrator tokens, Windows' default DACL
/// can also leave explicit full-control ACEs for `NT AUTHORITY\\SYSTEM` and
/// `BUILTIN\\Administrators`; `/inheritance:r` strips inherited ACEs but not
/// those explicit entries. The expected restrictive result in both cases is a
/// protected DACL with no inherited ACEs, full control for the current user
/// (plus those trusted system principals when present), and no other
/// principals.
///
/// Implemented with the built-in `icacls` tool so the crate stays
/// `#![forbid(unsafe_code)]`. The ACL is applied to the empty temporary file
/// before the refresh token is written.
#[cfg(windows)]
fn restrict_windows_permissions(path: &Path) -> io::Result<()> {
    let sid = current_user_sid()?;
    let status = std::process::Command::new(windows_system_tool("icacls.exe"))
        .arg(path)
        .arg("/inheritance:r")
        .arg("/grant:r")
        .arg(format!("*{sid}:(F)"))
        .arg("/Q")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("failed to launch icacls to restrict token file permissions: {error}"),
            )
        })?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "icacls failed to restrict token file permissions (exit status {status})"
        )));
    }
    Ok(())
}

#[cfg(windows)]
fn current_user_sid() -> io::Result<String> {
    let output = std::process::Command::new(windows_system_tool("whoami.exe"))
        .args(["/user", "/fo", "csv", "/nh"])
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "whoami failed while resolving the current user SID (exit status {})",
            output.status
        )));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout.lines().next().unwrap_or_default();
    let sid = line
        .split(',')
        .nth(1)
        .map(|value| value.trim().trim_matches('"'))
        .filter(|value| {
            value.strip_prefix("S-1-").is_some_and(|rest| {
                !rest.is_empty()
                    && rest
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || byte == b'-')
            })
        })
        .ok_or_else(|| io::Error::other("whoami returned an unexpected user SID format"))?;
    Ok(sid.to_owned())
}

/// Principals Windows' default DACL may keep alongside the current user on
/// elevated tokens. Both must have full control if present.
#[cfg(all(windows, test))]
const WINDOWS_ALLOWED_EXTRA_PRINCIPALS: [&str; 2] =
    ["NT AUTHORITY\\SYSTEM", "BUILTIN\\Administrators"];

/// Validates `icacls` output for a saved token file.
///
/// Accepts a protected DACL (no `(I)` inherited ACEs) where every ACE is full
/// control (`(F)`) and belongs to the current user or one of the trusted
/// Windows system principals above. The current user must have a full-control
/// ACE; any other principal is rejected.
#[cfg(all(windows, test))]
fn validate_windows_token_acl(
    output: &str,
    token_path: &Path,
    current_user: &str,
) -> std::result::Result<(), String> {
    let path_text = token_path.to_string_lossy();
    let mut ace_count = 0usize;
    let mut current_user_has_full_control = false;

    for line in output.lines() {
        let trimmed = line.trim();
        if !trimmed.contains(":(") {
            continue;
        }
        ace_count += 1;

        // The first ACE line starts with the file path; continuation lines
        // start directly with the principal. Strip the path only when it is
        // actually present as a prefix.
        let acl_part = if !path_text.is_empty() {
            match trimmed.get(..path_text.len()) {
                Some(prefix) if prefix.eq_ignore_ascii_case(&path_text) => {
                    let rest = &trimmed[path_text.len()..];
                    if rest.chars().next().is_some_and(char::is_whitespace) {
                        rest.trim_start()
                    } else {
                        trimmed
                    }
                }
                _ => trimmed,
            }
        } else {
            trimmed
        };

        let Some((raw_account, raw_permissions)) = acl_part.split_once(":(") else {
            return Err(format!("could not parse ACE line: {trimmed}"));
        };
        let account = raw_account.trim();
        if account.is_empty() {
            return Err(format!("ACE line has no account: {trimmed}"));
        }
        let permissions = format!("({raw_permissions}");
        if permissions.contains("(I)") {
            return Err(format!(
                "token file ACL contains an inherited ACE for {account}: {trimmed}"
            ));
        }
        if permissions != "(F)" {
            return Err(format!(
                "token file ACE for {account} is not full control ({permissions}): {trimmed}"
            ));
        }

        let is_current_user = account.eq_ignore_ascii_case(current_user);
        let is_allowed_extra = WINDOWS_ALLOWED_EXTRA_PRINCIPALS
            .iter()
            .any(|allowed| account.eq_ignore_ascii_case(allowed));
        if !is_current_user && !is_allowed_extra {
            return Err(format!(
                "token file ACL grants access to unexpected principal `{account}`: {trimmed}"
            ));
        }
        if is_current_user {
            current_user_has_full_control = true;
        }
    }

    if ace_count == 0 {
        return Err(format!("icacls output contained no ACE lines: {output}"));
    }
    if !current_user_has_full_control {
        return Err(format!(
            "token file ACL lacks a full-control ACE for current user `{current_user}`: {output}"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::spotify::test_support::TestDir;

    fn token_store_in_temp() -> (TestDir, TokenStore) {
        let dir = TestDir::new();
        let path = dir.path().join("tuneport").join("spotify_token.json");
        (dir, TokenStore::at(path))
    }

    #[test]
    fn default_location_is_under_config_dir_tuneport() {
        let store = TokenStore::default_location().unwrap();
        let expected_suffix = Path::new("tuneport").join("spotify_token.json");
        assert!(store.path().ends_with(&expected_suffix));
        if let Some(config_dir) = dirs::config_dir() {
            assert!(store.path().starts_with(config_dir));
        }
    }

    #[tokio::test]
    async fn save_and_load_round_trip_with_restrictive_permissions() {
        let (_dir, store) = token_store_in_temp();
        store
            .save_refresh_token("refresh-secret-value")
            .await
            .unwrap();

        assert_eq!(
            store.load_refresh_token().await.unwrap().as_deref(),
            Some("refresh-secret-value")
        );
        let bytes = fs::read(store.path()).unwrap();
        let parsed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(parsed["version"], 1);
        assert_eq!(parsed["refresh_token"], "refresh-secret-value");

        assert_restrictive_permissions(store.path());
        assert_no_temp_files(store.path().parent().unwrap());
    }

    #[tokio::test]
    async fn overwriting_token_replaces_atomically_and_keeps_permissions() {
        let (_dir, store) = token_store_in_temp();
        store
            .save_refresh_token("first-refresh-token")
            .await
            .unwrap();
        store
            .save_refresh_token("second-refresh-token")
            .await
            .unwrap();

        assert_eq!(
            store.load_refresh_token().await.unwrap().as_deref(),
            Some("second-refresh-token")
        );
        let parsed: serde_json::Value =
            serde_json::from_slice(&fs::read(store.path()).unwrap()).unwrap();
        assert_eq!(parsed["refresh_token"], "second-refresh-token");
        assert_restrictive_permissions(store.path());
        assert_no_temp_files(store.path().parent().unwrap());
    }

    #[tokio::test]
    async fn missing_token_file_loads_as_none() {
        let (_dir, store) = token_store_in_temp();
        assert_eq!(store.load_refresh_token().await.unwrap(), None);
    }

    #[tokio::test]
    async fn malformed_token_file_requires_reconnect() {
        let (_dir, store) = token_store_in_temp();
        fs::create_dir_all(store.path().parent().unwrap()).unwrap();
        fs::write(store.path(), b"{not valid json").unwrap();

        let error = store.load_refresh_token().await.unwrap_err();
        match &error {
            Error::TokenStoreMalformed { path, .. } => assert_eq!(path, store.path()),
            other => panic!("unexpected error: {other:?}"),
        }
        assert!(
            error.to_string().contains("reconnect Spotify"),
            "display should direct the user to reconnect: {error}"
        );
    }

    #[tokio::test]
    async fn token_file_with_invalid_version_or_empty_token_requires_reconnect() {
        let (_dir, store) = token_store_in_temp();
        fs::create_dir_all(store.path().parent().unwrap()).unwrap();

        fs::write(
            store.path(),
            br#"{"version": 99, "refresh_token": "secret-value"}"#,
        )
        .unwrap();
        let error = store.load_refresh_token().await.unwrap_err();
        assert!(matches!(error, Error::TokenStoreInvalid { .. }));
        assert!(error.to_string().contains("reconnect Spotify"));
        assert!(!error.to_string().contains("secret-value"));

        fs::write(store.path(), br#"{"version": 1, "refresh_token": ""}"#).unwrap();
        let error = store.load_refresh_token().await.unwrap_err();
        assert!(matches!(error, Error::TokenStoreInvalid { .. }));
        assert!(error.to_string().contains("reconnect Spotify"));
    }

    #[tokio::test]
    async fn failed_save_error_includes_operation_and_redacts_secret() {
        let dir = TestDir::new();
        // A regular file where the parent directory should be makes
        // create_dir_all fail without touching the filesystem outside the test.
        let blocker = dir.path().join("not-a-directory");
        fs::write(&blocker, b"x").unwrap();
        let store = TokenStore::at(blocker.join("tuneport").join("spotify_token.json"));

        let error = store
            .save_refresh_token("super-secret-refresh-token")
            .await
            .unwrap_err();
        match &error {
            Error::TokenStore {
                path, operation, ..
            } => {
                assert_eq!(path, store.path());
                assert_eq!(*operation, "create token directory");
            }
            other => panic!("unexpected error: {other:?}"),
        }
        let rendered = format!("{error} {error:?}");
        assert!(!rendered.contains("super-secret-refresh-token"));
    }

    #[tokio::test]
    async fn save_rejects_empty_refresh_token() {
        let (_dir, store) = token_store_in_temp();
        let error = store.save_refresh_token("").await.unwrap_err();
        assert!(matches!(error, Error::TokenStoreInvalid { .. }));
        assert!(!store.path().exists());
    }

    fn assert_no_temp_files(directory: &Path) {
        let entries: Vec<_> = fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(
            entries,
            vec![std::ffi::OsString::from("spotify_token.json")],
            "only the final token file should remain after atomic writes"
        );
    }

    #[cfg(unix)]
    fn assert_restrictive_permissions(path: &Path) {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "token file mode should be 0600");
    }

    #[cfg(windows)]
    fn assert_restrictive_permissions(path: &Path) {
        let output = std::process::Command::new(windows_system_tool("icacls.exe"))
            .arg(path)
            .output()
            .unwrap();
        assert!(output.status.success(), "icacls failed for token file");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let account = current_user_account();
        validate_windows_token_acl(&stdout, path, &account)
            .unwrap_or_else(|reason| panic!("restrictive ACL check failed: {reason}"));
    }

    #[cfg(windows)]
    fn current_user_account() -> String {
        let output = std::process::Command::new(windows_system_tool("whoami.exe"))
            .args(["/user", "/fo", "csv", "/nh"])
            .output()
            .unwrap();
        assert!(output.status.success());
        let stdout = String::from_utf8_lossy(&output.stdout);
        stdout
            .lines()
            .next()
            .and_then(|line| line.split(',').next())
            .map(|field| field.trim().trim_matches('"').to_owned())
            .ok_or_else(|| "whoami returned no account".to_owned())
            .unwrap()
    }

    #[cfg(windows)]
    const SAMPLE_TOKEN_PATH: &str =
        r"C:\Users\local\AppData\Local\Temp\tuneport-test-1\tuneport\spotify_token.json";

    #[cfg(windows)]
    #[test]
    fn windows_acl_accepts_local_single_current_user_ace() {
        let output = format!(
            "{SAMPLE_TOKEN_PATH} local\\user:(F)\n\nSuccessfully processed 1 files; Failed processing 0 files\n"
        );
        assert!(
            validate_windows_token_acl(&output, Path::new(SAMPLE_TOKEN_PATH), "local\\user")
                .is_ok()
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_acl_accepts_elevated_runner_default_dacl_aces() {
        let output = format!(
            "{SAMPLE_TOKEN_PATH} NT AUTHORITY\\SYSTEM:(F)\n                                                                                       BUILTIN\\Administrators:(F)\n                                                                                       runnervm8z2it\\runneradmin:(F)\n\nSuccessfully processed 1 files; Failed processing 0 files\n"
        );
        // Principal matching is case-insensitive.
        assert!(
            validate_windows_token_acl(
                &output,
                Path::new(SAMPLE_TOKEN_PATH),
                "RUNNERVM8Z2IT\\RunnerAdmin"
            )
            .is_ok()
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_acl_rejects_other_principals() {
        for principal in [
            "Everyone",
            "BUILTIN\\Users",
            "NT AUTHORITY\\Authenticated Users",
            "DESKTOP-TEST\\otheruser",
        ] {
            let output = format!(
                "{SAMPLE_TOKEN_PATH} local\\user:(F)\n                                                                                       {principal}:(F)\n"
            );
            let error =
                validate_windows_token_acl(&output, Path::new(SAMPLE_TOKEN_PATH), "local\\user")
                    .unwrap_err();
            assert!(
                error.contains(principal),
                "expected principal {principal} to be rejected, got: {error}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_acl_rejects_inherited_aces() {
        let output = format!("{SAMPLE_TOKEN_PATH} local\\user:(I)(F)\n");
        let error =
            validate_windows_token_acl(&output, Path::new(SAMPLE_TOKEN_PATH), "local\\user")
                .unwrap_err();
        assert!(error.contains("inherited"), "unexpected error: {error}");
    }

    #[cfg(windows)]
    #[test]
    fn windows_acl_requires_current_user_full_control() {
        let missing_current_user = format!(
            "{SAMPLE_TOKEN_PATH} NT AUTHORITY\\SYSTEM:(F)\n                                                                                       BUILTIN\\Administrators:(F)\n"
        );
        let error = validate_windows_token_acl(
            &missing_current_user,
            Path::new(SAMPLE_TOKEN_PATH),
            "local\\user",
        )
        .unwrap_err();
        assert!(error.contains("local\\user"), "unexpected error: {error}");

        let not_full_control = format!("{SAMPLE_TOKEN_PATH} local\\user:(RX)\n");
        let error = validate_windows_token_acl(
            &not_full_control,
            Path::new(SAMPLE_TOKEN_PATH),
            "local\\user",
        )
        .unwrap_err();
        assert!(error.contains("full control"), "unexpected error: {error}");

        let empty = "Successfully processed 1 files; Failed processing 0 files\n";
        let error = validate_windows_token_acl(empty, Path::new(SAMPLE_TOKEN_PATH), "local\\user")
            .unwrap_err();
        assert!(error.contains("no ACE lines"), "unexpected error: {error}");
    }

    #[cfg(windows)]
    #[test]
    fn windows_acl_rejects_extra_permission_entries() {
        let output = format!(
            "{SAMPLE_TOKEN_PATH} local\\user:(F)\n                                                                                       Everyone:(RX)\n"
        );
        let error =
            validate_windows_token_acl(&output, Path::new(SAMPLE_TOKEN_PATH), "local\\user")
                .unwrap_err();
        assert!(
            error.contains("not full control"),
            "unexpected error: {error}"
        );
    }

    #[cfg(not(any(unix, windows)))]
    fn assert_restrictive_permissions(_path: &Path) {}
}
