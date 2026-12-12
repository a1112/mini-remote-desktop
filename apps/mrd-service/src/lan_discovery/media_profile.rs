use anyhow::Result;
use mrd_ipc::{MediaProfile, MediaProfileNegotiation};
use mrd_pipeline_core::ColorMode;
use mrd_proto::DeviceId;

use super::media_access_unit::LanAccessUnitCodec;
use super::{
    format_peer_capabilities, format_peer_transports, normalize_transport_kind,
    LAN_MEDIA_AV1_MAIN_420_8BIT_CAPABILITY, LAN_MEDIA_COLOR_MODE_CAPABILITY,
    LAN_MEDIA_HEVC_MAIN10_420_10BIT_CAPABILITY, LAN_MEDIA_HEVC_MAIN_420_8BIT_CAPABILITY,
    LAN_MEDIA_MAX_FPS, LAN_MEDIA_PROFILE_CONTROL_TRANSPORT, LAN_MEDIA_TARGET_BITRATE_MBPS,
    LAN_MEDIA_TARGET_FPS, LAN_MEDIA_TARGET_HEIGHT, LAN_MEDIA_TARGET_WIDTH,
    LAN_QUIC_MEDIA_PROFILE_TRANSPORT, LAN_QUIC_MEDIA_TRANSPORT, LAN_QUIC_MEDIA_V2_TRANSPORT,
};

pub(crate) fn normalize_lan_codec_name(codec: &str) -> Option<&'static str> {
    let codec = codec.trim();
    if codec.eq_ignore_ascii_case("hevc")
        || codec.eq_ignore_ascii_case("h265")
        || codec.eq_ignore_ascii_case("h.265")
    {
        Some("hevc")
    } else if codec.eq_ignore_ascii_case("av1") || codec.eq_ignore_ascii_case("aom-av1") {
        Some("av1")
    } else if codec.eq_ignore_ascii_case("h264") || codec.eq_ignore_ascii_case("h.264") {
        Some("h264")
    } else {
        None
    }
}

pub(crate) fn default_media_profile() -> MediaProfile {
    let mut profile = MediaProfile {
        width: LAN_MEDIA_TARGET_WIDTH,
        height: LAN_MEDIA_TARGET_HEIGHT,
        fps: LAN_MEDIA_TARGET_FPS,
        bitrate_mbps: LAN_MEDIA_TARGET_BITRATE_MBPS,
        codec: "hevc".to_string(),
        ..MediaProfile::default()
    };
    apply_lan_media_profile_defaults(&mut profile);
    profile
}

pub(super) fn resolve_lan_request(
    requested: Option<MediaProfile>,
    encoder_caps: &[String],
    decoder_caps: &[String],
) -> Result<MediaProfile> {
    let Some(mut profile) = requested else {
        return automatic_lan_media_profile(encoder_caps, decoder_caps);
    };
    if profile.codec.eq_ignore_ascii_case("auto") {
        let selected = automatic_lan_media_profile(encoder_caps, decoder_caps)?;
        profile.codec = selected.codec;
        profile.width = profile.width.min(selected.width);
        profile.height = profile.height.min(selected.height);
        profile.fps = profile.fps.min(selected.fps);
        profile.bitrate_mbps = profile.bitrate_mbps.min(selected.bitrate_mbps);
        apply_lan_media_profile_defaults(&mut profile);
        validate_media_profile(&profile)?;
        anyhow::ensure!(
            missing_profile_media_capabilities(&profile, encoder_caps).is_empty()
                && missing_profile_receiver_media_capabilities(&profile, decoder_caps).is_empty(),
            "no mutual codec for the requested video format"
        );
    }
    Ok(profile)
}

