use std::collections::HashMap;

use anyhow::{Context as _, Result};
use bstr::ByteSlice;
use but_ctx::Context;
use serde::Serialize;

use super::git_config::{EditGlobalConfig, edit_git_config};
use crate::{
    theme::{Paint, Theme},
    utils::{CliOutput, CliOutputHuman, WriteWithUtils},
};

/// An alias set in Git config.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct AliasEntry {
    pub name: String,
    /// What the alias expands to.
    pub value: String,
    /// Unique scopes in configuration traversal order; user and XDG config share `global`.
    pub scopes: Vec<&'static str>,
}

pub fn list(ctx: Option<&Context>) -> Result<AliasOutcome> {
    let repo = ctx.map(|ctx| ctx.repo.get()).transpose()?;
    let user_aliases = match repo.as_deref() {
        Some(repo) => get_all_aliases(&repo.config_snapshot()),
        None => get_all_aliases(&gix::config(None, &gix::open::Options::default())?),
    };

    let default_aliases = get_default_aliases();

    Ok(AliasOutcome::List {
        user_aliases,
        default_aliases,
    })
}

#[must_use]
pub enum AliasOutcome {
    List {
        user_aliases: Vec<AliasEntry>,
        default_aliases: Vec<(String, String)>,
    },
    Added {
        name: String,
        value: String,
        is_global: bool,
    },
    Removed {
        name: String,
        is_global: bool,
        /// Whether the alias existed.
        removed: bool,
    },
}

impl CliOutputHuman for AliasOutcome {
    fn on_human(self, out: &mut dyn WriteWithUtils, _agent: bool, t: &'static Theme) -> Result<()> {
        match self {
            AliasOutcome::List {
                user_aliases,
                default_aliases,
            } => {
                if user_aliases.is_empty() && default_aliases.is_empty() {
                    writeln!(out, "No aliases configured.")?;
                    writeln!(out)?;
                    writeln!(out, "Create an alias with:")?;
                    writeln!(out, "  but alias add stup 'status --upstream'")?;
                    return Ok(());
                }

                let max_name_len = user_aliases
                    .iter()
                    .map(|a| a.name.len())
                    .chain(default_aliases.iter().map(|(name, _)| name.len()))
                    .max()
                    .unwrap_or(0);

                if !user_aliases.is_empty() {
                    writeln!(out, "{}:", t.important.paint("User aliases"))?;
                    writeln!(out)?;

                    for alias in &user_aliases {
                        let scope_indicator = t.hint.paint(format!("({})", alias.scopes.join("+")));
                        writeln!(
                            out,
                            "  {:<width$}  {}  {} {}",
                            t.config_key.paint(&alias.name),
                            t.sym().arrow,
                            t.config_value.paint(&alias.value),
                            scope_indicator,
                            width = max_name_len
                        )?;
                    }
                    writeln!(out)?;
                }

                if !default_aliases.is_empty() {
                    writeln!(
                        out,
                        "{} {}:",
                        t.important.paint("Default aliases"),
                        t.hint.paint("(overridable)")
                    )?;
                    writeln!(out)?;

                    for (name, value) in &default_aliases {
                        let is_overridden = user_aliases.iter().any(|a| &a.name == name);

                        if is_overridden {
                            writeln!(
                                out,
                                "  {:<width$}  {}  {}  {}",
                                t.hint.paint(name),
                                t.sym().arrow,
                                t.hint.paint(value),
                                t.hint.paint("(overridden)"),
                                width = max_name_len
                            )?;
                        } else {
                            writeln!(
                                out,
                                "  {:<width$}  {}  {}",
                                t.config_key.paint(name),
                                t.sym().arrow,
                                t.config_value.paint(value),
                                width = max_name_len
                            )?;
                        }
                    }
                }
            }
            AliasOutcome::Added {
                name,
                value,
                is_global,
            } => {
                writeln!(
                    out,
                    "{} Alias '{}' {} '{}'",
                    t.sym().success,
                    t.config_key.paint(&name),
                    t.sym().arrow,
                    t.config_value.paint(&value)
                )?;
                if is_global {
                    writeln!(out, "  (configured globally)")?;
                }
            }
            AliasOutcome::Removed {
                name,
                is_global,
                removed,
            } => {
                if !removed {
                    writeln!(
                        out,
                        "{} Alias '{}' not found",
                        t.sym().error,
                        t.config_key.paint(&name)
                    )?;
                } else {
                    writeln!(out, "Alias '{}' removed", t.config_key.paint(&name))?;
                    if is_global {
                        writeln!(out, "  (globally)")?;
                    }
                }
            }
        }
        Ok(())
    }
}

