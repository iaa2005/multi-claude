//! Official provider seed data
//!
//! At startup `Database::init_default_official_providers` is called to write these entries into
//! the `providers` table, so that every user sees an entry point for "switching back to official
//! with one click".
//!
//! The fields stay consistent with the frontend presets, see:
//! - `src/config/claudeProviderPresets.ts` ("Claude Official")
//! - `src/config/codexProviderPresets.ts` ("OpenAI Official")
//! - `src/config/geminiProviderPresets.ts` ("Google Official")
//! - `src/components/providers/forms/GrokBuildProviderForm.tsx` ("Grok Official")

use crate::app_config::AppType;

pub(crate) const CLAUDE_DESKTOP_OFFICIAL_PROVIDER_ID: &str = "claude-desktop-official";
pub(crate) const CLAUDE_SCIENCE_OFFICIAL_PROVIDER_ID: &str = "claude-science-official";
pub(crate) const CODEX_OFFICIAL_PROVIDER_ID: &str = "codex-official";
pub(crate) const GROKBUILD_OFFICIAL_PROVIDER_ID: &str = "grokbuild-official";

/// Definition of a single official provider seed.
pub(crate) struct OfficialProviderSeed {
    pub id: &'static str,
    pub app_type: AppType,
    pub name: &'static str,
    pub website_url: &'static str,
    pub icon: &'static str,
    pub icon_color: &'static str,
    /// The JSON string of settings_config; its structure differs per app.
    pub settings_config_json: &'static str,
}

/// Official presets for Claude / Claude Desktop / Codex / Gemini.
///
/// The ids are fixed to make idempotency checks easy; name uses the original English name directly
/// (consistent with the frontend presets), with no i18n.
pub(crate) const OFFICIAL_SEEDS: &[OfficialProviderSeed] = &[
    OfficialProviderSeed {
        id: "claude-official",
        app_type: AppType::Claude,
        name: "Claude Official",
        website_url: "https://www.anthropic.com/claude-code",
        icon: "anthropic",
        icon_color: "#D4915D",
        // An empty env lets the user go through Claude CLI's default authentication flow
        settings_config_json: r#"{"env":{}}"#,
    },
    OfficialProviderSeed {
        id: CLAUDE_DESKTOP_OFFICIAL_PROVIDER_ID,
        app_type: AppType::ClaudeDesktop,
        name: "Claude Desktop Official",
        website_url: "https://claude.ai/download",
        icon: "anthropic",
        icon_color: "#D4915D",
        // The empty env is only a placeholder; switching to this provider restores Claude Desktop
        // 1P mode
        settings_config_json: r#"{"env":{}}"#,
    },
    OfficialProviderSeed {
        id: CLAUDE_SCIENCE_OFFICIAL_PROVIDER_ID,
        app_type: AppType::ClaudeScience,
        name: "Claude Science Official",
        website_url: "https://claude.ai",
        icon: "anthropic",
        icon_color: "#D4915D",
        // Empty env: when switching to it, the daemon restarts without any ANTHROPIC_* variables
        // and goes back to the logged-in claude.ai account
        settings_config_json: r#"{"env":{}}"#,
    },
    OfficialProviderSeed {
        id: CODEX_OFFICIAL_PROVIDER_ID,
        app_type: AppType::Codex,
        name: "OpenAI Official",
        website_url: "https://chatgpt.com/codex",
        icon: "openai",
        icon_color: "#00A67E",
        // Empty auth + empty config lets the user go through ChatGPT Plus/Pro OAuth
        settings_config_json: r#"{"auth":{},"config":""}"#,
    },
    OfficialProviderSeed {
        id: "gemini-official",
        app_type: AppType::Gemini,
        name: "Google Official",
        website_url: "https://ai.google.dev/",
        icon: "gemini",
        icon_color: "#4285F4",
        // Empty env + empty config lets the user go through Google OAuth
        settings_config_json: r#"{"env":{},"config":{}}"#,
    },
    OfficialProviderSeed {
        id: GROKBUILD_OFFICIAL_PROVIDER_ID,
        app_type: AppType::GrokBuild,
        name: "Grok Official",
        website_url: "https://x.ai/grok",
        icon: "grok",
        icon_color: "currentColor",
        // Empty config = no custom model table is written, and Grok CLI falls back to its
        // built-in xAI OAuth login
        settings_config_json: r#"{"config":""}"#,
    },
];

/// Check whether the given provider id belongs to a built-in official seed.
///
/// Single source of truth: scans `OFFICIAL_SEEDS` directly, to avoid maintaining the id list in
/// multiple places.
pub(crate) fn is_official_seed_id(id: &str) -> bool {
    OFFICIAL_SEEDS.iter().any(|seed| seed.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn official_seeds_include_claude_desktop() {
        let seed = OFFICIAL_SEEDS
            .iter()
            .find(|seed| seed.id == CLAUDE_DESKTOP_OFFICIAL_PROVIDER_ID)
            .expect("claude desktop official seed");

        assert_eq!(seed.app_type, AppType::ClaudeDesktop);
        assert!(is_official_seed_id(CLAUDE_DESKTOP_OFFICIAL_PROVIDER_ID));
    }

    #[test]
    fn official_seeds_include_claude_science() {
        let seed = OFFICIAL_SEEDS
            .iter()
            .find(|seed| seed.id == CLAUDE_SCIENCE_OFFICIAL_PROVIDER_ID)
            .expect("claude science official seed");

        assert_eq!(seed.app_type, AppType::ClaudeScience);
        assert_eq!(seed.settings_config_json, r#"{"env":{}}"#);
    }

    #[test]
    fn official_seeds_include_grokbuild() {
        let seed = OFFICIAL_SEEDS
            .iter()
            .find(|seed| seed.id == GROKBUILD_OFFICIAL_PROVIDER_ID)
            .expect("grok build official seed");

        assert_eq!(seed.app_type, AppType::GrokBuild);
        assert!(is_official_seed_id(GROKBUILD_OFFICIAL_PROVIDER_ID));
        // Empty config = official login state: no custom model table is injected when switching
        assert_eq!(seed.settings_config_json, r#"{"config":""}"#);
    }
}