pub(super) fn automatic_lan_media_profile(
    encoder_capabilities: &[String],
    decoder_capabilities: &[String],
) -> Result<MediaProfile> {
    let can_use = |profile| {
        missing_profile_media_capabilities(profile, encoder_capabilities).is_empty()
            && missing_profile_receiver_media_capabilities(profile, decoder_capabilities).is_empty()
    };

    // Automatic selection follows the low-latency speed policy. H.264 is
    // generally the fastest hardware path, followed by HEVC, with AV1 kept
    // as a negotiated fallback. Every hardware candidate still requires both
    // an encoder and a decoder capability from the two peers.
    let h264 = MediaProfile {
        width: 1920,
        height: 1080,
        fps: 60,
        bitrate_mbps: 20,
        codec: "h264".to_string(),
        ..MediaProfile::default()
    };
    let hardware_h264_encoder = advertises_any(
        encoder_capabilities,
        &[
            "encode.nvenc_h264",
            "nvenc_h264",
            "encode.videotoolbox_h264",
            "videotoolbox_h264",
        ],
    );
    let hardware_h264_decoder = advertises_any(
        decoder_capabilities,
        &[
            "decode.nvdec",
            "nvdec",
            "decode.videotoolbox_h264",
            "decode.videotoolbox",
            "videotoolbox",
            "decode.linux_h264",
            "linux_h264",
        ],
    );
    if hardware_h264_encoder && hardware_h264_decoder && can_use(&h264) {
        return Ok(h264);
    }

    let mut hevc = MediaProfile {
        width: 1920,
        height: 1080,
        fps: 60,
        bitrate_mbps: 20,
        codec: "hevc".to_string(),
        ..MediaProfile::default()
    };
    apply_lan_media_profile_defaults(&mut hevc);
    let hardware_hevc_decoder = advertises_any(
        decoder_capabilities,
        &[
            "decode.nvdec_hevc",
            "nvdec_hevc",
            "nvdec_hevc_d3d11_shared",
            "decode.videotoolbox_hevc",
            "decode.linux_hevc",
            "linux_hevc",
        ],
    );
    if hardware_hevc_decoder && can_use(&hevc) {
        return Ok(hevc);
    }

    // AV1 remains an explicit and negotiated hardware path. It is considered
    // only after the mutually supported HEVC path, so enabling AV1 decode on
    // one peer cannot force the other peer to encode AV1.
    let mut av1 = MediaProfile {
        width: 1920,
        height: 1080,
        fps: 60,
        bitrate_mbps: 20,
        codec: "av1".to_string(),
        ..MediaProfile::default()
    };
    apply_lan_media_profile_defaults(&mut av1);
    let hardware_av1_encoder =
        advertises_any(encoder_capabilities, &["encode.nvenc_av1", "nvenc_av1"]);
    let hardware_av1_decoder = advertises_any(
        decoder_capabilities,
        &["decode.nvdec_av1", "nvdec_av1", "decode.videotoolbox_av1"],
    );
    if hardware_av1_encoder && hardware_av1_decoder && can_use(&av1) {
        return Ok(av1);
    }

    if can_use(&av1) {
        return Ok(bounded_software_profile(av1));
    }
    let software_h264 = MediaProfile::default();
    if can_use(&software_h264) {
        return Ok(bounded_software_profile(software_h264));
    }
    if can_use(&hevc) {
        return Ok(bounded_software_profile(hevc));
    }
    anyhow::bail!("LAN peers have no mutually available AV1, HEVC or H.264 path")
}

fn bounded_software_profile(mut profile: MediaProfile) -> MediaProfile {
    profile.width = 1280;
    profile.height = 720;
    profile.fps = 30;
    profile.bitrate_mbps = 8;
    profile
}

pub(crate) fn default_media_profile_negotiation() -> MediaProfileNegotiation {
    let profile = default_media_profile();
    MediaProfileNegotiation {
        requested: profile.clone(),
        selected: profile,
        status: "accepted".to_string(),
        reason: None,
        selected_source_id: None,
        selected_width: None,
        selected_height: None,
        downgrade_reason: None,
    }
}

pub(crate) fn apply_lan_media_profile_defaults(profile: &mut MediaProfile) {
    match normalize_lan_codec_name(&profile.codec) {
        Some("hevc") => {
            profile.codec = "hevc".to_string();
            let requests_main10 = lan_profile_requests_hevc_main10(profile);
            let requests_hdr_main10 = profile
                .color_pipeline
                .as_deref()
                .map(|pipeline| pipeline.eq_ignore_ascii_case("hdr_main10"))
                .unwrap_or(false);
            if profile.codec_profile.is_none() {
                profile.codec_profile = Some(if requests_main10 {
                    "main10".to_string()
                } else {
                    "main".to_string()
                });
            }
            if profile.bit_depth.is_none() {
                profile.bit_depth = Some(if requests_main10 { 10 } else { 8 });
            }
            if profile.chroma_subsampling.is_none() {
                profile.chroma_subsampling = Some("4:2:0".to_string());
            }
            if profile.pixel_format.is_none() {
                profile.pixel_format = Some(if requests_main10 {
                    "p010".to_string()
                } else {
                    "nv12".to_string()
                });
            }
            if profile.hdr_enabled.is_none() {
                profile.hdr_enabled = Some(requests_hdr_main10);
            }
        }
        Some("av1") => {
            profile.codec = "av1".to_string();
            if profile.codec_profile.is_none() {
                profile.codec_profile = Some("main".to_string());
            }
            if profile.bit_depth.is_none() {
                profile.bit_depth = Some(8);
            }
            if profile.chroma_subsampling.is_none() {
                profile.chroma_subsampling = Some("4:2:0".to_string());
            }
            if profile.pixel_format.is_none() {
                profile.pixel_format = Some("nv12".to_string());
            }
            if profile.hdr_enabled.is_none() {
                profile.hdr_enabled = Some(false);
            }
        }
        _ => {}
    }
}

pub(crate) fn clamp_media_profile_to_lan_capability(
    requested_profile: Option<MediaProfile>,
) -> Result<MediaProfileNegotiation> {
    let requested = requested_profile.unwrap_or_else(default_media_profile);
    validate_media_profile(&requested)?;

    let mut selected = requested.clone();
    selected.width = selected.width.min(LAN_MEDIA_TARGET_WIDTH);
    selected.height = selected.height.min(LAN_MEDIA_TARGET_HEIGHT);
    selected.fps = selected.fps.min(LAN_MEDIA_MAX_FPS);
    selected.bitrate_mbps = selected.bitrate_mbps.min(LAN_MEDIA_TARGET_BITRATE_MBPS);
    normalize_lan_media_profile(&mut selected);

    let changed = selected != requested;
    Ok(MediaProfileNegotiation {
        requested,
        selected: selected.clone(),
        status: if changed { "downgraded" } else { "accepted" }.to_string(),
        reason: if changed {
            Some("clamped to LAN QUIC media capability".to_string())
        } else {
            None
        },
        selected_source_id: None,
        selected_width: Some(selected.width),
        selected_height: Some(selected.height),
        downgrade_reason: if changed {
            Some("clamped to LAN QUIC media capability".to_string())
        } else {
            None
        },
    })
}