/// The Git config file an alias was written to or removed from.
#[derive(Serialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum AliasScopeJson {
    /// The user's global config.
    Global,
    /// The repository's config.
    Local,
}

impl AliasScopeJson {
    fn from_global(is_global: bool) -> AliasScopeJson {
        if is_global {
            AliasScopeJson::Global
        } else {
            AliasScopeJson::Local
        }
    }
}

/// An empty object.
#[derive(Serialize, schemars::JsonSchema)]
pub struct EmptyObjectJson {}

/// The aliases set in Git config.
#[derive(Serialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum UserAliasesJson {
    /// The aliases, in Git config order.
    Aliases(Vec<AliasEntry>),
    /// An empty object instead of an empty list, when there are no aliases of either kind.
    NoAliases(EmptyObjectJson),
}

/// The output of `but alias --json`.
#[derive(Serialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum AliasJson {
    /// The aliases `but alias list` shows.
    List {
        user: UserAliasesJson,
        /// The built-in aliases, mapping each name to what it expands to.
        #[schemars(with = "std::collections::BTreeMap<String, String>")]
        default: indexmap::IndexMap<String, String>,
    },
    /// The alias `but alias add` set.
    Added {
        name: String,
        /// What the alias expands to.
        value: String,
        scope: AliasScopeJson,
    },
    /// The alias `but alias remove` removed.
    Removed {
        name: String,
        scope: AliasScopeJson,
        /// Whether the alias existed.
        removed: bool,
    },
}

impl CliOutput for AliasOutcome {
    type Json = AliasJson;

    fn on_json(self) -> AliasJson {
        match self {
            AliasOutcome::List {
                user_aliases,
                default_aliases,
            } => {
                let user = if user_aliases.is_empty() && default_aliases.is_empty() {
                    UserAliasesJson::NoAliases(EmptyObjectJson {})
                } else {
                    UserAliasesJson::Aliases(user_aliases)
                };
                AliasJson::List {
                    user,
                    default: default_aliases.into_iter().collect(),
                }
            }
            AliasOutcome::Added {
                name,
                value,
                is_global,
            } => AliasJson::Added {
                name,
                value,
                scope: AliasScopeJson::from_global(is_global),
            },
            AliasOutcome::Removed {
                name,
                is_global,
                removed,
            } => AliasJson::Removed {
                name,
                scope: AliasScopeJson::from_global(is_global),
                removed,
            },
        }
    }
}

