use serde::{Deserialize, Serialize};

/// The system permission panes that Rdesk can open from its native shell.
///
/// Keep this enum intentionally small: the command must never accept an
/// arbitrary URL or an arbitrary command line from the frontend.
#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SystemPermission {
    ScreenRecording,
    Accessibility,
}

impl SystemPermission {
    #[cfg(target_os = "macos")]
    fn settings_url(self) -> &'static str {
        match self {
            Self::ScreenRecording => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
            }
            Self::Accessibility => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
            }
        }
    }
}

/// Open the matching native system permission pane.
///
/// The executable path and both URL targets are fixed at compile time. On
/// other platforms there is no equivalent pane in this desktop client, so the
/// caller receives an explicit unsupported error.
#[tauri::command]
pub(crate) async fn open_system_permission_settings(
    permission: SystemPermission,
) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let destinations: &[&[&str]] = &[
            &[permission.settings_url()],
            &["-b", "com.apple.systempreferences"],
        ];
        for args in destinations {
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                tokio::process::Command::new("/usr/bin/open")
                    .kill_on_drop(true)
                    .args(*args)
                    .status(),
            )
            .await;
            if matches!(result, Ok(Ok(status)) if status.success()) {
                return Ok(());
            }
        }
        Err("无法打开 macOS 系统设置".into())
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = permission;
        Err("系统权限设置跳转仅支持 macOS".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::SystemPermission;

    #[test]
    fn permission_wire_values_are_strict_and_stable() {
        assert_eq!(
            serde_json::from_str::<SystemPermission>(r#""screen_recording""#).unwrap(),
            SystemPermission::ScreenRecording
        );
        assert_eq!(
            serde_json::from_str::<SystemPermission>(r#""accessibility""#).unwrap(),
            SystemPermission::Accessibility
        );
        assert!(serde_json::from_str::<SystemPermission>(r#""screenRecording""#).is_err());
        assert!(serde_json::from_str::<SystemPermission>(r#""camera""#).is_err());
        assert!(
            serde_json::from_str::<SystemPermission>(r#""x-apple.systempreferences:custom""#)
                .is_err()
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_targets_are_fixed_to_the_supported_security_panes() {
        assert_eq!(
            SystemPermission::ScreenRecording.settings_url(),
            "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
        );
        assert_eq!(
            SystemPermission::Accessibility.settings_url(),
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
        );
    }
}
