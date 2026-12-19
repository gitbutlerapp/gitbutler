//! These are stateless and global, while discouraging storing secrets
//! in memory beyond their use.

use std::sync::Mutex;

use anyhow::Result;

use crate::Sensitive;

/// Determines how a secret's name should be modified to produce a namespace.
///
/// Namespaces can be used to partition secrets, depending on some criteria.
#[derive(Debug, Clone, Copy)]
pub enum Namespace {
    /// Each application build, like `dev`, `production` and `nightly` have their
    /// own set of secrets. They do not overlap, which reflects how data-files
    /// are stored as well.
    BuildKind,
    /// All secrets are in a single namespace. There is no partitioning.
    /// This can be useful for secrets to be shared across all build kinds.
    Global,
}

/// Persist `secret` in `namespace` so that it can be retrieved by the given `handle`.
pub fn persist(handle: &str, secret: &Sensitive<String>, namespace: Namespace) -> Result<()> {
    let entry = entry_for(handle, namespace)?;
    if secret.0.is_empty() {
        entry.delete_credential()?;
    } else {
        entry.set_password(&secret.0)?;
    }
    Ok(())
}

/// Obtain the previously [stored](persist()) secret known as `handle` from `namespace`.
pub fn retrieve(handle: &str, namespace: Namespace) -> Result<Option<Sensitive<String>>> {
    match entry_for(handle, namespace)
        .map_err(annotate_keychain_error)?
        .get_password()
    {
        Ok(secret) => Ok(Some(Sensitive(secret))),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(err) => Err(annotate_keychain_error(err.into())),
    }
}

fn annotate_keychain_error(err: anyhow::Error) -> anyhow::Error {
    let err_string = err.to_string();

    if cfg!(target_os = "linux") {
        // We could try to match on the original, but due to a lack of testing
        // we have to blanket-catch these errors in multiple places.
        // This is fine, except for when we might be dependent on the locale.
        // If this is an issue, actually test this.
        if err_string.contains(" org.freedesktop.secrets ")
            || err_string.contains("no secret service provider or dbus session found")
            // This is supposed to prevent the DBus-Error to trigger a popup on CI which disturbs E2E tests.
            // Ideally, e2e could be made to auto-confirm this particular message after a timeout, maybe?
            || (!cfg!(debug_assertions)
                && ["zbus error", "zbus fdo error"]
                    .iter()
                    .any(|prefix| err_string.contains(prefix)))
        {
            // Attach an explicit, stable message alongside the Code so the
            // frontend/telemetry see a human-readable label instead of the raw
            // DBus error string (which varies by distro/locale and leaks the
            // i18n translation key into PostHog).
            return err.context(but_error::Context::new_static(
                but_error::Code::SecretKeychainNotFound,
                "System keychain is not available",
            ));
        } else if err_string.contains("SS error: result not returned from SS API") {
            return err.context(but_error::Context::new_static(
                but_error::Code::MissingLoginKeychain,
                "Login keychain is missing",
            ));
        }
    }

    // On macOS/Windows the platform-level keychain is always present, so we
    // don't have a dedicated Code for these cases. Still attach a stable
    // English label so PostHog can aggregate these instead of bucketing
    // every localized platform error separately. Linux errors that didn't
    // match a known shape fall through here too.
    err.context(but_error::Context::new_static(
        but_error::Code::Unknown,
        "System keychain access failed",
    ))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::annotate_keychain_error;
    use but_error::{Code, Context};

    #[test]
    fn missing_login_keychain_from_secret_service() {
        let err =
            annotate_keychain_error(anyhow::anyhow!("SS error: result not returned from SS API"));
        assert_eq!(
            err.downcast_ref::<Context>().unwrap().code,
            Code::MissingLoginKeychain,
            "a missing Secret Service collection must retain its stable error code"
        );
    }

    #[test]
    fn dbus_errors_keep_build_specific_classification() {
        for message in [
            "zbus error: connection refused",
            "zbus fdo error: connection refused",
        ] {
            let err = annotate_keychain_error(anyhow::anyhow!(message));
            assert_eq!(
                err.downcast_ref::<Context>().unwrap().code,
                if cfg!(debug_assertions) {
                    Code::Unknown
                } else {
                    Code::SecretKeychainNotFound
                },
                "D-Bus errors must retain the release-only keychain classification"
            );
        }
    }

    #[test]
    fn unavailable_secret_service() {
        let err = annotate_keychain_error(anyhow::anyhow!(
            "no secret service provider or dbus session found"
        ));
        assert_eq!(
            err.downcast_ref::<Context>().unwrap().code,
            Code::SecretKeychainNotFound,
            "an unavailable Secret Service must keep its stable error code"
        );
    }
}