/// Get configured aliases from every source, preserving the last value for each name.
fn get_all_aliases(cfg: &gix::config::File) -> Vec<AliasEntry> {
    let mut alias_map: HashMap<String, (String, Vec<&'static str>)> = HashMap::new();

    for section in cfg.sections() {
        let header = section.header();
        let section_name = header.name().to_str_lossy();
        if section_name != "but" {
            continue;
        }

        let scope = match section.meta().source {
            gix::config::Source::GitInstallation => "git-installation",
            gix::config::Source::System => "system",
            gix::config::Source::Git | gix::config::Source::User => "global",
            gix::config::Source::Local => "local",
            gix::config::Source::Worktree => "worktree",
            gix::config::Source::Env => "env",
            gix::config::Source::Cli => "cli",
            gix::config::Source::Api => "api",
            gix::config::Source::EnvOverride => "env-override",
        };

        let subsection = header.subsection_name().map(|s| s.to_str_lossy());

        for value_name in section.value_names() {
            let vn = value_name;

            // Normalize to a dotted key we can prefix-test: "but.alias.<rest>"
            let dotted = match &subsection {
                // [but "alias"] foo = bar  => but.alias.foo
                Some(sub) => format!("{section_name}.{sub}.{vn}"),
                // [but] alias.foo = bar    => but.alias.foo
                None => format!("{section_name}.{vn}"),
            };

            if !dotted.starts_with("but.alias.") {
                continue;
            }

            if let Some(val) = section.value(vn) {
                let alias_name = dotted.strip_prefix("but.alias.").unwrap().to_string();
                let value = val.to_str_lossy().into_owned();

                alias_map
                    .entry(alias_name)
                    .and_modify(|(v, scopes)| {
                        *v = value.clone(); // Last value wins
                        if !scopes.contains(&scope) {
                            scopes.push(scope);
                        }
                    })
                    .or_insert((value, vec![scope]));
            }
        }
    }

    let mut user_aliases: Vec<AliasEntry> = alias_map
        .into_iter()
        .map(|(name, (value, scopes))| AliasEntry {
            name,
            value,
            scopes,
        })
        .collect();

    user_aliases.sort_by(|a, b| a.name.cmp(&b.name));
    user_aliases
}

fn get_default_aliases() -> Vec<(String, String)> {
    crate::alias::get_all_default_aliases()
}

pub fn add(
    ctx: Option<&Context>,
    name: &str,
    value: &str,
    global: EditGlobalConfig,
) -> Result<AliasOutcome> {
    if crate::alias::is_known_subcommand(name) {
        anyhow::bail!("Cannot create alias '{name}': it conflicts with a built-in command");
    }

    let is_global: bool = global.into();
    let repo = ctx.map(|ctx| ctx.repo.get()).transpose()?;
    edit_git_config(repo.as_deref(), global, |config| {
        set_alias(config, name, value)?;
        Ok(())
    })?;

    Ok(AliasOutcome::Added {
        name: name.to_owned(),
        value: value.to_owned(),
        is_global,
    })
}

pub fn remove(ctx: Option<&Context>, name: &str, global: EditGlobalConfig) -> Result<AliasOutcome> {
    let is_global: bool = global.into();
    let repo = ctx.map(|ctx| ctx.repo.get()).transpose()?;
    let success = edit_git_config(repo.as_deref(), global, |config| {
        remove_alias(config, name);
        Ok(())
    })?;

    Ok(AliasOutcome::Removed {
        name: name.to_owned(),
        is_global,
        removed: success,
    })
}

fn remove_alias(config: &mut gix::config::File, name: &str) {
    config
        .section_mut("but", Some("alias".into()))
        .ok()
        .and_then(|mut section| section.remove(name));
}

fn set_alias(config: &mut gix::config::File, name: &str, value: &str) -> Result<()> {
    let mut section = config.section_mut_or_create_new("but", Some("alias".into()))?;
    section
        .set(name, value)
        .with_context(|| format!("invalid alias name for git config: {name}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alias_scopes_preserve_all_sources_and_precedence() -> Result<()> {
        use gix::config::{File, Source, file::Metadata};

        let mut combined = File::new(Metadata::from(Source::Api));
        for (source, scope) in [
            (Source::GitInstallation, "git-installation"),
            (Source::System, "system"),
            (Source::Git, "global"),
            (Source::User, "global"),
            (Source::Local, "local"),
            (Source::Worktree, "worktree"),
            (Source::Env, "env"),
            (Source::Cli, "cli"),
            (Source::Api, "api"),
            (Source::EnvOverride, "env-override"),
        ] {
            let mut config = File::new(Metadata::from(source));
            set_alias(&mut config, "example", scope)?;
            // Every source is reported accurately even when it is the only source.
            snapbox::assert_data_eq!(
                serde_json::to_string(&get_all_aliases(&config))?,
                serde_json::json!([{"name": "example", "value": scope, "scopes": [scope]}])
                    .to_string()
            );
            combined.append(config)?;
        }
        // Repeated scopes are deduplicated, and the last source still supplies the value.
        snapbox::assert_data_eq!(
            serde_json::to_string(&get_all_aliases(&combined))?,
            serde_json::json!([{
                "name": "example",
                "value": "env-override",
                "scopes": ["git-installation", "system", "global", "local", "worktree", "env", "cli", "api", "env-override"]
            }]).to_string()
        );
        Ok(())
    }
}
