//! Shared JSON types and utilities to produce decent JSON from API types.
//!
//! This module is reserved for general-purpose transport helpers and JSON types
//! that are shared across API modules.
//!
//! If a JSON type only mirrors one API submodule, define it next to that API in
//! a local `json` module instead of adding it here. See `crate::branch::json`,
//! `crate::commit::json`, and `crate::diff::json` for the intended pattern.
pub use error::{Error, ToJsonError, UnmarkedError};
use gix::refs::Target;
use schemars::{self, JsonSchema};
use serde::{Deserialize, Serialize};

mod hex_hash {
    use std::{ops::Deref, str::FromStr};

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    /// A type that deserializes a hexadecimal hash into an object id automatically.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub struct HexHash(pub gix::ObjectId);

    impl From<HexHash> for gix::ObjectId {
        fn from(value: HexHash) -> Self {
            value.0
        }
    }

    impl From<gix::ObjectId> for HexHash {
        fn from(value: gix::ObjectId) -> Self {
            HexHash(value)
        }
    }

    impl Deref for HexHash {
        type Target = gix::ObjectId;

        fn deref(&self) -> &Self::Target {
            &self.0
        }
    }

    impl<'de> Deserialize<'de> for HexHash {
        fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
        where
            D: Deserializer<'de>,
        {
            let hex = String::deserialize(deserializer)?;
            gix::ObjectId::from_str(&hex)
                .map(HexHash)
                .map_err(serde::de::Error::custom)
        }
    }

    impl Serialize for HexHash {
        fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            serializer.serialize_str(&self.0.to_hex().to_string())
        }
    }

    /// A hexadecimal string, as [`HexHash`] serializes.
    impl schemars::JsonSchema for HexHash {
        fn schema_name() -> std::borrow::Cow<'static, str> {
            "HexHash".into()
        }

        fn inline_schema() -> bool {
            true
        }

        fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
            String::json_schema(generator)
        }
    }

    mod stringy {
        use std::str::FromStr;

        use schemars::JsonSchema;
        use serde::{Deserialize, Deserializer, Serialize, Serializer};

        /// A type that deserializes a hexadecimal hash into a string, unchanged.
        /// This is to workaround `schemars` which doesn't (always) work with transformations.
        #[derive(Debug, Clone, JsonSchema)]
        pub struct HexHashString(String);

        impl TryFrom<HexHashString> for gix::ObjectId {
            type Error = gix::Error;

            fn try_from(value: HexHashString) -> Result<Self, Self::Error> {
                value.0.parse()
            }
        }

        impl From<gix::ObjectId> for HexHashString {
            fn from(value: gix::ObjectId) -> Self {
                HexHashString(value.to_hex().to_string())
            }
        }

        impl<'de> Deserialize<'de> for HexHashString {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: Deserializer<'de>,
            {
                let hex = String::deserialize(deserializer)?;
                gix::ObjectId::from_str(&hex)
                    .map(|_| HexHashString(hex))
                    .map_err(serde::de::Error::custom)
            }
        }

        impl Serialize for HexHashString {
            fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
            where
                S: Serializer,
            {
                serializer.serialize_str(&self.0)
            }
        }
    }
    pub use stringy::HexHashString;

    mod change_id_hash {
        use bstr::ByteSlice;
        use but_core::ChangeId;

        pub struct ChangeIdString(pub ChangeId);

        impl From<ChangeId> for ChangeIdString {
            fn from(value: ChangeId) -> Self {
                Self(value)
            }
        }

        impl serde::Serialize for ChangeIdString {
            fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
            where
                S: serde::Serializer,
            {
                self.0.as_bstr().to_str_lossy().serialize(serializer)
            }
        }

        /// A string, as [`ChangeIdString`] serializes.
        impl schemars::JsonSchema for ChangeIdString {
            fn schema_name() -> std::borrow::Cow<'static, str> {
                "ChangeId".into()
            }

            fn inline_schema() -> bool {
                true
            }

            fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
                String::json_schema(generator)
            }
        }
    }
    pub use change_id_hash::ChangeIdString;

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn hex_hash() {
            let hex_str = "5c69907b1244089142905dba380371728e2e8160";
            let expected = gix::ObjectId::from_str(hex_str).expect("valid SHA1 hex-string");
            let actual =
                serde_json::from_str::<HexHash>(&format!("\"{hex_str}\"")).expect("input is valid");
            assert_eq!(actual.0, expected);

            let actual = serde_json::to_string(&actual);
            assert_eq!(
                actual.unwrap(),
                "\"5c69907b1244089142905dba380371728e2e8160\""
            );
        }
    }
}
pub use hex_hash::{ChangeIdString, HexHash, HexHashString};

