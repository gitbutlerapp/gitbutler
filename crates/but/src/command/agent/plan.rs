use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result};

use crate::{
    command::skill::{join_agent_path, join_relative_path},
    utils::detect_agent,
};

use super::{RepoInfo, Scope};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum AgentTarget {
    Codex,
    ClaudeCode,
    Cursor,
    GitHubCopilot,
    Windsurf,
    OpenCode,
    Poolside,
    Amp,
    AgentSkills,
}

impl AgentTarget {
    pub(super) const ALL: [Self; 9] = [
        Self::Codex,
        Self::ClaudeCode,
        Self::Cursor,
        Self::GitHubCopilot,
        Self::Windsurf,
        Self::OpenCode,
        Self::Poolside,
        Self::Amp,
        Self::AgentSkills,
    ];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::ClaudeCode => "Claude Code",
            Self::Cursor => "Cursor",
            Self::GitHubCopilot => "GitHub Copilot",
            Self::Windsurf => "Windsurf",
            Self::OpenCode => "OpenCode",
            Self::Poolside => "Poolside",
            Self::Amp => "Amp",
            Self::AgentSkills => "Agent Skills",
        }
    }

    pub(super) fn help(self) -> &'static str {
        match self {
            Self::Codex => "Install the Codex skill and write Codex AGENTS.md steering.",
            Self::ClaudeCode => "Install the Claude Code skill and write Claude instruction files.",
            Self::Cursor => "Install the Cursor skill and write supported Cursor project steering.",
            Self::GitHubCopilot => {
                "Install the Copilot skill and write supported Copilot instructions."
            }
            Self::Windsurf => {
                "Install the Windsurf skill and write Cascade-compatible AGENTS.md steering."
            }
            Self::OpenCode => "Install the OpenCode skill and write OpenCode AGENTS.md steering.",
            Self::Poolside => "Install the Poolside skill and write Poolside AGENTS.md steering.",
            Self::Amp => "Install the Amp skill and write Amp AGENTS.md steering.",
            Self::AgentSkills => {
                "Install the shared .agents skill format and write generic AGENTS.md steering."
            }
        }
    }

    pub(super) fn from_detected(agent: detect_agent::Agent) -> Option<Self> {
        match agent {
            detect_agent::Agent::Codex => Some(Self::Codex),
            detect_agent::Agent::ClaudeCode | detect_agent::Agent::ClaudeCodeCowork => {
                Some(Self::ClaudeCode)
            }
            detect_agent::Agent::Cursor | detect_agent::Agent::CursorCli => Some(Self::Cursor),
            detect_agent::Agent::GitHubCopilot => Some(Self::GitHubCopilot),
            detect_agent::Agent::OpenCode => Some(Self::OpenCode),
            detect_agent::Agent::Poolside => Some(Self::Poolside),
            detect_agent::Agent::Amp => Some(Self::Amp),
            detect_agent::Agent::Devin
            | detect_agent::Agent::Dirac
            | detect_agent::Agent::DeepSeekHarness => Some(Self::AgentSkills),
            detect_agent::Agent::GeminiCli
            | detect_agent::Agent::KiroCli
            | detect_agent::Agent::Junie
            | detect_agent::Agent::QwenCode
            | detect_agent::Agent::GitLabDuoCli
            | detect_agent::Agent::KiloCode
            | detect_agent::Agent::Hermes
            | detect_agent::Agent::Augment
            | detect_agent::Agent::Antigravity
            | detect_agent::Agent::Replit
            | detect_agent::Agent::V0
            | detect_agent::Agent::Crush
            | detect_agent::Agent::PulumiNeo
            | detect_agent::Agent::Goose
            | detect_agent::Agent::Cline
            | detect_agent::Agent::RooCode
            | detect_agent::Agent::Trae
            | detect_agent::Agent::TabnineCli
            | detect_agent::Agent::Pi
            | detect_agent::Agent::AmazonQ
            | detect_agent::Agent::CodeBuddy
            | detect_agent::Agent::GrokBuild
            | detect_agent::Agent::Warp
            | detect_agent::Agent::OpenHands
            | detect_agent::Agent::OpenClaw
            | detect_agent::Agent::Unknown => None,
        }
    }

    /// Whether this agent looks like it is already in use on this machine, so the
    /// picker can pre-select it. Looks for the agent's config directory under
    /// `$HOME`, then for an unambiguous per-repository marker.
    pub(super) fn in_use(self, home: Option<&Path>, repo: Option<&RepoInfo>) -> bool {
        // In use if the agent has config under $HOME, an unambiguous repo marker,
        // or a GitButler skill already installed for it — the last makes a re-run
        // of the wizard re-select agents it (or `but skill`) previously set up.
        if let Some(home) = home
            && (marker_exists(home, true, self.home_config_marker())
                || marker_exists(home, true, self.skill_path_components(Scope::Global)))
        {
            return true;
        }
        if let Some(repo) = repo
            && (marker_exists(&repo.root, false, self.repo_config_marker())
                || marker_exists(
                    &repo.root,
                    false,
                    self.skill_path_components(Scope::Repository),
                ))
        {
            return true;
        }
        false
    }

    /// The agent's config directory under `$HOME`; its presence means the agent
    /// is set up for this user.
    fn home_config_marker(self) -> Option<&'static [&'static str]> {
        Some(match self {
            Self::Codex => &[".codex"],
            Self::ClaudeCode => &[".claude"],
            Self::Cursor => &[".cursor"],
            Self::GitHubCopilot => &[".copilot"],
            Self::OpenCode => &[".config", "opencode"],
            Self::Poolside => &[".config", "poolside"],
            Self::Amp => &[".config", "amp"],
            Self::Windsurf => &[".codeium"],
            // The shared `.agents` format has no agent-specific config to detect.
            Self::AgentSkills => return None,
        })
    }

    /// An unambiguous per-repository marker for this agent. `AGENTS.md` is shared
    /// by several agents, so it is intentionally not treated as a marker.
    fn repo_config_marker(self) -> Option<&'static [&'static str]> {
        Some(match self {
            Self::ClaudeCode => &["CLAUDE.md"],
            Self::GitHubCopilot => &[".github", "copilot-instructions.md"],
            Self::Cursor => &[".cursor"],
            Self::Poolside => &[".poolside"],
            Self::Codex | Self::OpenCode | Self::Windsurf | Self::Amp | Self::AgentSkills => {
                return None;
            }
        })
    }

    /// Where this agent's skill installs, relative to a base directory. Derived
    /// from `SKILL_FORMATS` in `crate::command::skill` so the wizard installs to
    /// the exact paths `but skill` discovers. Only the single-location scopes
    /// carry a path; `Both` is expanded into Global + Repository before this is
    /// called.
    pub(super) fn skill_path_components(self, scope: Scope) -> Option<&'static [&'static str]> {
        let global = matches!(scope, Scope::Global);
        crate::command::skill::path_components_for(self.skill_format_name(global), global)
    }

    /// This agent's `SKILL_FORMATS` display name. The install paths themselves
    /// are the single source of truth in `crate::command::skill`.
    fn skill_format_name(self, global: bool) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::ClaudeCode => "Claude Code",
            Self::Cursor => "Cursor",
            Self::GitHubCopilot => "GitHub Copilot",
            Self::Windsurf => "Windsurf",
            Self::OpenCode => "OpenCode",
            Self::Poolside => "Poolside",
            // Amp has no skill folder of its own; it reads the shared ones.
            Self::Amp if global => "Universal Agents",
            Self::Amp => "Agent Skills",
            Self::AgentSkills => "Agent Skills",
        }
    }

    pub(super) fn shared_instruction_components(self) -> &'static [&'static str] {
        match self {
            // Cursor reads AGENTS.md without rule metadata, so prefer it over a
            // `.cursor/rules/*.mdc` file, which would need YAML frontmatter
            // (e.g. `alwaysApply: true`) to be loaded automatically.
            Self::Codex
            | Self::OpenCode
            | Self::Poolside
            | Self::Amp
            | Self::AgentSkills
            | Self::Cursor
            | Self::Windsurf => &["AGENTS.md"],
            Self::ClaudeCode => &["CLAUDE.md"],
            Self::GitHubCopilot => &[".github", "copilot-instructions.md"],
        }
    }

    pub(super) fn global_instruction_components(self) -> Option<&'static [&'static str]> {
        match self {
            Self::Codex => Some(&[".codex", "AGENTS.md"]),
            Self::ClaudeCode => Some(&[".claude", "rules", "gitbutler.md"]),
            Self::GitHubCopilot => Some(&[".copilot", "copilot-instructions.md"]),
            Self::OpenCode => Some(&[".config", "opencode", "AGENTS.md"]),
            Self::Poolside => Some(&[".config", "poolside", "AGENTS.md"]),
            Self::Amp => Some(&[".config", "amp", "AGENTS.md"]),
            Self::Windsurf => Some(&[".codeium", "windsurf", "memories", "global_rules.md"]),
            Self::Cursor | Self::AgentSkills => None,
        }
    }
}