pub fn delete(handle: &str, namespace: Namespace) -> Result<()> {
    match entry_for(handle, namespace)
        .map_err(annotate_keychain_error)?
        .delete_credential()
    {
        Ok(_) => Ok(()),
        Err(keyring::Error::NoEntry) => {
            // Fail silently if it doesn't exist.
            Ok(())
        }
        Err(err) => Err(annotate_keychain_error(err.into())),
    }
}

/// Use this `identifier` as 'namespace' for identifying secrets.
/// Each namespace has its own set of secrets, useful for different application versions.
///
/// Note that the namespace will be `development` if `identifier` is empty (or wasn't set).
pub fn set_application_namespace(identifier: impl Into<String>) {
    *NAMESPACE.lock().unwrap() = identifier.into();

    // In debug builds, use a git-credential based implementation when platform keychains are
    // either noisy (macOS rebuild prompts) or unavailable (headless e2e Linux containers).
    // Release builds keep using the platform keychain.
    // HACK: we do this here because it's always called by client binaries, and we want it to work
    //       equally there and automatically.
    if cfg!(debug_assertions)
        && (cfg!(target_os = "macos") || std::env::var_os("E2E_TEST_APP_DATA_DIR").is_some())
    {
        git_credentials::setup().ok();
    }
}

fn entry_for(handle: &str, namespace: Namespace) -> Result<keyring::Entry> {
    let ns = match namespace {
        Namespace::BuildKind => NAMESPACE.lock().unwrap().clone(),
        Namespace::Global => "gitbutler".into(),
    };
    Ok(keyring::Entry::new(
        &format!(
            "{prefix}-{handle}",
            prefix = if ns.is_empty() { "development" } else { &ns }
        ),
        "GitButler",
    )?)
}

/// How to further specialize secrets to avoid name clashes in the globally shared keystore.
static NAMESPACE: Mutex<String> = Mutex::new(String::new());

/// A simple file-based credentials store where each key maps to a filepath with a file containing
/// only the value. As the amount of credentials is generally small, this gives a very simple
/// concurrency model.
///
/// This is only available on Linux and is only meant to be used for the `but` CLI, with the
/// intention of more easily supporting headless Linux runtimes that most often lack a
/// D-Bus-connected Secret Service.
#[cfg(target_os = "linux")]
pub mod file_credentials {
    use std::{
        any::Any,
        fs::{DirBuilder, metadata, read_to_string, remove_file},
        io,
        os::unix::fs::{DirBuilderExt, MetadataExt},
        path::{Path, PathBuf},
    };

    use anyhow::{bail, ensure};
    use keyring::credential::{CredentialApi, CredentialBuilderApi};
    use sha2::{Digest, Sha256};

    struct Entry(PathBuf);

    impl AsRef<Path> for Entry {
        fn as_ref(&self) -> &Path {
            &self.0
        }
    }

    impl CredentialApi for Entry {
        fn set_password(&self, password: &str) -> keyring::Result<()> {
            but_utils::write(self.as_ref(), password)
                .map_err(|err| keyring::Error::PlatformFailure(err.into_boxed_dyn_error()))?;
            Ok(())
        }

        fn get_password(&self) -> keyring::Result<String> {
            let content = read_to_string(self.as_ref()).map_err(|err| match err.kind() {
                io::ErrorKind::NotFound => keyring::Error::NoEntry,
                _ => keyring::Error::PlatformFailure(err.into()),
            })?;
            Ok(content)
        }

        fn set_secret(&self, _password: &[u8]) -> keyring::Result<()> {
            unreachable!("unused")
        }

        fn get_secret(&self) -> keyring::Result<Vec<u8>> {
            unreachable!("unused")
        }

        fn delete_credential(&self) -> keyring::Result<()> {
            remove_file(self.as_ref()).map_err(|err| match err.kind() {
                io::ErrorKind::NotFound => keyring::Error::NoEntry,
                _ => keyring::Error::PlatformFailure(err.into()),
            })
        }

        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    pub(super) struct Builder {
        pub(super) store: PathBuf,
    }