#[cfg(feature = "export-schema")]
but_schemars::register_sdk_type!(HexHashString);

/// Shared JSON transport type for mutation workspace results.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "export-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceState {
    /// Commits that were replaced by the operation. Maps `oldId -> newId`.
    #[cfg_attr(
        feature = "export-schema",
        schemars(with = "std::collections::BTreeMap<String, String>")
    )]
    pub replaced_commits: std::collections::BTreeMap<HexHash, HexHash>,
    /// The post-operation workspace view presented to the frontend.
    #[cfg(not(feature = "graph-workspace"))]
    pub head_info: but_workspace::ui::RefInfo,
    /// The post-operation workspace view presented to the frontend, as the
    /// rendered graph projection.
    #[cfg(feature = "graph-workspace")]
    pub graph_workspace: but_workspace::ui::workspace::DetailedGraphWorkspace,
    /// The checkouts whose uncommitted changes now carry conflict markers.
    pub conflicted_checkouts: Vec<ConflictedCheckout>,
}

#[cfg(feature = "export-schema")]
but_schemars::register_sdk_type!(WorkspaceState);

/// A checkout whose uncommitted changes conflicted with the commit it moved to.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "export-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", tag = "type", content = "subject")]
pub enum ConflictedCheckout {
    /// The main worktree of the project.
    Head,
    /// A linked worktree.
    #[serde(rename_all = "camelCase")]
    Worktree {
        /// The stable worktree name, i.e. the directory name under `$GIT_COMMON_DIR/worktrees/`.
        #[serde(with = "but_serde::bstring_lossy")]
        #[cfg_attr(
            feature = "export-schema",
            schemars(schema_with = "but_schemars::bstring_lossy")
        )]
        name: gix::bstr::BString,
        /// The worktree checkout directory.
        #[serde(with = "but_serde::path_lossy")]
        #[cfg_attr(feature = "export-schema", schemars(with = "String"))]
        path: std::path::PathBuf,
    },
}

#[cfg(feature = "export-schema")]
but_schemars::register_sdk_type!(ConflictedCheckout);

impl From<but_rebase::graph_rebase::ConflictedCheckout> for ConflictedCheckout {
    fn from(value: but_rebase::graph_rebase::ConflictedCheckout) -> Self {
        match value {
            but_rebase::graph_rebase::ConflictedCheckout::Head => Self::Head,
            but_rebase::graph_rebase::ConflictedCheckout::Worktree { name, path } => {
                Self::Worktree { name, path }
            }
        }
    }
}

impl TryFrom<crate::WorkspaceState> for WorkspaceState {
    type Error = anyhow::Error;

    fn try_from(value: crate::WorkspaceState) -> Result<Self, Self::Error> {
        Ok(Self {
            replaced_commits: value
                .replaced_commits
                .into_iter()
                .map(|(old, new)| (HexHash::from(old), HexHash::from(new)))
                .collect(),
            #[cfg(not(feature = "graph-workspace"))]
            head_info: value.head_info.try_into()?,
            #[cfg(feature = "graph-workspace")]
            graph_workspace: value.graph_workspace,
            conflicted_checkouts: value
                .conflicted_checkouts
                .into_iter()
                .map(Into::into)
                .collect(),
        })
    }
}