pub(crate) fn validate_media_profile(profile: &MediaProfile) -> Result<()> {
    if profile.width == 0 || profile.height == 0 || profile.fps == 0 || profile.bitrate_mbps == 0 {
        anyhow::bail!("media profile width, height, fps and bitrate must be greater than zero");
    }
    Ok(())
}

pub(crate) fn normalize_lan_media_profile(profile: &mut MediaProfile) {
    match normalize_lan_codec_name(&profile.codec) {
        Some(codec) => {
            profile.codec = codec.to_string();
            apply_lan_media_profile_defaults(profile);
        }
        None => {
            profile.codec = "h264".to_string();
            profile.codec_profile = None;
            profile.bit_depth = None;
            profile.chroma_subsampling = None;
            profile.pixel_format = None;
            profile.hdr_enabled = None;
        }
    }
}

pub(super) fn lan_runtime_media_profile(
    selected_profile: &MediaProfile,
    codec: LanAccessUnitCodec,
) -> MediaProfile {
    let mut profile = selected_profile.clone();
    profile.codec = codec.name().to_string();
    if codec == LanAccessUnitCodec::H264 {
        profile.codec_profile = Some("high".to_string());
        profile.bit_depth = Some(8);
        profile.chroma_subsampling = Some("4:2:0".to_string());
        profile.pixel_format = Some("nv12".to_string());
        profile.hdr_enabled = Some(false);
    } else {
        apply_lan_media_profile_defaults(&mut profile);
    }
    profile
}

pub(crate) fn ensure_peer_supports_requested_media(
    target_device_id: &DeviceId,
    transport_kind: &str,
    peer_transports: &[String],
    requested_profile: Option<&MediaProfile>,
    peer_media_capabilities: &[String],
) -> Result<()> {
    let transport = normalize_transport_kind(transport_kind);
    if transport == "quic" {
        let required = [
            LAN_QUIC_MEDIA_TRANSPORT,
            LAN_QUIC_MEDIA_PROFILE_TRANSPORT,
            LAN_QUIC_MEDIA_V2_TRANSPORT,
            LAN_MEDIA_PROFILE_CONTROL_TRANSPORT,
        ];
        let missing = required
            .iter()
            .filter(|required_transport| {
                !peer_transports
                    .iter()
                    .any(|peer_transport| peer_transport.eq_ignore_ascii_case(required_transport))
            })
            .copied()
            .collect::<Vec<_>>();
        if !missing.is_empty() {
            anyhow::bail!(
                "LAN peer does not advertise required media controls [{}]: {} supports {}. Rebuild and restart the peer mrd-service/Rdesk from the latest main branch",
                missing.join(", "),
                target_device_id.0,
                format_peer_transports(peer_transports)
            );
        }
        let profile = requested_profile
            .cloned()
            .unwrap_or_else(default_media_profile);
        let missing_capabilities =
            missing_profile_media_capabilities(&profile, peer_media_capabilities);
        if !missing_capabilities.is_empty() {
            anyhow::bail!(
                "LAN peer does not advertise required media capabilities for {} [{}]: {} supports {}. Rebuild and restart the peer mrd-service/Rdesk from the latest main branch",
                format_media_profile(&profile),
                missing_capabilities.join(", "),
                target_device_id.0,
                format_peer_capabilities(peer_media_capabilities)
            );
        }
    }
    Ok(())
}

pub(crate) fn missing_profile_media_capabilities(
    profile: &MediaProfile,
    peer_media_capabilities: &[String],
) -> Vec<String> {
    let mut groups = match LanAccessUnitCodec::from_profile(profile) {
        LanAccessUnitCodec::H264 => vec![(
            "h264 encoder",
            vec![
                "encode.nvenc_h264",
                "nvenc_h264",
                "encode.videotoolbox_h264",
                "videotoolbox_h264",
                "encode.openh264",
                "openh264_fallback",
                "openh264",
            ],
        )],
        LanAccessUnitCodec::Hevc if lan_profile_requests_hevc_main10(profile) => vec![
            (
                "hevc main10 encoder",
                vec!["encode.nvenc_hevc_main10", "nvenc_hevc_main10"],
            ),
            (
                LAN_MEDIA_HEVC_MAIN10_420_10BIT_CAPABILITY,
                vec![LAN_MEDIA_HEVC_MAIN10_420_10BIT_CAPABILITY],
            ),
        ],
        LanAccessUnitCodec::Hevc => vec![
            (
                "hevc encoder",
                vec![
                    "encode.nvenc_hevc",
                    "nvenc_hevc",
                    "encode.videotoolbox_hevc",
                    "videotoolbox_hevc",
                ],
            ),
            (
                LAN_MEDIA_HEVC_MAIN_420_8BIT_CAPABILITY,
                vec![LAN_MEDIA_HEVC_MAIN_420_8BIT_CAPABILITY],
            ),
        ],
        LanAccessUnitCodec::Av1 => vec![
            (
                "av1 encoder",
                vec!["encode.nvenc_av1", "nvenc_av1", "encode.libaom_av1"],
            ),
            (
                LAN_MEDIA_AV1_MAIN_420_8BIT_CAPABILITY,
                vec![LAN_MEDIA_AV1_MAIN_420_8BIT_CAPABILITY],
            ),
        ],
    };
    if profile_requests_non_full_color(profile) {
        groups.push((
            LAN_MEDIA_COLOR_MODE_CAPABILITY,
            vec![LAN_MEDIA_COLOR_MODE_CAPABILITY],
        ));
    }
    missing_capability_groups(peer_media_capabilities, &groups)
}

