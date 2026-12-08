use super::media_receiver_decoder::create_lan_video_decoder_for;
use super::protocol::{
    LAN_INPUT_CONTROL_CAPABILITY, LAN_QUIC_MEDIA_V2_TRANSPORT, LAN_QUIC_MEDIA_V3_TRANSPORT,
    LAN_QUIC_PERSISTENT_MEDIA_60FPS_TRANSPORT, LAN_QUIC_PERSISTENT_MEDIA_TRANSPORT,
    LAN_QUIC_RELIABLE_MEDIA_TRANSPORT, LAN_QUIC_TRANSPORT_MUX_V1,
};
#[cfg(not(windows))]
use super::{
    media_access_unit::LanAccessUnitCodec,
    media_receiver_decoder_candidates::preferred_lan_receiver_decoder_candidates,
};

#[cfg(windows)]
pub(super) const LAN_CAPTURE_DXGI_CAPABILITY: &str = "dxgi_capture";
#[cfg(windows)]
pub(super) const LAN_ENCODE_NVENC_H264_CAPABILITY: &str = "nvenc_h264";
#[cfg(windows)]
pub(super) const LAN_ENCODE_NVENC_HEVC_CAPABILITY: &str = "encode.nvenc_hevc";
#[cfg(windows)]
pub(super) const LAN_ENCODE_NVENC_HEVC_MAIN10_CAPABILITY: &str = "encode.nvenc_hevc_main10";
#[cfg(windows)]
pub(super) const LAN_ENCODE_NVENC_AV1_CAPABILITY: &str = "encode.nvenc_av1";
#[cfg(windows)]
pub(super) const LAN_DECODE_NVDEC_CAPABILITY: &str = "nvdec";
#[cfg(windows)]
pub(super) const LAN_DECODE_NVDEC_HEVC_CAPABILITY: &str = "decode.nvdec_hevc";
#[cfg(windows)]
pub(super) const LAN_DECODE_NVDEC_HEVC_MAIN10_CAPABILITY: &str = "decode.nvdec_hevc_main10";
#[cfg(windows)]
pub(super) const LAN_DECODE_NVDEC_AV1_CAPABILITY: &str = "decode.nvdec_av1";

pub(super) const LAN_MEDIA_HEVC_MAIN_420_8BIT_CAPABILITY: &str = "media.hevc_main_420_8bit";
pub(super) const LAN_MEDIA_HEVC_MAIN10_420_10BIT_CAPABILITY: &str = "media.hevc_main10_420_10bit";
pub(super) const LAN_MEDIA_AV1_MAIN_420_8BIT_CAPABILITY: &str = "media.av1_main_420_8bit";
pub(super) const LAN_MEDIA_COLOR_MODE_CAPABILITY: &str = "media.color_mode_v1";

#[cfg(windows)]
pub(super) const LAN_RENDER_D3D11_NATIVE_CAPABILITY: &str = "d3d11_native_render";
#[cfg(all(windows, test))]
pub(super) const LAN_RENDER_D3D11_SHARED_NV12_CAPABILITY: &str = "render.d3d11_shared_nv12";

#[cfg(target_os = "macos")]
pub(super) const LAN_CAPTURE_MACOS_CAPABILITY: &str = "macos_capture";
#[cfg(target_os = "macos")]
pub(super) const LAN_ENCODE_VIDEOTOOLBOX_H264_CAPABILITY: &str = "videotoolbox_h264";
#[cfg(target_os = "macos")]
pub(super) const LAN_ENCODE_VIDEOTOOLBOX_HEVC_CAPABILITY: &str = "videotoolbox_hevc";
#[cfg(target_os = "macos")]
pub(super) const LAN_DECODE_VIDEOTOOLBOX_CAPABILITY: &str = "videotoolbox";
#[cfg(target_os = "macos")]
pub(super) const LAN_DECODE_VIDEOTOOLBOX_H264_CAPABILITY: &str = "decode.videotoolbox_h264";
#[cfg(target_os = "macos")]
pub(super) const LAN_DECODE_VIDEOTOOLBOX_HEVC_CAPABILITY: &str = "decode.videotoolbox_hevc";
#[cfg(target_os = "macos")]
pub(super) const LAN_RENDER_MACOS_NATIVE_CAPABILITY: &str = "macos_native_render";

#[cfg(test)]
pub(super) fn lan_media_capabilities() -> Vec<String> {
    // Task 19 re-enables this only with authenticated ControlEnvelopeV2.
    lan_media_capabilities_with_input_control(false)
}

