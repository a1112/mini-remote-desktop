use serde::Serialize;
use tauri::WebviewWindow;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NativeBackdropStatus {
    pub platform: &'static str,
    pub effect: &'static str,
    pub applied: bool,
    pub detail: String,
}

impl NativeBackdropStatus {
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    pub fn applied(platform: &'static str, effect: &'static str) -> Self {
        Self {
            platform,
            effect,
            applied: true,
            detail: "Native backdrop applied".to_string(),
        }
    }

    pub fn unavailable(platform: &'static str, detail: impl Into<String>) -> Self {
        Self {
            platform,
            effect: "Unavailable",
            applied: false,
            detail: detail.into(),
        }
    }
}

pub fn configure_main_window(window: &WebviewWindow) -> NativeBackdropStatus {
    if let Err(error) = window.set_decorations(false) {
        eprintln!("failed to apply frameless chrome: {error}");
    }
    apply_native_backdrop(window)
}

#[cfg(target_os = "windows")]
fn apply_native_backdrop(window: &WebviewWindow) -> NativeBackdropStatus {
    use window_vibrancy::{apply_acrylic, apply_blur, apply_mica, apply_tabbed};

    match apply_tabbed(window, Some(true)) {
        Ok(_) => NativeBackdropStatus::applied("Windows", "Tabbed Mica"),
        Err(tabbed_error) => match apply_mica(window, Some(true)) {
            Ok(_) => NativeBackdropStatus::applied("Windows", "Mica"),
            Err(mica_error) => match apply_acrylic(window, Some((18, 24, 28, 160))) {
                Ok(_) => NativeBackdropStatus::applied("Windows", "Acrylic"),
                Err(acrylic_error) => match apply_blur(window, Some((18, 24, 28, 125))) {
                    Ok(_) => NativeBackdropStatus::applied("Windows", "Blur"),
                    Err(blur_error) => NativeBackdropStatus::unavailable(
                        "Windows",
                        format!(
                            "Tabbed Mica failed: {tabbed_error}; Mica failed: {mica_error}; Acrylic failed: {acrylic_error}; Blur failed: {blur_error}"
                        ),
                    ),
                },
            },
        },
    }
}

#[cfg(target_os = "macos")]
fn apply_native_backdrop(window: &WebviewWindow) -> NativeBackdropStatus {
    use window_vibrancy::{apply_vibrancy, NSVisualEffectMaterial, NSVisualEffectState};

    if window.label() == "main" {
        if let Err(error) = update_macos_window_corners(window) {
            return NativeBackdropStatus::unavailable("macOS", error);
        }
    }

    match apply_vibrancy(
        window,
        NSVisualEffectMaterial::HudWindow,
        Some(NSVisualEffectState::Active),
        None,
    ) {
        Ok(_) => NativeBackdropStatus::applied("macOS", "Vibrancy"),
        Err(error) => NativeBackdropStatus::unavailable("macOS", error.to_string()),
    }
}

#[cfg(target_os = "macos")]
#[allow(deprecated, unexpected_cfgs)]
pub fn update_macos_window_corners(window: &WebviewWindow) -> Result<(), String> {
    use cocoa::{
        appkit::{NSScreen, NSView, NSWindow, NSWindowStyleMask},
        base::{id, nil, BOOL, NO, YES},
    };
    use objc::{class, msg_send, sel, sel_impl};

    // AppKit owns the outer view. Clipping this layer also clips the WKWebView
    // and the vibrancy view; rounding either child leaves the other one square.
    unsafe {
        let main_thread: BOOL = msg_send![class!(NSThread), isMainThread];
        if main_thread == NO {
            return Err("window corner updates require the AppKit main thread".into());
        }
        let ns_window = window.ns_window().map_err(|error| error.to_string())? as id;
        let content = ns_window.contentView();
        if content == nil {
            return Err("main window has no AppKit content view".into());
        }
        content.setWantsLayer(YES);
        let layer = content.layer();
        if layer == nil {
            return Err("main window content view has no layer".into());
        }

        // Borderless windows have no zoom button, so use the same visible-frame
        // comparison as Tao's macOS is_maximized implementation.
        let screen = ns_window.screen();
        let maximized = screen != nil && {
            let frame = NSWindow::frame(ns_window).size;
            let available = NSScreen::visibleFrame(screen).size;
            (frame.width - available.width).abs() < 1.0
                && (frame.height - available.height).abs() < 1.0
        };
        let full_screen = ns_window
            .styleMask()
            .contains(NSWindowStyleMask::NSFullScreenWindowMask);
        let radius: f64 = if maximized || full_screen { 0.0 } else { 12.0 };
        let previous: f64 = msg_send![layer, cornerRadius];
        let clips: BOOL = msg_send![layer, masksToBounds];
        let shadow = if radius > 0.0 { YES } else { NO };
        if previous != radius || clips == NO || ns_window.hasShadow() != shadow {
            let _: () = msg_send![layer, setMasksToBounds: YES];
            let _: () = msg_send![layer, setCornerRadius: radius];
            ns_window.setHasShadow_(shadow);
            ns_window.invalidateShadow();
        }
    }
    Ok(())
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn apply_native_backdrop(_window: &WebviewWindow) -> NativeBackdropStatus {
    NativeBackdropStatus::unavailable(
        std::env::consts::OS,
        "Native backdrop is not supported on this platform",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_main_window_keeps_frameless_transparent_shadow() {
        use std::path::Path;
        use tauri::utils::{
            config::{parse::read_from, Config},
            platform::Target,
        };

        let (value, _) = read_from(Target::MacOS, Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
        let config: Config = serde_json::from_value(value).unwrap();
        let main = config
            .app
            .windows
            .iter()
            .find(|window| window.label == "main")
            .unwrap();
        assert!(
            !main.decorations,
            "the web title bar owns the window controls"
        );
        assert!(main.transparent, "corners must reveal the desktop");
        assert!(main.shadow, "the compositor draws the window shadow");
    }

    #[test]
    fn backdrop_status_records_failure() {
        let unavailable = NativeBackdropStatus::unavailable("Linux", "unsupported");
        assert!(!unavailable.applied);
        assert_eq!(unavailable.effect, "Unavailable");
    }
}