pub(crate) fn ensure_peer_can_receive_selected_media(
    peer_label: &str,
    profile: &MediaProfile,
    peer_media_capabilities: &[String],
) -> Result<()> {
    let missing_capabilities =
        missing_profile_receiver_media_capabilities(profile, peer_media_capabilities);
    if !missing_capabilities.is_empty() {
        anyhow::bail!(
            "LAN peer cannot receive selected media profile {} [{}]: {} supports {}. Rebuild and restart the peer mrd-service/Rdesk from the latest main branch",
            format_media_profile(profile),
            missing_capabilities.join(", "),
            peer_label,
            format_peer_capabilities(peer_media_capabilities)
        );
    }
    Ok(())
}

pub(crate) fn missing_profile_receiver_media_capabilities(
    profile: &MediaProfile,
    peer_media_capabilities: &[String],
) -> Vec<String> {
    let groups = match LanAccessUnitCodec::from_profile(profile) {
        LanAccessUnitCodec::H264 => vec![(
            "h264 decoder",
            vec![
                "decode.nvdec",
                "nvdec",
                "decode.videotoolbox_h264",
                "decode.videotoolbox",
                "videotoolbox",
                "decode.linux_h264",
                "linux_h264",
                "decode.ffmpeg_h264",
                "ffmpeg_h264",
                "decode.software",
                "h264_software",
                "software_decode",
            ],
        )],
        LanAccessUnitCodec::Hevc if lan_profile_requests_hevc_main10(profile) => vec![
            (
                "hevc main10 decoder",
                vec![
                    "decode.nvdec_hevc_main10",
                    "nvdec_hevc_main10",
                    "nvdec_hevc_main10_d3d11_shared",
                    "decode.ffmpeg_hevc_main10",
                    "ffmpeg_hevc_main10",
                    "software_hevc_main10",
                ],
            ),
            (
                LAN_MEDIA_HEVC_MAIN10_420_10BIT_CAPABILITY,
                vec![LAN_MEDIA_HEVC_MAIN10_420_10BIT_CAPABILITY],
            ),
        ],
        LanAccessUnitCodec::Hevc => vec![
            (
                "hevc decoder",
                vec![
                    "decode.nvdec_hevc",
                    "nvdec_hevc",
                    "nvdec_hevc_d3d11_shared",
                    "decode.videotoolbox_hevc",
                    "decode.linux_hevc",
                    "linux_hevc",
                    "decode.ffmpeg_hevc",
                    "ffmpeg_hevc",
                    "software_decode",
                ],
            ),
            (
                LAN_MEDIA_HEVC_MAIN_420_8BIT_CAPABILITY,
                vec![LAN_MEDIA_HEVC_MAIN_420_8BIT_CAPABILITY],
            ),
        ],
        LanAccessUnitCodec::Av1 => vec![
            (
                "av1 decoder",
                vec![
                    "decode.nvdec_av1",
                    "decode.libaom_av1",
                    "decode.videotoolbox_av1",
                    "nvdec_av1",
                    "decode.software_av1",
                    "software_av1",
                    "av1_software",
                ],
            ),
            (
                LAN_MEDIA_AV1_MAIN_420_8BIT_CAPABILITY,
                vec![LAN_MEDIA_AV1_MAIN_420_8BIT_CAPABILITY],
            ),
        ],
    };
    missing_capability_groups(peer_media_capabilities, &groups)
}

fn missing_capability_groups(
    peer_media_capabilities: &[String],
    groups: &[(&'static str, Vec<&'static str>)],
) -> Vec<String> {
    groups
        .iter()
        .filter(|(_, aliases)| !advertises_any(peer_media_capabilities, aliases))
        .map(|(label, aliases)| {
            if aliases.len() == 1 && aliases[0] == *label {
                (*label).to_string()
            } else {
                format!("{label} ({})", aliases.join(" | "))
            }
        })
        .collect()
}

fn advertises_any(capabilities: &[String], aliases: &[&str]) -> bool {
    capabilities.iter().any(|capability| {
        aliases
            .iter()
            .any(|alias| capability.eq_ignore_ascii_case(alias))
    })
}

#[cfg(test)]
mod automatic_profile_tests {
    use super::*;