#[cfg(test)]
pub(super) fn lan_media_capabilities_with_input_control(
    input_control_available: bool,
) -> Vec<String> {
    lan_media_capabilities_for(
        input_control_available,
        &mrd_kernel::BackendSource::Installed,
    )
}

pub(super) fn lan_media_capabilities_for(
    input_control_available: bool,
    backends: &mrd_kernel::BackendSource,
) -> Vec<String> {
    let mut capabilities = vec![
        LAN_QUIC_MEDIA_V2_TRANSPORT.to_string(),
        LAN_QUIC_MEDIA_V3_TRANSPORT.to_string(),
        LAN_QUIC_RELIABLE_MEDIA_TRANSPORT.to_string(),
        LAN_QUIC_PERSISTENT_MEDIA_TRANSPORT.to_string(),
        LAN_QUIC_TRANSPORT_MUX_V1.to_string(),
        LAN_QUIC_PERSISTENT_MEDIA_60FPS_TRANSPORT.to_string(),
    ];
    #[cfg(windows)]
    {
        let capture_available = mrd_capture_api::capture_api(backends).is_ok();
        capabilities.extend(
            windows_lan_media_capabilities(backends)
                .into_iter()
                .filter(|item| capture_available || item != LAN_CAPTURE_DXGI_CAPABILITY),
        );
    }
    #[cfg(target_os = "macos")]
    {
        let capture_available = mrd_capture_api::capture_api(backends).is_ok();
        capabilities.extend(
            macos_lan_media_capabilities(backends)
                .into_iter()
                .filter(|item| capture_available || item != LAN_CAPTURE_MACOS_CAPABILITY),
        );
        if crate::session_audio::supported(backends) {
            capabilities.push(crate::session_audio::CAPABILITY.to_string());
        }
    }
    #[cfg(target_os = "linux")]
    if mrd_capture_api::capture_api(backends).is_ok() {
        capabilities.push("pipewire_capture".to_string());
    }
    #[cfg(not(windows))]
    {
        if backends.encoder(640, 480, 30, 2_000_000).is_ok() {
            capabilities.push("openh264_fallback".to_string());
        }
        for (codec, backend, capability) in [
            (LanAccessUnitCodec::H264, "h264_software", "decode.software"),
            (
                LanAccessUnitCodec::H264,
                "ffmpeg_h264",
                "decode.ffmpeg_h264",
            ),
            (
                LanAccessUnitCodec::Hevc,
                "ffmpeg_hevc",
                "decode.ffmpeg_hevc",
            ),
            #[cfg(target_os = "linux")]
            (LanAccessUnitCodec::H264, "linux_h264", "decode.linux_h264"),
            #[cfg(target_os = "linux")]
            (LanAccessUnitCodec::Hevc, "linux_hevc", "decode.linux_hevc"),
        ] {
            if receiver_backend_available(backends, codec, backend) {
                capabilities.push(capability.to_string());
                if codec == LanAccessUnitCodec::Hevc
                    && !capabilities
                        .iter()
                        .any(|name| name == LAN_MEDIA_HEVC_MAIN_420_8BIT_CAPABILITY)
                {
                    capabilities.push(LAN_MEDIA_HEVC_MAIN_420_8BIT_CAPABILITY.to_string());
                }
            }
        }
    }
    #[cfg(not(windows))]
    let software_av1_sender = crate::hardware_codec::probe_libaom_encoder(backends).is_ok();
    #[cfg(windows)]
    let software_av1_sender = false;
    let software_av1_receiver = create_lan_video_decoder_for(backends, "libaom_av1").is_ok();
    if software_av1_sender {
        capabilities.push("encode.libaom_av1".into());
    }
    if software_av1_receiver {
        capabilities.push("decode.libaom_av1".into());
        if !capabilities.iter().any(|s| s == "decode.software_av1") {
            capabilities.push("decode.software_av1".into());
        }
    }
    if (software_av1_sender || software_av1_receiver)
        && !capabilities
            .iter()
            .any(|s| s == LAN_MEDIA_AV1_MAIN_420_8BIT_CAPABILITY)
    {
        capabilities.push(LAN_MEDIA_AV1_MAIN_420_8BIT_CAPABILITY.into());
    }
    if input_control_available {
        capabilities.push(LAN_INPUT_CONTROL_CAPABILITY.to_string());
    }
    capabilities
}

#[cfg(not(windows))]
fn receiver_backend_available(
    backends: &mrd_kernel::BackendSource,
    codec: LanAccessUnitCodec,
    backend: &str,
) -> bool {
    preferred_lan_receiver_decoder_candidates(codec).contains(&backend)
        && create_lan_video_decoder_for(backends, backend).is_ok()
}