mod error {
    //! Utilities to control which errors show in the frontend.
    //!
    //! ## How to use this
    //!
    //! Just make sure this `Error` type is used for each provided `tauri` command. The rest happens automatically
    //! such that [context](gitbutler_error::error::Context) is handled correctly.
    //!
    //! ### Interfacing with `tauri` using `Error`
    //!
    //! `tauri` serializes backend errors and makes these available as JSON objects to the frontend. The format
    //! is an implementation detail, but here it's implemented to turn each `Error` into a dict with `code`
    //! and `message` fields.
    //!
    //! The values in these fields are controlled by attaching context, please [see the `error` docs](gitbutler_error::error))
    //! on how to do this.

    use std::borrow::Cow;

    use but_error::AnyhowContextExt;
    use serde::{Serialize, ser::SerializeMap};

    /// An error type for serialization which isn't expected to carry a code.
    #[derive(Debug)]
    pub struct UnmarkedError(anyhow::Error);

    impl<T> From<T> for UnmarkedError
    where
        T: std::error::Error + Send + Sync + 'static,
    {
        fn from(err: T) -> Self {
            Self(err.into())
        }
    }

    impl Serialize for UnmarkedError {
        fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
        where
            S: serde::Serializer,
        {
            let ctx = self.0.custom_context_or_error_chain();

            let mut map = serializer.serialize_map(Some(2))?;
            map.serialize_entry("code", &ctx.code.to_string())?;
            let message = ctx.message.unwrap_or_else(|| {
                self.0
                    .source()
                    .map(|err| Cow::Owned(err.to_string()))
                    .unwrap_or_else(|| Cow::Borrowed("Something went wrong"))
            });
            map.serialize_entry("message", &message)?;
            map.end()
        }
    }

    /// An error type for serialization, dynamically extracting context information during serialization,
    /// meant for consumption by the frontend.
    #[derive(Debug)]
    pub struct Error(anyhow::Error);

    impl From<anyhow::Error> for Error {
        fn from(value: anyhow::Error) -> Self {
            Self(value)
        }
    }

    impl From<Error> for anyhow::Error {
        fn from(value: Error) -> Self {
            value.0
        }
    }

    pub trait ToJsonError<T> {
        fn to_json_error(self) -> Result<T, Error>;
    }