#[derive(Debug)]
pub(super) struct Plan {
    pub(super) scope: Scope,
    pub(super) policy: String,
    pub(super) skill_installs: Vec<SkillInstallPlan>,
    pub(super) instruction_writes: Vec<InstructionWritePlan>,
    pub(super) print_only_notes: Vec<String>,
}

impl Plan {
    pub(super) fn new(
        repo: Option<&RepoInfo>,
        scope: Scope,
        agents: Vec<AgentTarget>,
        policy: String,
    ) -> Result<Self> {
        let skill_installs = collect_skill_installs(&agents, scope, repo)?;
        let (instruction_writes, print_only_notes) =
            collect_instruction_writes(&agents, scope, repo)?;
        Ok(Self {
            scope,
            policy,
            skill_installs,
            instruction_writes,
            print_only_notes,
        })
    }
}

#[derive(Debug)]
pub(super) struct SkillInstallPlan {
    pub(super) agent: AgentTarget,
    pub(super) path: PathBuf,
}

#[derive(Debug, Clone)]
pub(super) struct InstructionWritePlan {
    pub(super) path: PathBuf,
    pub(super) agents: Vec<AgentTarget>,
}

pub(super) fn collect_skill_installs(
    agents: &[AgentTarget],
    scope: Scope,
    repo: Option<&RepoInfo>,
) -> Result<Vec<SkillInstallPlan>> {
    // Resolve each concrete install location (a single-location scope) to its
    // base directory once, expanding `Both` into global + repository.
    let mut locations: Vec<(Scope, PathBuf)> = Vec::new();
    if matches!(scope, Scope::Global | Scope::Both) {
        let home = but_path::home_dir()
            .ok_or_else(|| anyhow::anyhow!("Could not determine home directory"))?;
        locations.push((Scope::Global, home));
    }
    if matches!(scope, Scope::Repository | Scope::Both) {
        let root = repo
            .map(|repo| repo.root.clone())
            .context("Repository skill install requested outside a repository")?;
        locations.push((Scope::Repository, root));
    }

    let mut installs = Vec::new();
    for agent in agents {
        for (location, base_dir) in &locations {
            if let Some(components) = agent.skill_path_components(*location) {
                installs.push(SkillInstallPlan {
                    agent: *agent,
                    path: join_agent_path(base_dir, matches!(location, Scope::Global), components),
                });
            }
        }
    }
    Ok(installs)
}