#[cfg(windows)]
#[derive(Debug, Clone, Copy, Default)]
struct WindowsLanMediaCapabilityProbe {
    nvenc_h264: bool,
    nvenc_hevc: bool,
    nvenc_hevc_main10: bool,
    nvenc_av1: bool,
    nvdec_h264: bool,
    nvdec_hevc: bool,
    nvdec_hevc_main10: bool,
    nvdec_av1: bool,
    software_h264_encoder: bool,
    software_h264_decoder: bool,
    software_av1_decoder: bool,
    d3d11_renderer: bool,
}

#[cfg(windows)]
fn windows_lan_media_capabilities(backends: &mrd_kernel::BackendSource) -> Vec<String> {
    windows_lan_media_capabilities_from_probe(probe_windows_lan_media_capabilities_for(backends))
}

#[cfg(windows)]
fn probe_windows_lan_media_capabilities_for(
    backends: &mrd_kernel::BackendSource,
) -> WindowsLanMediaCapabilityProbe {
    use mrd_render::RendererFactory as _;

    WindowsLanMediaCapabilityProbe {
        nvenc_h264: crate::hardware_codec::probe(backends, crate::hardware_codec::Probe::NvencH264)
            .is_ok(),
        nvenc_hevc: crate::hardware_codec::probe(backends, crate::hardware_codec::Probe::NvencHevc)
            .is_ok(),
        nvenc_hevc_main10: crate::hardware_codec::probe(
            backends,
            crate::hardware_codec::Probe::NvencHevcMain10,
        )
        .is_ok(),
        nvenc_av1: crate::hardware_codec::probe(backends, crate::hardware_codec::Probe::NvencAv1)
            .is_ok(),
        nvdec_h264: crate::hardware_codec::probe(backends, crate::hardware_codec::Probe::NvdecH264)
            .is_ok(),
        nvdec_hevc: crate::hardware_codec::probe(backends, crate::hardware_codec::Probe::NvdecHevc)
            .is_ok(),
        nvdec_hevc_main10: crate::hardware_codec::probe(
            backends,
            crate::hardware_codec::Probe::NvdecHevcMain10,
        )
        .is_ok(),
        nvdec_av1: crate::hardware_codec::probe(backends, crate::hardware_codec::Probe::NvdecAv1)
            .is_ok(),
        software_h264_encoder: backends.encoder(640, 480, 30, 0).is_ok(),
        software_h264_decoder: backends.decoder().is_ok(),
        software_av1_decoder: crate::hardware_codec::decoder(backends, "software_av1").is_ok(),
        d3d11_renderer: mrd_render_d3d11::D3d11RendererFactory.create().is_ok(),
    }
}

#[cfg(windows)]
fn windows_lan_media_capabilities_from_probe(probe: WindowsLanMediaCapabilityProbe) -> Vec<String> {
    // Capture and color-mode identifiers describe the implemented protocol. Codec
    // and renderer identifiers below require runtime evidence. A D3D11 device
    // alone does not prove shared NV12 interop, so that claim is not advertised.
    let mut capabilities = vec![
        LAN_CAPTURE_DXGI_CAPABILITY.to_string(),
        LAN_MEDIA_COLOR_MODE_CAPABILITY.to_string(),
        crate::display_mode::capability_name().to_string(),
    ];
    for (available, capability) in [
        (probe.nvenc_h264, LAN_ENCODE_NVENC_H264_CAPABILITY),
        (probe.nvenc_hevc, LAN_ENCODE_NVENC_HEVC_CAPABILITY),
        (
            probe.nvenc_hevc_main10,
            LAN_ENCODE_NVENC_HEVC_MAIN10_CAPABILITY,
        ),
        (probe.nvenc_av1, LAN_ENCODE_NVENC_AV1_CAPABILITY),
        (probe.nvdec_h264, LAN_DECODE_NVDEC_CAPABILITY),
        (probe.nvdec_hevc, LAN_DECODE_NVDEC_HEVC_CAPABILITY),
        (
            probe.nvdec_hevc_main10,
            LAN_DECODE_NVDEC_HEVC_MAIN10_CAPABILITY,
        ),
        (probe.nvdec_av1, LAN_DECODE_NVDEC_AV1_CAPABILITY),
        (probe.software_h264_encoder, "openh264_fallback"),
        // Unlike generic software_decode, this alias only advertises H.264.
        (probe.software_h264_decoder, "decode.software"),
        (probe.software_av1_decoder, "decode.software_av1"),
        (probe.d3d11_renderer, LAN_RENDER_D3D11_NATIVE_CAPABILITY),
        (
            probe.nvenc_hevc || probe.nvdec_hevc,
            LAN_MEDIA_HEVC_MAIN_420_8BIT_CAPABILITY,
        ),
        (
            probe.nvenc_hevc_main10 || probe.nvdec_hevc_main10,
            LAN_MEDIA_HEVC_MAIN10_420_10BIT_CAPABILITY,
        ),
        (
            probe.nvenc_av1 || probe.nvdec_av1 || probe.software_av1_decoder,
            LAN_MEDIA_AV1_MAIN_420_8BIT_CAPABILITY,
        ),
    ] {
        if available {
            capabilities.push(capability.to_string());
        }
    }
    capabilities
}