    #[test]
    fn automatic_profile_prefers_a_mutual_hevc_path() {
        let encoder = [
            "videotoolbox_hevc".to_string(),
            LAN_MEDIA_HEVC_MAIN_420_8BIT_CAPABILITY.to_string(),
            "openh264_fallback".to_string(),
        ];
        let decoder = [
            "decode.videotoolbox_hevc".to_string(),
            LAN_MEDIA_HEVC_MAIN_420_8BIT_CAPABILITY.to_string(),
            "decode.software".to_string(),
        ];
        let selected = automatic_lan_media_profile(&encoder, &decoder).unwrap();
        assert_eq!(
            (
                selected.codec.as_str(),
                selected.width,
                selected.height,
                selected.fps
            ),
            ("hevc", 1920, 1080, 60)
        );
    }

    #[test]
    fn automatic_profile_prefers_hardware_h264_when_hevc_is_also_available() {
        let encoder = [
            "encode.nvenc_h264".to_string(),
            "encode.nvenc_hevc".to_string(),
            LAN_MEDIA_HEVC_MAIN_420_8BIT_CAPABILITY.to_string(),
        ];
        let decoder = [
            "decode.nvdec".to_string(),
            "decode.nvdec_hevc".to_string(),
            LAN_MEDIA_HEVC_MAIN_420_8BIT_CAPABILITY.to_string(),
        ];
        let selected = automatic_lan_media_profile(&encoder, &decoder).unwrap();
        assert_eq!(
            (
                selected.codec.as_str(),
                selected.width,
                selected.height,
                selected.fps,
            ),
            ("h264", 1920, 1080, 60)
        );
    }

    #[test]
    fn automatic_profile_uses_mutual_hardware_av1_after_hevc_is_unavailable() {
        let encoder = [
            "encode.nvenc_av1".to_string(),
            LAN_MEDIA_AV1_MAIN_420_8BIT_CAPABILITY.to_string(),
        ];
        let decoder = [
            "decode.nvdec_av1".to_string(),
            LAN_MEDIA_AV1_MAIN_420_8BIT_CAPABILITY.to_string(),
        ];
        let selected = automatic_lan_media_profile(&encoder, &decoder).unwrap();
        assert_eq!(
            (
                selected.codec.as_str(),
                selected.codec_profile.as_deref(),
                selected.width,
                selected.height,
                selected.fps,
            ),
            ("av1", Some("main"), 1920, 1080, 60)
        );
    }

    #[test]
    fn automatic_profile_uses_bounded_h264_when_only_h264_is_mutual() {
        let encoder = [
            "videotoolbox_hevc".to_string(),
            LAN_MEDIA_HEVC_MAIN_420_8BIT_CAPABILITY.to_string(),
            "openh264_fallback".to_string(),
        ];
        let decoder = ["decode.software".to_string()];
        let selected = automatic_lan_media_profile(&encoder, &decoder).unwrap();
        assert_eq!(
            (
                selected.codec.as_str(),
                selected.width,
                selected.height,
                selected.fps
            ),
            ("h264", 1280, 720, 30)
        );
    }

    #[test]
    fn automatic_profile_prefers_hardware_h264_over_software_hevc_decode() {
        let encoder = [
            "videotoolbox_hevc".to_string(),
            LAN_MEDIA_HEVC_MAIN_420_8BIT_CAPABILITY.to_string(),
            "videotoolbox_h264".to_string(),
        ];
        let decoder = [
            "decode.ffmpeg_hevc".to_string(),
            LAN_MEDIA_HEVC_MAIN_420_8BIT_CAPABILITY.to_string(),
            "decode.nvdec".to_string(),
        ];
        let selected = automatic_lan_media_profile(&encoder, &decoder).unwrap();
        assert_eq!(
            (
                selected.codec.as_str(),
                selected.width,
                selected.height,
                selected.fps
            ),
            ("h264", 1920, 1080, 60)
        );
    }

    #[test]
    fn automatic_profile_refuses_unusable_encode_decode_directions() {
        let encoder = [
            "decode.videotoolbox_hevc".to_string(),
            "decode.software".to_string(),
        ];
        let decoder = [
            "videotoolbox_hevc".to_string(),
            "openh264_fallback".to_string(),
        ];
        assert!(automatic_lan_media_profile(&encoder, &decoder).is_err());
    }

    #[test]
    fn software_av1_requires_complementary_directions_and_respects_explicit_limits() {
        let sender = vec![
            "encode.libaom_av1".into(),
            LAN_MEDIA_AV1_MAIN_420_8BIT_CAPABILITY.into(),
        ];
        let receiver = vec![
            "decode.libaom_av1".into(),
            LAN_MEDIA_AV1_MAIN_420_8BIT_CAPABILITY.into(),
        ];
        let selected = resolve_lan_request(None, &sender, &receiver).unwrap();
        assert_eq!(
            (selected.codec.as_str(), selected.width, selected.fps),
            ("av1", 1280, 30)
        );
        assert!(resolve_lan_request(None, &receiver, &sender).is_err());
        let limits = MediaProfile {
            width: 640,
            height: 360,
            fps: 15,
            bitrate_mbps: 2,
            codec: "auto".into(),
            ..MediaProfile::default()
        };
        let selected = resolve_lan_request(Some(limits), &sender, &receiver).unwrap();
        assert_eq!(
            (
                selected.codec.as_str(),
                selected.width,
                selected.height,
                selected.fps,
                selected.bitrate_mbps
            ),
            ("av1", 640, 360, 15, 2)
        );
    }
}

