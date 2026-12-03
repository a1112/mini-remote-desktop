//! Conversions at the boundary between the session domain and the local wire protocol.
use mrd_ipc::{
    RemoteAuthorizationState, RemoteMediaState, RemotePermissionScope, RemoteRouteKind,
    RemoteRouteState,
};

pub fn permission_scope_to_wire(scope: mrd_session::PermissionScope) -> RemotePermissionScope {
    use mrd_session::PermissionScope as Domain;

    match scope {
        Domain::ScreenView => RemotePermissionScope::ScreenView,
        Domain::InputPointer => RemotePermissionScope::InputPointer,
        Domain::InputKeyboard => RemotePermissionScope::InputKeyboard,
        Domain::ClipboardRead => RemotePermissionScope::ClipboardRead,
        Domain::ClipboardWrite => RemotePermissionScope::ClipboardWrite,
        Domain::FileRead => RemotePermissionScope::FileRead,
        Domain::FileWrite => RemotePermissionScope::FileWrite,
        Domain::AudioListen => RemotePermissionScope::AudioListen,
        Domain::AudioTalk => RemotePermissionScope::AudioTalk,
        Domain::DisplaySwitch => RemotePermissionScope::DisplaySwitch,
        Domain::DisplayMultiView => RemotePermissionScope::DisplayMultiView,
        Domain::PowerRestart => RemotePermissionScope::PowerRestart,
        Domain::PowerShutdown => RemotePermissionScope::PowerShutdown,
        Domain::TerminalOpen => RemotePermissionScope::TerminalOpen,
        Domain::PrivacyBlockLocalInput => RemotePermissionScope::PrivacyBlockLocalInput,
        Domain::PrivacyBlankScreen => RemotePermissionScope::PrivacyBlankScreen,
        Domain::SecureDesktopView => RemotePermissionScope::SecureDesktopView,
        Domain::SecureDesktopControl => RemotePermissionScope::SecureDesktopControl,
    }
}

pub fn permission_scope_from_wire(scope: RemotePermissionScope) -> mrd_session::PermissionScope {
    match scope {
        RemotePermissionScope::ScreenView => mrd_session::PermissionScope::ScreenView,
        RemotePermissionScope::InputPointer => mrd_session::PermissionScope::InputPointer,
        RemotePermissionScope::InputKeyboard => mrd_session::PermissionScope::InputKeyboard,
        RemotePermissionScope::ClipboardRead => mrd_session::PermissionScope::ClipboardRead,
        RemotePermissionScope::ClipboardWrite => mrd_session::PermissionScope::ClipboardWrite,
        RemotePermissionScope::FileRead => mrd_session::PermissionScope::FileRead,
        RemotePermissionScope::FileWrite => mrd_session::PermissionScope::FileWrite,
        RemotePermissionScope::AudioListen => mrd_session::PermissionScope::AudioListen,
        RemotePermissionScope::AudioTalk => mrd_session::PermissionScope::AudioTalk,
        RemotePermissionScope::DisplaySwitch => mrd_session::PermissionScope::DisplaySwitch,
        RemotePermissionScope::DisplayMultiView => mrd_session::PermissionScope::DisplayMultiView,
        RemotePermissionScope::PowerRestart => mrd_session::PermissionScope::PowerRestart,
        RemotePermissionScope::PowerShutdown => mrd_session::PermissionScope::PowerShutdown,
        RemotePermissionScope::TerminalOpen => mrd_session::PermissionScope::TerminalOpen,
        RemotePermissionScope::PrivacyBlockLocalInput => {
            mrd_session::PermissionScope::PrivacyBlockLocalInput
        }
        RemotePermissionScope::PrivacyBlankScreen => {
            mrd_session::PermissionScope::PrivacyBlankScreen
        }
        RemotePermissionScope::SecureDesktopView => mrd_session::PermissionScope::SecureDesktopView,
        RemotePermissionScope::SecureDesktopControl => {
            mrd_session::PermissionScope::SecureDesktopControl
        }
    }
}