    impl<T, E: std::error::Error + Send + Sync + 'static> ToJsonError<T> for Result<T, E> {
        fn to_json_error(self) -> Result<T, Error> {
            self.map_err(|e| Error(e.into()))
        }
    }

    impl Serialize for Error {
        fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
        where
            S: serde::Serializer,
        {
            let ctx = self.0.custom_context_or_error_chain();

            let mut map = serializer.serialize_map(Some(2))?;
            map.serialize_entry("code", &ctx.code.to_string())?;
            let message = ctx.message.unwrap_or_else(|| {
                self.0
                    .source()
                    .map(|err| Cow::Owned(err.to_string()))
                    .unwrap_or_else(|| Cow::Borrowed("An unknown backend error occurred"))
            });
            map.serialize_entry("message", &message)?;
            map.end()
        }
    }

    #[cfg(test)]
    mod tests {
        use anyhow::anyhow;
        use but_error::{Code, Context};
        use snapbox::prelude::*;

        use super::*;

        fn json(err: anyhow::Error) -> String {
            serde_json::to_string(&Error(err)).unwrap()
        }

        #[test]
        fn no_context_or_code_shows_root_error() {
            let err = anyhow!("err msg");
            assert_eq!(
                format!("{err:#}"),
                "err msg",
                "just one error on display here"
            );
            assert_eq!(
                json(err),
                "{\"code\":\"Unknown\",\"message\":\"err msg\"}",
                "if there is no explicit error code or context, the original error message is shown (and chain)"
            );
        }

        #[test]
        fn find_code() {
            let err = anyhow!("err msg").context(Code::Validation);
            assert_eq!(
                format!("{err:#}"),
                "Validation: err msg",
                "note how the context becomes an error, in front of the original one"
            );
            assert_eq!(
                json(err),
                "{\"code\":\"Validation\",\"message\":\"err msg\"}",
                "the 'code' is available as string, but the message is taken from the source error"
            );
        }

        #[test]
        fn error_chain_display_without_context_or_code() {
            let original_err = std::io::Error::other("actual cause");
            let err = anyhow::Error::from(original_err).context("err msg");

            snapbox::assert_data_eq!(
                Error(err).into_json(),
                snapbox::str![[r#"{
  "code": "Unknown",
  "message": "err msg\n\nCaused by:\n    1: actual cause\n"
}"#]]
                .raw()
            );
        }

        #[test]
        fn find_code_after_cause() {
            let original_err = std::io::Error::other("actual cause");
            let err = anyhow::Error::from(original_err)
                .context("err msg")
                .context(Code::Validation);

            assert_eq!(
                format!("{err:#}"),
                "Validation: err msg: actual cause",
                "an even longer chain, with the cause as root as one might expect"
            );
            assert_eq!(
                json(err),
                "{\"code\":\"Validation\",\"message\":\"err msg\"}",
                "in order to attach a custom message to an original cause, our messaging (and Code) is the tail"
            );
        }

        #[test]
        fn find_context() {
            let err = anyhow!("err msg").context(Context::new_static(Code::Validation, "ctx msg"));
            assert_eq!(format!("{err:#}"), "ctx msg: err msg");
            assert_eq!(
                json(err),
                "{\"code\":\"Validation\",\"message\":\"ctx msg\"}",
                "Contexts often provide their own message, so the error message is ignored"
            );
        }

        #[test]
        fn static_context_hides_saml_authorization_url() {
            const MESSAGE: &str = "Authorize this GitHub credential for SAML SSO, then try again.";
            let err = anyhow!("HTTP 403 Forbidden")
                .context(r#"Resource protected by organization SAML enforcement. Visit https://example.invalid/orgs/example/sso?authorization_request=redacted"#)
                .context(Context::new_static(Code::GitHubOrgSamlRestricted, MESSAGE))
                .context("Failed to load a pull request");
            let serialized = json(err);
            let expected = format!(r#"{{"code":"GitHubOrgSamlRestricted","message":"{MESSAGE}"}}"#);
            assert_eq!(serialized, expected, "the API sends only static guidance");
            let leaked = ["authorization_request", "/sso?"]
                .iter()
                .any(|detail| serialized.contains(detail));
            assert!(!leaked, "per-request SSO details must stay private");
        }

        #[test]
        fn static_context_hides_token_lifetime_policy_details() {
            const MESSAGE: &str =
                "Create a token with a shorter expiration, then reconnect GitHub.";
            let err = anyhow!("HTTP 403 Forbidden")
                .context(r#"The 'example-org' organization forbids access via a personal access tokens (classic) if the token's lifetime is greater than 180 days. Please adjust your token's lifetime at the following URL: https://github.com/settings/tokens/123456"#)
                .context(Context::new_static(Code::GitHubTokenLifetimeRestricted, MESSAGE))
                .context("Failed to list open pull requests");
            let serialized = json(err);
            let expected =
                format!(r#"{{"code":"GitHubTokenLifetimeRestricted","message":"{MESSAGE}"}}"#);
            assert_eq!(serialized, expected, "the API sends only static guidance");
            let leaked = ["example-org", "settings/tokens"]
                .iter()
                .any(|detail| serialized.contains(detail));
            assert!(
                !leaked,
                "the organization name and token URL must stay private"
            );
        }

        #[test]
        fn static_context_between_operation_layers_keeps_its_code() {
            const MESSAGE: &str = "GitLab did not accept the token.";
            // The forge read wrappers add operation text below and above the
            // classification, like `but_gitlab::mr::list` around its client.
            let err = anyhow!("HTTP 401")
                .context("Failed to list open merge requests")
                .context(Context::new_static(Code::GitLabUnauthorized, MESSAGE))
                .context("Failed to list open merge requests");
            assert_eq!(
                json(err),
                format!(r#"{{"code":"GitLabUnauthorized","message":"{MESSAGE}"}}"#),
                "the code survives the outer operation layer and only the static guidance is sent"
            );
        }

        #[test]
        fn find_context_without_message() {
            let err = anyhow!("err msg").context(Context::from(Code::Validation));
            assert_eq!(
                format!("{err:#}"),
                "Something went wrong: err msg",
                "on display, `Context` does just insert a generic message"
            );
            assert_eq!(
                json(err),
                "{\"code\":\"Validation\",\"message\":\"err msg\"}",
                "Contexts without a message show the error's message as well"
            );
        }

        #[test]
        fn find_nested_code() {
            let err = anyhow!("bottom msg")
                .context("top msg")
                .context(Code::Validation);
            assert_eq!(
                format!("{err:#}"),
                "Validation: top msg: bottom msg",
                "now it's clear why bottom is bottom"
            );
            assert_eq!(
                json(err),
                "{\"code\":\"Validation\",\"message\":\"top msg\"}",
                "the 'code' gets the message of the error that it provides context to, and it finds it down the chain"
            );
        }

        #[test]
        fn multiple_codes() {
            let err = anyhow!("bottom msg")
                .context(Code::ProjectGitAuth)
                .context("top msg")
                .context(Code::Validation);
            assert_eq!(
                format!("{err:#}"),
                "Validation: top msg: ProjectGitAuth: bottom msg",
                "each code is treated like its own error in the chain"
            );
            assert_eq!(
                json(err),
                "{\"code\":\"Validation\",\"message\":\"top msg\"}",
                "it finds the most recent 'code' (and the same would be true for contexts, of course)"
            );
        }
    }
}

#[cfg(feature = "path-bytes")]
fn bstring_schema(generate: &mut schemars::SchemaGenerator) -> schemars::Schema {
    // TODO: implement this. How to get description and what not?
    generate.root_schema_for::<String>()
}

/// The full name of a Git reference.
#[derive(Debug, Clone, schemars::JsonSchema, Serialize)]
pub struct FullRefName {
    /// The full name, like `refs/heads/main` or `refs/remotes/origin/foo`.
    /// Note that it might be degenerated if it can't be represented in Unicode.
    pub full: String,
    /// `full` without degeneration, as plain bytes.
    #[cfg(feature = "path-bytes")]
    #[schemars(schema_with = "bstring_schema")]
    pub full_bytes: bstr::BString,
}
#[cfg(feature = "export-schema")]
but_schemars::register_sdk_type!(FullRefName);

impl From<gix::refs::FullName> for FullRefName {
    fn from(value: gix::refs::FullName) -> Self {
        FullRefName {
            full: value.as_bstr().to_string(),
            #[cfg(feature = "path-bytes")]
            full_bytes: value.as_bstr().into(),
        }
    }
}

/// An optional full reference name accepted as a string like `refs/heads/main`,
/// for use as a parameter transport via `#[but_api(...)]`.
///
/// The name is validated during deserialization. Note that it is lossy: a name
/// that can't be represented in Unicode can't be passed through this type.
#[derive(Debug, Clone, schemars::JsonSchema, Deserialize)]
#[serde(try_from = "Option<String>")]
pub struct MaybeLossyFullNameRef(
    #[schemars(schema_with = "but_schemars::fullname_lossy_opt")] Option<gix::refs::FullName>,
);
#[cfg(feature = "export-schema")]
but_schemars::register_sdk_type!(MaybeLossyFullNameRef);

impl TryFrom<Option<String>> for MaybeLossyFullNameRef {
    type Error = gix::refs::name::Error;

    fn try_from(value: Option<String>) -> Result<Self, Self::Error> {
        Ok(Self(value.map(gix::refs::FullName::try_from).transpose()?))
    }
}

impl From<MaybeLossyFullNameRef> for Option<gix::refs::FullName> {
    fn from(value: MaybeLossyFullNameRef) -> Self {
        value.0
    }
}

/// A full reference name accepted as raw bytes.
///
/// Use this as parameter transport when callers must avoid lossy UTF-8
/// conversion at the API boundary.
#[derive(Debug, Clone, schemars::JsonSchema, Deserialize)]
#[serde(try_from = "Vec<u8>")]
#[schemars(schema_with = "but_schemars::fullname_bytes")]
pub struct FullNameBytes(gix::refs::FullName);
#[cfg(feature = "export-schema")]
but_schemars::register_sdk_type!(FullNameBytes);

impl TryFrom<Vec<u8>> for FullNameBytes {
    type Error = gix::refs::name::Error;

    fn try_from(value: Vec<u8>) -> Result<Self, Self::Error> {
        Ok(Self(gix::refs::FullName::try_from(bstr::BString::from(
            value,
        ))?))
    }
}

impl From<FullNameBytes> for gix::refs::FullName {
    fn from(value: FullNameBytes) -> Self {
        value.0
    }
}

#[cfg(test)]
mod maybe_lossy_full_name_ref_tests {
    use super::{FullNameBytes, MaybeLossyFullNameRef};

    #[test]
    fn maybe_lossy_full_name_ref() {
        let actual: Option<gix::refs::FullName> =
            serde_json::from_str::<MaybeLossyFullNameRef>("\"refs/heads/main\"")
                .expect("valid full ref name")
                .into();
        assert_eq!(actual.expect("present"), "refs/heads/main");

        let actual: Option<gix::refs::FullName> =
            serde_json::from_str::<MaybeLossyFullNameRef>("null")
                .expect("null is a valid absent name")
                .into();
        assert_eq!(actual, None);

        serde_json::from_str::<MaybeLossyFullNameRef>("\"not-a-full-name\"")
            .expect_err("partial ref names are rejected");
    }

    #[test]
    fn full_name_bytes() {
        let actual: gix::refs::FullName = serde_json::from_str::<FullNameBytes>(
            "[114,101,102,115,47,104,101,97,100,115,47,109,97,105,110]",
        )
        .expect("valid full ref name bytes")
        .into();
        assert_eq!(actual, "refs/heads/main");

        serde_json::from_str::<FullNameBytes>("[109,97,105,110]")
            .expect_err("partial ref names are rejected");
    }
}

/// A Git reference identified by its full reference name, along with the information Git stores about it.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Reference {
    /// The full name, like `refs/heads/main` or `refs/remotes/origin/foo`.
    /// Note that it might be degenerated if it can't be represented in Unicode.
    pub name: FullRefName,
    /// Set if the reference points to an object id. This is the common case.
    #[serde(default)]
    pub target_id: Option<HexHashString>,
    /// Set if the reference points to the name of another reference. This happens if the reference is symbolic.
    #[serde(default)]
    pub target_ref: Option<FullRefName>,
}

impl From<gix::refs::Reference> for Reference {
    fn from(
        gix::refs::Reference {
            name,
            target,
            peeled: _ignored,
        }: gix::refs::Reference,
    ) -> Self {
        Reference {
            name: name.into(),
            target_id: match &target {
                Target::Object(id) => Some((*id).into()),
                Target::Symbolic(_) => None,
            },
            target_ref: match target {
                Target::Object(_) => None,
                Target::Symbolic(rn) => Some(rn.into()),
            },
        }
    }
}
