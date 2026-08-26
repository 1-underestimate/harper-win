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
    /// Sentinel `bundle_id` for a "check every application" row.
    ///
    /// Stored as a normal row in the same integrations list so config files, the highlighter IPC
    /// protocol, and the settings UI all carry check-everywhere with zero schema changes. `*` can
    /// never collide with a real exe name or bundle id.
    pub const ALL_APPLICATIONS: &'static str = "*";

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
        "brave.exe",
        "firefox.exe",
        "code.exe",
        "outlook.exe",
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

    /// Whether Harper should check `bundle_id`.
    ///
    /// An explicit per-app row always wins, enabled or disabled, so a user can opt an app out even
    /// while [`Self::ALL_APPLICATIONS`] is on. Only when no exact row exists does the wildcard row
    /// decide.
    pub fn is_integration_enabled_in(integrations: &[Self], bundle_id: &str) -> bool {
        if let Some(integration) = integrations.iter().find(|i| i.bundle_id == bundle_id) {
            return integration.enabled;
        }
        integrations
            .iter()
            .any(|i| i.bundle_id == Self::ALL_APPLICATIONS && i.enabled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(bundle_id: &str, enabled: bool) -> Integration {
        Integration {
            bundle_id: bundle_id.to_string(),
            enabled,
        }
    }

    #[test]
    fn wildcard_on_with_no_row_enables_app() {
        let integrations = [row(Integration::ALL_APPLICATIONS, true)];
        assert!(Integration::is_integration_enabled_in(
            &integrations,
            "notepad.exe"
        ));
    }

    #[test]
    fn wildcard_on_with_disabled_row_is_overridden() {
        let integrations = [
            row(Integration::ALL_APPLICATIONS, true),
            row("notepad.exe", false),
        ];
        assert!(!Integration::is_integration_enabled_in(
            &integrations,
            "notepad.exe"
        ));
    }

    #[test]
    fn wildcard_off_with_enabled_row_still_enables_app() {
        let integrations = [
            row(Integration::ALL_APPLICATIONS, false),
            row("notepad.exe", true),
        ];
        assert!(Integration::is_integration_enabled_in(
            &integrations,
            "notepad.exe"
        ));
    }

    #[test]
    fn absent_wildcard_with_enabled_row_still_enables_app() {
        let integrations = [row("notepad.exe", true)];
        assert!(Integration::is_integration_enabled_in(
            &integrations,
            "notepad.exe"
        ));
    }

    #[test]
    fn wildcard_only_list_gates_arbitrary_apps_by_its_own_flag() {
        let on = [row(Integration::ALL_APPLICATIONS, true)];
        assert!(Integration::is_integration_enabled_in(&on, "anything.exe"));

        let off = [row(Integration::ALL_APPLICATIONS, false)];
        assert!(!Integration::is_integration_enabled_in(
            &off,
            "anything.exe"
        ));
    }
}