pub(super) fn collect_instruction_writes(
    agents: &[AgentTarget],
    scope: Scope,
    repo: Option<&RepoInfo>,
) -> Result<(Vec<InstructionWritePlan>, Vec<String>)> {
    let mut by_path: BTreeMap<PathBuf, Vec<AgentTarget>> = BTreeMap::new();
    let mut print_only_notes = Vec::new();
    let home = if matches!(scope, Scope::Global | Scope::Both) {
        Some(but_path::home_dir().context("Could not determine home directory")?)
    } else {
        None
    };
    for agent in agents {
        if matches!(scope, Scope::Repository | Scope::Both) {
            let repo = repo.context("Repository instructions requested outside a repository")?;
            by_path
                .entry(join_relative_path(
                    &repo.root,
                    agent.shared_instruction_components(),
                ))
                .or_default()
                .push(*agent);
        }

        if let Some(home) = &home {
            if let Some(components) = agent.global_instruction_components() {
                by_path
                    .entry(join_agent_path(home, true, components))
                    .or_default()
                    .push(*agent);
            } else {
                print_only_notes.push(format!(
                    "{} has no supported global instructions file; copy the generated policy below into it manually.",
                    agent.name()
                ));
            }
        }
    }

    Ok((
        by_path
            .into_iter()
            .map(|(path, agents)| InstructionWritePlan { path, agents })
            .collect(),
        print_only_notes,
    ))
}

/// Whether `base`, the home directory if `global`, joined with `marker`'s
/// components exists on disk. `None` marker (the agent has no such location) is
/// never present.
fn marker_exists(base: &Path, global: bool, marker: Option<&'static [&'static str]>) -> bool {
    marker.is_some_and(|components| join_agent_path(base, global, components).exists())
}