    impl CredentialBuilderApi for Builder {
        fn build(
            &self,
            _target: Option<&str>,
            service: &str,
            _user: &str,
        ) -> keyring::Result<Box<keyring::Credential>> {
            // Turn into hex to make the key guaranteed to be path safe
            let handle_hex = Sha256::digest(service);
            let path = self.store.join(format!("{handle_hex:x}"));
            Ok(Box::new(Entry(path)))
        }

        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    pub fn setup<P: AsRef<Path>>(credentials_directory: P) -> anyhow::Result<()> {
        let mut builder = DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder.create(&credentials_directory)?;

        let stat = metadata(&credentials_directory)?;
        ensure!(
            stat.is_dir(),
            "Successfully created a directory at {:?} - must be a directory!",
            credentials_directory.as_ref()
        );

        let euid = nix::unistd::Uid::effective().as_raw();
        let dir_uid = stat.uid();
        if dir_uid != euid {
            bail!(
                "Bad owner {dir_uid} of credentials directory {:?}. Must be owned by current user {euid}.",
                credentials_directory.as_ref()
            );
        }

        // If the directory already existed OR there is a umask restriction on the owner's bits, it
        // may not have the correct permissions. We don't want to change the permissions of an
        // existing directory nor forcibly override a umask, but the app won't work properly if we
        // don't have rwx on the credentials directory and we don't want to store secrets in it if
        // there are overly permissive permissions. So we bail with an informative error.
        let mode = stat.mode();
        if (mode & 0o777) != 0o700 {
            bail!(
                "Bad permissions 0{mode:o} on credentials directory {:?}. Must be 0700.",
                credentials_directory.as_ref()
            )
        }

        let builder = Builder {
            store: credentials_directory.as_ref().to_owned(),
        };
        keyring::set_default_credential_builder(Box::new(builder));
        Ok(())
    }
}

/// A keystore that uses git-credentials under to hood. It's useful on Systems that nag the user
/// with popups if the underlying binary changes, and is available if `git` can be found and executed.
pub mod git_credentials {
    use std::{any::Any, sync::Arc};

    use anyhow::Result;
    use keyring::{
        Credential,
        credential::{CredentialApi, CredentialBuilderApi, CredentialPersistence},
    };
    use tracing::instrument;

    pub(super) struct Store(gix::config::File);

    impl Store {
        /// Create an instance from the effective global Git configuration.
        fn from_globals() -> Result<Self> {
            let mut options = gix::open::Options::default();
            // The helper is often configured in the git installation's own config
            // (Homebrew's `/opt/homebrew/etc/gitconfig`), which is skipped by default.
            options.permissions.config.git_binary = true;
            Ok(Store(gix::config(None, &options)?))
        }

        /// Provide credentials preconfigured for the given secrets `handle`.
        /// They can then be queried.
        fn credentials(
            &self,
            handle: &str,
            password: Option<&str>,
        ) -> Result<(
            gix::credentials::helper::Cascade,
            gix::credentials::helper::Action,
            gix::prompt::Options,
        )> {
            let url = gix::Url::from_parts(
                gix::url::Scheme::Https,
                Some("gitbutler-secrets".into()),
                password.map(ToOwned::to_owned),
                Some("gitbutler.com".into()),
                None,
                format!("/{handle}").into(),
                false,
            )?;
            gix::config::credential_helpers(
                url.to_bstring().as_ref(),
                &self.0,
                true,
                &mut gix::config::section::is_trusted,
                gix::open::permissions::Environment::isolated(),
                true, /* use http path by default */
            )
            .map(|mut t| {
                let ctx = t.1.context_mut().expect("get always has context");
                // Assure the context has fields for all parts in the URL, even
                // if later we choose to use store or erase actions.
                // Usually these are naturally populated,
                // but not if we do everything by hand.
                // This is not a shortcoming in `gitoxide` - it simply doesn't touch
                // the output of previous invocations to not unintentionally affect them.
                ctx.destructure_url_in_place(true /* use http path */)
                    .expect("input URL is valid");
                t.2.mode = gix::prompt::Mode::Disable;
                t
            })
            .map_err(Into::into)
        }
    }

    pub(super) type SharedStore = Arc<Store>;

    struct Entry {
        handle: String,
        store: SharedStore,
    }