fn profile_requests_non_full_color(profile: &MediaProfile) -> bool {
    match profile.color_mode.as_deref() {
        None => false,
        Some(mode) => !mode.eq_ignore_ascii_case(ColorMode::Full.as_str()),
    }
}

pub(crate) fn lan_color_mode_for_profile(profile: &MediaProfile) -> Result<ColorMode> {
    match profile.color_mode.as_deref() {
        None => Ok(ColorMode::Full),
        Some(mode) if mode.eq_ignore_ascii_case(ColorMode::Full.as_str()) => Ok(ColorMode::Full),
        Some(mode) if mode.eq_ignore_ascii_case(ColorMode::Grayscale.as_str()) => {
            Ok(ColorMode::Grayscale)
        }
        Some(mode) if mode.eq_ignore_ascii_case(ColorMode::Monochrome.as_str()) => {
            Ok(ColorMode::Monochrome)
        }
        Some(mode) if mode.eq_ignore_ascii_case(ColorMode::LowChroma.as_str()) => {
            Ok(ColorMode::LowChroma)
        }
        Some(mode) => anyhow::bail!("unsupported LAN color_mode: {mode}"),
    }
}

pub(crate) fn lan_profile_requests_hevc_main10(profile: &MediaProfile) -> bool {
    if LanAccessUnitCodec::from_profile(profile) != LanAccessUnitCodec::Hevc {
        return false;
    }
    profile
        .codec_profile
        .as_deref()
        .map(|profile| {
            let profile = profile.to_ascii_lowercase();
            profile == "main10" || profile == "main_10"
        })
        .unwrap_or(false)
        || profile.bit_depth.map(|depth| depth >= 10).unwrap_or(false)
        || profile
            .pixel_format
            .as_deref()
            .map(|format| {
                format.eq_ignore_ascii_case("p010") || format.eq_ignore_ascii_case("p016")
            })
            .unwrap_or(false)
        || profile
            .color_pipeline
            .as_deref()
            .map(|pipeline| pipeline.eq_ignore_ascii_case("hdr_main10"))
            .unwrap_or(false)
}