#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Copy)]
pub(super) struct MacosLanMediaCapabilityProbe {
    pub(super) videotoolbox_h264_encoder: bool,
    pub(super) videotoolbox_hevc_encoder: bool,
    pub(super) videotoolbox_h264_decoder: bool,
    pub(super) videotoolbox_hevc_decoder: bool,
}

#[cfg(target_os = "macos")]
fn macos_lan_media_capabilities(backends: &mrd_kernel::BackendSource) -> Vec<String> {
    macos_lan_media_capabilities_from_probe(probe_macos_lan_media_capabilities_for(backends))
}

#[cfg(target_os = "macos")]
#[cfg(test)]
pub(super) fn probe_macos_lan_media_capabilities() -> MacosLanMediaCapabilityProbe {
    probe_macos_lan_media_capabilities_for(&mrd_kernel::BackendSource::Installed)
}

#[cfg(target_os = "macos")]
fn probe_macos_lan_media_capabilities_for(
    backends: &mrd_kernel::BackendSource,
) -> MacosLanMediaCapabilityProbe {
    use crate::hardware_codec::{self, Encoder, Probe};

    let has_encoder = |probe, encoder| {
        hardware_codec::probe(backends, probe).is_ok()
            && hardware_codec::encoder(
                backends,
                encoder,
                640,
                480,
                30,
                2_000_000,
                mrd_pipeline_core::ColorMode::Full,
            )
            .is_ok()
    };
    MacosLanMediaCapabilityProbe {
        videotoolbox_h264_encoder: has_encoder(
            Probe::VideoToolboxH264Encode,
            Encoder::VideoToolboxH264,
        ),
        videotoolbox_hevc_encoder: has_encoder(
            Probe::VideoToolboxHevcEncode,
            Encoder::VideoToolboxHevc,
        ),
        videotoolbox_h264_decoder: receiver_backend_available(
            backends,
            LanAccessUnitCodec::H264,
            "videotoolbox",
        ),
        videotoolbox_hevc_decoder: receiver_backend_available(
            backends,
            LanAccessUnitCodec::Hevc,
            "videotoolbox_hevc",
        ),
    }
}

