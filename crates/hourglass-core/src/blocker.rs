//! Blocking rules (§7). The core only *decides*; enforcement is a platform
//! adapter's job (§7 "Spec requirement"). Activation is driven by
//! [`crate::EngineEvent::BlockerEnabled`], which is true iff an Hourglass is running.

use serde::{Deserialize, Serialize};

use crate::phase::Phase;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BlockerMode {
    /// Listed sites/apps are blocked, everything else allowed (desktop style).
    Block,
    /// Only listed sites/apps are usable during an Hourglass (mobile style).
    Allow,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockerConfig {
    pub enabled: bool,
    pub mode: BlockerMode,
    #[serde(default)]
    pub apps: Vec<String>,
    #[serde(default)]
    pub sites: Vec<String>,
}

impl Default for BlockerConfig {
    fn default() -> Self {
        Self { enabled: false, mode: BlockerMode::Block, apps: Vec::new(), sites: Vec::new() }
    }
}

/// A site rule matches (§7 verbatim):
/// - keyword `facebook` → any URL *containing* the substring (no www/http needed);
/// - `*https://www.facebook.com` → that exact URL only, not subdomains.
pub fn site_matches(url: &str, rule: &str) -> bool {
    match rule.strip_prefix('*') {
        Some(exact) => url == exact,
        None => url.contains(rule),
    }
}

fn any_site(url: &str, sites: &[String]) -> bool {
    sites.iter().any(|r| site_matches(url, r))
}

/// Is `url` blocked under this config? In Allow mode an empty list blocks
/// nothing (an unusable browser is never the intent).
pub fn site_blocked(url: &str, cfg: &BlockerConfig) -> bool {
    match cfg.mode {
        BlockerMode::Block => any_site(url, &cfg.sites),
        BlockerMode::Allow => !cfg.sites.is_empty() && !any_site(url, &cfg.sites),
    }
}

/// App-name matching: case-insensitive substring (the `*` rule is URL-only).
pub fn app_blocked(app_name: &str, cfg: &BlockerConfig) -> bool {
    let name = app_name.to_lowercase();
    let listed = cfg.apps.iter().any(|r| name.contains(&r.to_lowercase()));
    match cfg.mode {
        BlockerMode::Block => listed,
        BlockerMode::Allow => !cfg.apps.is_empty() && !listed,
    }
}

/// The core never enforces; this is the activation predicate (§7).
pub fn active_for(phase: Phase, running: bool) -> bool {
    phase == Phase::Hourglass && running
}