pub(crate) fn format_media_profile(profile: &MediaProfile) -> String {
    let color_suffix = match (
        profile.color_mode.as_deref(),
        profile.color_pipeline.as_deref(),
    ) {
        (None, None) => String::new(),
        (mode, pipeline) => format!(
            " / color={} pipeline={}",
            mode.unwrap_or("full"),
            pipeline.unwrap_or("sdr8")
        ),
    };
    format!(
        "{}x{} @ {} FPS / {} Mbps / {}{}",
        profile.width,
        profile.height,
        profile.fps,
        profile.bitrate_mbps,
        profile.codec,
        color_suffix
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_lan_codec_aliases() {
        assert_eq!(normalize_lan_codec_name("hevc"), Some("hevc"));
        assert_eq!(normalize_lan_codec_name(" H.265 "), Some("hevc"));
        assert_eq!(normalize_lan_codec_name("h264"), Some("h264"));
        assert_eq!(normalize_lan_codec_name("AV1"), Some("av1"));
    }

    #[test]
    fn default_profile_uses_hevc_lan_defaults() {
        let profile = default_media_profile();

        assert_eq!(profile.codec, "hevc");
        assert_eq!(profile.codec_profile.as_deref(), Some("main"));
        assert_eq!(profile.bit_depth, Some(8));
        assert_eq!(profile.chroma_subsampling.as_deref(), Some("4:2:0"));
        assert_eq!(profile.pixel_format.as_deref(), Some("nv12"));
        assert_eq!(profile.hdr_enabled, Some(false));
    }

    #[test]
    fn hdr_main10_pipeline_defaults_to_10bit_hevc_profile() {
        let negotiation = clamp_media_profile_to_lan_capability(Some(MediaProfile {
            width: 1920,
            height: 1080,
            fps: 144,
            bitrate_mbps: 40,
            codec: "hevc".to_string(),
            color_pipeline: Some("hdr_main10".to_string()),
            ..MediaProfile::default()
        }))
        .unwrap();

        assert_eq!(negotiation.selected.codec, "hevc");
        assert_eq!(
            negotiation.selected.codec_profile.as_deref(),
            Some("main10")
        );
        assert_eq!(negotiation.selected.bit_depth, Some(10));
        assert_eq!(
            negotiation.selected.chroma_subsampling.as_deref(),
            Some("4:2:0")
        );
        assert_eq!(negotiation.selected.pixel_format.as_deref(), Some("p010"));
        assert_eq!(negotiation.selected.hdr_enabled, Some(true));
        assert_eq!(
            negotiation.selected.color_pipeline.as_deref(),
            Some("hdr_main10")
        );
    }

    #[test]
    fn runtime_h264_profile_uses_h264_encoder_defaults() {
        let mut selected = default_media_profile();
        selected.codec_profile = Some("main10".to_string());
        selected.bit_depth = Some(10);
        selected.pixel_format = Some("p010".to_string());
        selected.hdr_enabled = Some(true);

        let runtime = lan_runtime_media_profile(&selected, LanAccessUnitCodec::H264);

        assert_eq!(runtime.codec, "h264");
        assert_eq!(runtime.codec_profile.as_deref(), Some("high"));
        assert_eq!(runtime.bit_depth, Some(8));
        assert_eq!(runtime.chroma_subsampling.as_deref(), Some("4:2:0"));
        assert_eq!(runtime.pixel_format.as_deref(), Some("nv12"));
        assert_eq!(runtime.hdr_enabled, Some(false));
    }

    #[test]
    fn runtime_hevc_profile_preserves_selected_main10_fields() {
        let mut selected = default_media_profile();
        selected.codec_profile = Some("main10".to_string());
        selected.bit_depth = Some(10);
        selected.pixel_format = Some("p010".to_string());
        selected.hdr_enabled = Some(true);

        let runtime = lan_runtime_media_profile(&selected, LanAccessUnitCodec::Hevc);

        assert_eq!(runtime.codec, "hevc");
        assert_eq!(runtime.codec_profile.as_deref(), Some("main10"));
        assert_eq!(runtime.bit_depth, Some(10));
        assert_eq!(runtime.pixel_format.as_deref(), Some("p010"));
        assert_eq!(runtime.hdr_enabled, Some(true));
    }

    #[test]
    fn selected_hevc_receiver_requires_main_420_media_capability() {
        let profile = MediaProfile {
            codec: "hevc".to_string(),
            codec_profile: Some("main".to_string()),
            bit_depth: Some(8),
            chroma_subsampling: Some("4:2:0".to_string()),
            pixel_format: Some("nv12".to_string()),
            hdr_enabled: Some(false),
            ..default_media_profile()
        };

        let missing = missing_profile_receiver_media_capabilities(
            &profile,
            &["decode.nvdec_hevc".to_string()],
        );

        assert_eq!(
            missing,
            vec![LAN_MEDIA_HEVC_MAIN_420_8BIT_CAPABILITY.to_string()]
        );
    }

    #[test]
    fn requested_av1_sender_requires_main_420_media_capability() {
        let profile = MediaProfile {
            codec: "av1".to_string(),
            codec_profile: Some("main".to_string()),
            bit_depth: Some(8),
            chroma_subsampling: Some("4:2:0".to_string()),
            pixel_format: Some("nv12".to_string()),
            hdr_enabled: Some(false),
            ..default_media_profile()
        };

        let missing =
            missing_profile_media_capabilities(&profile, &["encode.nvenc_av1".to_string()]);

        assert_eq!(
            missing,
            vec![LAN_MEDIA_AV1_MAIN_420_8BIT_CAPABILITY.to_string()]
        );
    }

    #[test]
    fn selected_av1_receiver_requires_main_420_media_capability() {
        let profile = MediaProfile {
            codec: "av1".to_string(),
            codec_profile: Some("main".to_string()),
            bit_depth: Some(8),
            chroma_subsampling: Some("4:2:0".to_string()),
            pixel_format: Some("nv12".to_string()),
            hdr_enabled: Some(false),
            ..default_media_profile()
        };

        let missing = missing_profile_receiver_media_capabilities(
            &profile,
            &["decode.nvdec_av1".to_string()],
        );

        assert_eq!(
            missing,
            vec![LAN_MEDIA_AV1_MAIN_420_8BIT_CAPABILITY.to_string()]
        );
    }

    #[test]
    fn selected_hevc_profile_requires_receiver_hevc_decoder_capabilities() {
        let error = ensure_peer_can_receive_selected_media(
            "mac-controller",
            &MediaProfile {
                width: 2560,
                height: 1440,
                fps: 144,
                bitrate_mbps: 40,
                codec: "hevc".to_string(),
                ..MediaProfile::default()
            },
            &["videotoolbox_h264".to_string()],
        )
        .expect_err("HEVC stream should require a HEVC-capable receiver");

        let message = error.to_string();
        assert!(message.contains("hevc decoder"));
        assert!(message.contains("mac-controller"));
    }

    #[test]
    fn selected_av1_profile_requires_receiver_av1_decoder_capabilities() {
        let error = ensure_peer_can_receive_selected_media(
            "windows-controller",
            &MediaProfile {
                width: 2560,
                height: 1440,
                fps: 144,
                bitrate_mbps: 40,
                codec: "av1".to_string(),
                ..MediaProfile::default()
            },
            &["decode.nvdec_hevc".to_string()],
        )
        .expect_err("AV1 stream should require an AV1-capable receiver");

        let message = error.to_string();
        assert!(message.contains("av1 decoder"));
        assert!(message.contains("windows-controller"));
    }

    #[test]
    fn selected_hevc_profile_does_not_treat_videotoolbox_encoder_as_decoder() {
        let error = ensure_peer_can_receive_selected_media(
            "mac-controller",
            &MediaProfile {
                width: 2560,
                height: 1440,
                fps: 144,
                bitrate_mbps: 40,
                codec: "hevc".to_string(),
                ..MediaProfile::default()
            },
            &["videotoolbox_hevc".to_string()],
        )
        .expect_err("VideoToolbox HEVC encoder capability is not a decoder capability");

        assert!(error.to_string().contains("hevc decoder"));
    }

    #[test]
    fn selected_hdr_main10_profile_requires_receiver_main10_decoder_capabilities() {
        let error = ensure_peer_can_receive_selected_media(
            "windows-controller",
            &MediaProfile {
                width: 2560,
                height: 1440,
                fps: 144,
                bitrate_mbps: 80,
                codec: "hevc".to_string(),
                codec_profile: Some("main10".to_string()),
                bit_depth: Some(10),
                chroma_subsampling: Some("4:2:0".to_string()),
                pixel_format: Some("p010".to_string()),
                color_pipeline: Some("hdr_main10".to_string()),
                ..MediaProfile::default()
            },
            &["decode.nvdec_hevc".to_string()],
        )
        .expect_err("Main10 selected profiles require a Main10-capable receiver");

        let message = error.to_string();
        assert!(message.contains("hevc main10 decoder"));
        assert!(message.contains("decode.nvdec_hevc_main10"));
    }

    #[test]
    fn selected_hevc_profile_rejects_generic_videotoolbox_decoder_alias() {
        let error = ensure_peer_can_receive_selected_media(
            "mac-controller",
            &MediaProfile {
                width: 2560,
                height: 1440,
                fps: 144,
                bitrate_mbps: 40,
                codec: "hevc".to_string(),
                ..MediaProfile::default()
            },
            &[
                "decode.videotoolbox".to_string(),
                "videotoolbox".to_string(),
            ],
        )
        .expect_err("HEVC stream should require the HEVC-specific VideoToolbox decoder cap");

        let message = error.to_string();
        assert!(message.contains("hevc decoder"));
        assert!(message.contains("decode.videotoolbox_hevc"));
    }

    #[test]
    fn selected_h264_profile_accepts_macos_videotoolbox_h264_receiver() {
        ensure_peer_can_receive_selected_media(
            "mac-controller",
            &MediaProfile {
                width: 2560,
                height: 1440,
                fps: 144,
                bitrate_mbps: 80,
                codec: "H264".to_string(),
                ..MediaProfile::default()
            },
            &["decode.videotoolbox_h264".to_string()],
        )
        .expect("macOS VideoToolbox H.264 receiver should pass H.264 selected profile preflight");
    }

    #[test]
    fn selected_hevc_profile_accepts_macos_videotoolbox_receiver() {
        ensure_peer_can_receive_selected_media(
            "mac-controller",
            &MediaProfile {
                width: 2560,
                height: 1440,
                fps: 144,
                bitrate_mbps: 40,
                codec: "HEVC".to_string(),
                ..MediaProfile::default()
            },
            &[
                "decode.videotoolbox_hevc".to_string(),
                LAN_MEDIA_HEVC_MAIN_420_8BIT_CAPABILITY.to_string(),
            ],
        )
        .expect("macOS VideoToolbox receiver should pass HEVC selected profile preflight");
    }

    #[test]
    fn lan_color_mode_for_profile_maps_stable_strings() {
        let mut profile = default_media_profile();
        assert_eq!(
            lan_color_mode_for_profile(&profile).unwrap(),
            ColorMode::Full
        );

        profile.color_mode = Some("full".to_string());
        assert_eq!(
            lan_color_mode_for_profile(&profile).unwrap(),
            ColorMode::Full
        );

        profile.color_mode = Some("grayscale".to_string());
        assert_eq!(
            lan_color_mode_for_profile(&profile).unwrap(),
            ColorMode::Grayscale
        );

        profile.color_mode = Some("monochrome".to_string());
        assert_eq!(
            lan_color_mode_for_profile(&profile).unwrap(),
            ColorMode::Monochrome
        );

        profile.color_mode = Some("low_chroma".to_string());
        assert_eq!(
            lan_color_mode_for_profile(&profile).unwrap(),
            ColorMode::LowChroma
        );

        profile.color_mode = Some("sepia".to_string());
        let error = lan_color_mode_for_profile(&profile).expect_err("unknown color mode rejected");
        assert!(error.to_string().contains("unsupported LAN color_mode"));
    }

    #[test]
    fn lan_profile_requests_hevc_main10_from_stable_profile_fields() {
        let mut profile = MediaProfile {
            width: 2560,
            height: 1440,
            fps: 144,
            bitrate_mbps: 80,
            codec: "hevc".to_string(),
            ..MediaProfile::default()
        };
        assert!(!lan_profile_requests_hevc_main10(&profile));

        profile.codec_profile = Some("main10".to_string());
        assert!(lan_profile_requests_hevc_main10(&profile));

        profile.codec_profile = None;
        profile.bit_depth = Some(10);
        assert!(lan_profile_requests_hevc_main10(&profile));

        profile.bit_depth = None;
        profile.pixel_format = Some("p010".to_string());
        assert!(lan_profile_requests_hevc_main10(&profile));

        profile.pixel_format = None;
        profile.color_pipeline = Some("hdr_main10".to_string());
        assert!(lan_profile_requests_hevc_main10(&profile));
    }
}