#[cfg(target_os = "macos")]
pub(super) fn macos_lan_media_capabilities_from_probe(
    probe: MacosLanMediaCapabilityProbe,
) -> Vec<String> {
    let mut capabilities = vec![
        LAN_CAPTURE_MACOS_CAPABILITY.to_string(),
        LAN_RENDER_MACOS_NATIVE_CAPABILITY.to_string(),
    ];
    if probe.videotoolbox_h264_encoder {
        capabilities.push(LAN_ENCODE_VIDEOTOOLBOX_H264_CAPABILITY.to_string());
    }
    if probe.videotoolbox_hevc_encoder {
        capabilities.push(LAN_ENCODE_VIDEOTOOLBOX_HEVC_CAPABILITY.to_string());
    }
    if probe.videotoolbox_hevc_encoder || probe.videotoolbox_hevc_decoder {
        capabilities.push(LAN_MEDIA_HEVC_MAIN_420_8BIT_CAPABILITY.to_string());
    }
    if probe.videotoolbox_h264_decoder {
        capabilities.push(LAN_DECODE_VIDEOTOOLBOX_H264_CAPABILITY.to_string());
    }
    if probe.videotoolbox_hevc_decoder {
        capabilities.push(LAN_DECODE_VIDEOTOOLBOX_HEVC_CAPABILITY.to_string());
    }
    if probe.videotoolbox_h264_decoder && probe.videotoolbox_hevc_decoder {
        capabilities.push(LAN_DECODE_VIDEOTOOLBOX_CAPABILITY.to_string());
    }
    capabilities
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_capabilities_do_not_advertise_unavailable_codecs() {
        let capabilities =
            windows_lan_media_capabilities_from_probe(WindowsLanMediaCapabilityProbe::default());
        for capability in [
            LAN_ENCODE_NVENC_H264_CAPABILITY,
            LAN_ENCODE_NVENC_HEVC_CAPABILITY,
            LAN_ENCODE_NVENC_HEVC_MAIN10_CAPABILITY,
            LAN_ENCODE_NVENC_AV1_CAPABILITY,
            LAN_DECODE_NVDEC_CAPABILITY,
            LAN_DECODE_NVDEC_HEVC_CAPABILITY,
            LAN_DECODE_NVDEC_HEVC_MAIN10_CAPABILITY,
            LAN_DECODE_NVDEC_AV1_CAPABILITY,
            LAN_MEDIA_HEVC_MAIN_420_8BIT_CAPABILITY,
            LAN_MEDIA_HEVC_MAIN10_420_10BIT_CAPABILITY,
            LAN_MEDIA_AV1_MAIN_420_8BIT_CAPABILITY,
            LAN_RENDER_D3D11_NATIVE_CAPABILITY,
            LAN_RENDER_D3D11_SHARED_NV12_CAPABILITY,
        ] {
            assert!(
                !capabilities.iter().any(|item| item == capability),
                "unavailable {capability}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_capabilities_preserve_probed_software_fallbacks() {
        let capabilities =
            windows_lan_media_capabilities_from_probe(WindowsLanMediaCapabilityProbe {
                software_h264_encoder: true,
                software_h264_decoder: true,
                software_av1_decoder: true,
                ..Default::default()
            });
        for capability in [
            "openh264_fallback",
            "decode.software",
            "decode.software_av1",
            LAN_MEDIA_AV1_MAIN_420_8BIT_CAPABILITY,
        ] {
            assert!(
                capabilities.iter().any(|item| item == capability),
                "available {capability}"
            );
        }
        assert!(!capabilities.contains(&LAN_DECODE_NVDEC_CAPABILITY.to_string()));
        assert!(!capabilities.contains(&LAN_ENCODE_NVENC_AV1_CAPABILITY.to_string()));
    }

    #[cfg(windows)]
    #[test]
    fn windows_capabilities_keep_partial_codec_directions_independent() {
        let capabilities =
            windows_lan_media_capabilities_from_probe(WindowsLanMediaCapabilityProbe {
                nvenc_h264: true,
                nvenc_hevc: true,
                nvdec_h264: true,
                nvdec_av1: true,
                d3d11_renderer: true,
                ..Default::default()
            });
        for capability in [
            LAN_ENCODE_NVENC_H264_CAPABILITY,
            LAN_ENCODE_NVENC_HEVC_CAPABILITY,
            LAN_DECODE_NVDEC_CAPABILITY,
            LAN_DECODE_NVDEC_AV1_CAPABILITY,
            LAN_MEDIA_HEVC_MAIN_420_8BIT_CAPABILITY,
            LAN_MEDIA_AV1_MAIN_420_8BIT_CAPABILITY,
            LAN_RENDER_D3D11_NATIVE_CAPABILITY,
        ] {
            assert!(
                capabilities.iter().any(|item| item == capability),
                "available {capability}"
            );
        }
        for capability in [
            LAN_DECODE_NVDEC_HEVC_CAPABILITY,
            LAN_ENCODE_NVENC_AV1_CAPABILITY,
            LAN_MEDIA_HEVC_MAIN10_420_10BIT_CAPABILITY,
            LAN_RENDER_D3D11_SHARED_NV12_CAPABILITY,
        ] {
            assert!(
                !capabilities.iter().any(|item| item == capability),
                "unavailable {capability}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_main10_receive_support_does_not_claim_an_encoder() {
        let capabilities =
            windows_lan_media_capabilities_from_probe(WindowsLanMediaCapabilityProbe {
                nvdec_hevc_main10: true,
                ..Default::default()
            });
        assert!(capabilities.contains(&LAN_DECODE_NVDEC_HEVC_MAIN10_CAPABILITY.to_string()));
        assert!(capabilities.contains(&LAN_MEDIA_HEVC_MAIN10_420_10BIT_CAPABILITY.to_string()));
        assert!(!capabilities.contains(&LAN_ENCODE_NVENC_HEVC_MAIN10_CAPABILITY.to_string()));
    }

    #[test]
    fn media_capabilities_follow_input_control_availability() {
        assert!(lan_media_capabilities_with_input_control(true)
            .contains(&LAN_INPUT_CONTROL_CAPABILITY.to_string()));
        assert!(!lan_media_capabilities_with_input_control(false)
            .contains(&LAN_INPUT_CONTROL_CAPABILITY.to_string()));
    }
}
