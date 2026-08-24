use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Integration {
    /// The stable identity of an application.
    ///
    /// macOS uses bundle identifiers such as `com.apple.TextEdit`. Windows has no equivalent, so it
    /// stores the lowercase executable file name (`notepad.exe`) in the same field, which keeps the
    /// stored config, the highlighter protocol, and the settings UI identical across platforms.
    pub bundle_id: String,
    pub enabled: bool,
}

impl Integration {
    /// Applications Harper checks out of the box on this platform.
    #[cfg(target_os = "macos")]
    const CURATED_IDS: &'static [&'static str] = &[
        "com.apple.TextEdit",
        "com.apple.mail",
        "com.apple.MobileSMS",
        "com.apple.Notes",
        "com.tinyspeck.slackmacgap",
        "com.hnc.Discord",
    ];

    #[cfg(windows)]
    const CURATED_IDS: &'static [&'static str] = &[
        "notepad.exe",
        "msedge.exe",
        "chrome.exe",
        "slack.exe",
        "discord.exe",
        "winword.exe",
    ];

    #[cfg(not(any(target_os = "macos", windows)))]
    const CURATED_IDS: &'static [&'static str] = &[];

    pub fn curated_integrations() -> Vec<Self> {
        Self::CURATED_IDS
            .iter()
            .map(|bundle_id| Integration {
                bundle_id: (*bundle_id).to_string(),
                enabled: true,
            })
            .collect()
    }

    pub fn is_integration_enabled_in(integrations: &[Self], bundle_id: &str) -> bool {
        integrations
            .iter()
            .any(|integration| integration.bundle_id == bundle_id && integration.enabled)
    }
}