    impl CredentialApi for Entry {
        #[instrument(skip(self, password), err(Debug))]
        fn set_password(&self, password: &str) -> keyring::Result<()> {
            // credential helper on macos can't overwrite existing values apparently, workaround that.
            #[cfg(target_os = "macos")]
            self.delete_credential().ok();
            let (mut cascade, action, prompt) = self
                .store
                .credentials(&self.handle, Some(password))
                .map_err(|err| keyring::Error::PlatformFailure(err.into()))?;
            let ctx = action.context().expect("available for get").to_owned();
            let action = gix::credentials::helper::NextAction::from(ctx).store();
            cascade
                .invoke(action, prompt)
                .map_err(|err| keyring::Error::PlatformFailure(err.into()))?;
            Ok(())
        }

        #[instrument(skip(self), level = "trace")]
        fn get_password(&self) -> keyring::Result<String> {
            let (mut cascade, get_action, prompt) = self
                .store
                .credentials(&self.handle, None)
                .map_err(|err| keyring::Error::PlatformFailure(err.into()))?;
            match cascade.invoke(get_action, prompt) {
                Ok(Some(out)) => match out.credentials {
                    gix::sec::identity::Credentials::UsernamePassword { password, .. } => {
                        Ok(password)
                    }
                    gix::sec::identity::Credentials::Encoded { .. } => Err(keyring::Error::NoEntry),
                },
                Ok(None) => Err(keyring::Error::NoEntry),
                Err(err) => {
                    tracing::debug!(err = ?err, "credential-helper invoke failed - usually this means it wanted to prompt which is disabled");
                    Err(keyring::Error::NoEntry)
                }
            }
        }

        fn as_any(&self) -> &dyn Any {
            self
        }

        fn set_secret(&self, _password: &[u8]) -> keyring::Result<()> {
            unreachable!("unused")
        }

        fn get_secret(&self) -> keyring::Result<Vec<u8>> {
            unreachable!("unused")
        }

        #[instrument(skip(self), err(Debug))]
        fn delete_credential(&self) -> keyring::Result<()> {
            let (mut cascade, action, prompt) = self
                .store
                .credentials(&self.handle, None)
                .map_err(|err| keyring::Error::PlatformFailure(err.into()))?;
            let ctx = action.context().expect("available for get").to_owned();
            let action = gix::credentials::helper::NextAction::from(ctx).erase();
            cascade
                .invoke(action, prompt)
                .map_err(|err| keyring::Error::PlatformFailure(err.into()))?;
            Ok(())
        }
    }

    pub(super) struct Builder {
        pub(super) store: SharedStore,
    }

    impl CredentialBuilderApi for Builder {
        fn build(
            &self,
            _target: Option<&str>,
            service: &str,
            _user: &str,
        ) -> keyring::Result<Box<Credential>> {
            let credential = Entry {
                handle: service.to_string(),
                store: self.store.clone(),
            };
            Ok(Box::new(credential))
        }

        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        /// We keep information in memory
        fn persistence(&self) -> CredentialPersistence {
            CredentialPersistence::UntilReboot
        }
    }

    /// Initialize the credentials store so that secrets are using `git credential`.
    #[instrument(err(Debug))]
    pub fn setup() -> Result<()> {
        let store = Arc::new(Store::from_globals()?);
        keyring::set_default_credential_builder(Box::new(Builder { store }));
        Ok(())
    }

    #[cfg(all(test, unix))]
    mod tests {
        use super::*;

        #[test]
        fn retrieves_passwords_without_treating_encoded_credentials_as_passwords() -> Result<()> {
            for (fields, password) in [
                (
                    r"username=gitbutler-secrets\\npassword=stored-password\\n",
                    Some("stored-password"),
                ),
                (
                    r"capability[]=authtype\\nauthtype=Bearer\\ncredential=encoded-secret\\n",
                    None,
                ),
            ] {
                let config = format!(
                    "[credential]\nhelper = \"!f() {{ cat >/dev/null; printf '{fields}'; }}; f\"\n"
                );
                let entry = Entry {
                    handle: "isolated-test".into(),
                    store: Arc::new(Store(gix::config::File::try_from(config.as_str())?)),
                };
                match password {
                    Some(password) => assert_eq!(
                        entry.get_password()?,
                        password,
                        "the helper's stored password survives the credentials API change"
                    ),
                    None => assert!(
                        matches!(entry.get_password(), Err(keyring::Error::NoEntry)),
                        "encoded authentication has no stored password to retrieve"
                    ),
                }
            }
            Ok(())
        }
    }
}