pub fn authorization_to_wire(state: &mrd_session::AuthorizationState) -> RemoteAuthorizationState {
    match state {
        mrd_session::AuthorizationState::Pending => RemoteAuthorizationState::Authorizing,
        mrd_session::AuthorizationState::Granted { .. } => RemoteAuthorizationState::Granted,
        mrd_session::AuthorizationState::Denied { .. } => RemoteAuthorizationState::Denied,
        mrd_session::AuthorizationState::Revoked { .. } => RemoteAuthorizationState::Revoked,
    }
}

pub fn route_kind_to_wire(kind: mrd_session::RouteKind) -> RemoteRouteKind {
    match kind {
        mrd_session::RouteKind::LanQuic => RemoteRouteKind::LanQuic,
        mrd_session::RouteKind::WebRtcDirect => RemoteRouteKind::WebRtcDirect,
        mrd_session::RouteKind::WebRtcRelay => RemoteRouteKind::WebRtcRelay,
    }
}

pub fn route_state_to_wire(state: &mrd_session::RouteState) -> RemoteRouteState {
    match state {
        mrd_session::RouteState::Idle => RemoteRouteState::Idle,
        mrd_session::RouteState::Establishing(_) => RemoteRouteState::Connecting,
        mrd_session::RouteState::Active(_) => RemoteRouteState::Connected,
        mrd_session::RouteState::Failed { .. } => RemoteRouteState::Failed,
    }
}

pub fn media_state_to_wire(state: &mrd_session::MediaState) -> RemoteMediaState {
    match state {
        mrd_session::MediaState::Idle => RemoteMediaState::Idle,
        mrd_session::MediaState::Starting => RemoteMediaState::Starting,
        mrd_session::MediaState::Streaming => RemoteMediaState::Streaming,
        mrd_session::MediaState::Stopped => RemoteMediaState::Stopped,
        mrd_session::MediaState::Failed { .. } => RemoteMediaState::Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_domain_permission_scopes_have_exact_wire_projections() {
        use mrd_session::PermissionScope as Domain;

        let pairs = [
            (Domain::ScreenView, RemotePermissionScope::ScreenView),
            (Domain::InputPointer, RemotePermissionScope::InputPointer),
            (Domain::InputKeyboard, RemotePermissionScope::InputKeyboard),
            (Domain::ClipboardRead, RemotePermissionScope::ClipboardRead),
            (
                Domain::ClipboardWrite,
                RemotePermissionScope::ClipboardWrite,
            ),
            (Domain::FileRead, RemotePermissionScope::FileRead),
            (Domain::FileWrite, RemotePermissionScope::FileWrite),
            (Domain::AudioListen, RemotePermissionScope::AudioListen),
            (Domain::AudioTalk, RemotePermissionScope::AudioTalk),
            (Domain::DisplaySwitch, RemotePermissionScope::DisplaySwitch),
            (
                Domain::DisplayMultiView,
                RemotePermissionScope::DisplayMultiView,
            ),
            (Domain::PowerRestart, RemotePermissionScope::PowerRestart),
            (Domain::PowerShutdown, RemotePermissionScope::PowerShutdown),
            (Domain::TerminalOpen, RemotePermissionScope::TerminalOpen),
            (
                Domain::PrivacyBlockLocalInput,
                RemotePermissionScope::PrivacyBlockLocalInput,
            ),
            (
                Domain::PrivacyBlankScreen,
                RemotePermissionScope::PrivacyBlankScreen,
            ),
            (
                Domain::SecureDesktopView,
                RemotePermissionScope::SecureDesktopView,
            ),
            (
                Domain::SecureDesktopControl,
                RemotePermissionScope::SecureDesktopControl,
            ),
        ];

        for (domain, wire) in pairs {
            assert_eq!(permission_scope_to_wire(domain), wire);
            assert_eq!(permission_scope_from_wire(wire), domain);
        }
    }
}
