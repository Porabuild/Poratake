use crate::com::retain_process_mta;
use poratake_daemon_common::contract::{EncoderCapability, ScreenRecorderCapabilities};
use std::path::Path;
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, MF_TRANSFORM_FLAGS_Attribute, MF_VERSION, MFMediaType_Video, MFSTARTUP_FULL,
    MFShutdown, MFStartup, MFT_CATEGORY_VIDEO_DECODER, MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG,
    MFT_ENUM_FLAG_ASYNCMFT, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER,
    MFT_ENUM_FLAG_SYNCMFT, MFT_ENUM_HARDWARE_URL_Attribute, MFT_FRIENDLY_NAME_Attribute,
    MFT_REGISTER_TYPE_INFO, MFTEnumEx, MFVideoFormat_AV1, MFVideoFormat_H264, MFVideoFormat_HEVC,
};
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::core::GUID;

const NVENC_AV1_MIN_EXACT_SIZE: (u32, u32) = (1920, 1088);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WindowsVideoCodec {
    Av1,
    Hevc,
    H264,
}

impl WindowsVideoCodec {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Av1 => "av1",
            Self::Hevc => "hevc",
            Self::H264 => "h264",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Av1 => "AV1",
            Self::Hevc => "HEVC",
            Self::H264 => "H.264",
        }
    }

    pub fn subtype(self) -> GUID {
        match self {
            Self::Av1 => MFVideoFormat_AV1,
            Self::Hevc => MFVideoFormat_HEVC,
            Self::H264 => MFVideoFormat_H264,
        }
    }
}

struct ProbeComApartment;

impl ProbeComApartment {
    fn initialize() -> windows::core::Result<Self> {
        retain_process_mta()?;
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok()?;
        Ok(Self)
    }
}

impl Drop for ProbeComApartment {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

struct ProbeMediaFoundation;

impl ProbeMediaFoundation {
    fn initialize() -> windows::core::Result<Self> {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }?;
        Ok(Self)
    }
}

impl Drop for ProbeMediaFoundation {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
        }
    }
}

pub fn probe_capabilities() -> ScreenRecorderCapabilities {
    let encoders = probe_encoders_with_mf();
    ScreenRecorderCapabilities {
        encoders,
        supports_muxed_audio: true,
        supports_output_scaling: true,
        supports_cursor_capture: true,
        supports_fragmented_mp4: false,
        supports_mkv: false,
    }
}

static CACHED_ENCODERS: std::sync::Mutex<Option<Vec<EncoderCapability>>> =
    std::sync::Mutex::new(None);

fn probe_encoders_with_mf() -> Vec<EncoderCapability> {
    if let Ok(guard) = CACHED_ENCODERS.lock()
        && let Some(cached) = guard.as_ref()
    {
        return cached.clone();
    }
    let Ok(apartment) = ProbeComApartment::initialize() else {
        return Vec::new();
    };
    let Ok(media_foundation) = ProbeMediaFoundation::initialize() else {
        drop(apartment);
        return Vec::new();
    };
    let encoders = probe_encoders_in_mf();
    drop(media_foundation);
    drop(apartment);
    encoders
}

pub fn probe_encoders_in_mf() -> Vec<EncoderCapability> {
    if let Ok(guard) = CACHED_ENCODERS.lock()
        && let Some(cached) = guard.as_ref()
    {
        return cached.clone();
    }
    let mut encoders = Vec::new();
    for codec in [
        WindowsVideoCodec::Av1,
        WindowsVideoCodec::Hevc,
        WindowsVideoCodec::H264,
    ] {
        let can_decode_locally = has_local_decoder(codec.subtype());
        if let Some(backend) = probe_hardware_encoder_backend(codec.subtype()) {
            encoders.push(EncoderCapability {
                codec: codec.as_str().to_string(),
                backend: backend.to_string(),
                hardware: true,
                can_decode_locally,
                max_width: None,
                max_height: None,
                max_fps: None,
            });
            continue;
        }
        if codec == WindowsVideoCodec::H264 && has_software_encoder(codec.subtype()) {
            encoders.push(EncoderCapability {
                codec: codec.as_str().to_string(),
                backend: "mf".to_string(),
                hardware: false,
                can_decode_locally,
                max_width: None,
                max_height: None,
                max_fps: None,
            });
        }
    }
    if !encoders.is_empty()
        && let Ok(mut guard) = CACHED_ENCODERS.lock()
    {
        *guard = Some(encoders.clone());
    }
    encoders
}

pub fn has_vendor_encoder(codec: &str) -> bool {
    lists_vendor_encoder(codec, &probe_encoders_in_mf())
}

fn lists_vendor_encoder(codec: &str, capabilities: &[EncoderCapability]) -> bool {
    capabilities
        .iter()
        .any(|cap| cap.codec == codec && cap.hardware && cap.backend != "mf")
}

fn encodes_exact_size(
    codec: WindowsVideoCodec,
    capabilities: &[EncoderCapability],
    (width, height): (u32, u32),
) -> bool {
    let (min_width, min_height) = NVENC_AV1_MIN_EXACT_SIZE;
    codec != WindowsVideoCodec::Av1
        || (width >= min_width && height >= min_height)
        || !capabilities
            .iter()
            .any(|cap| cap.codec == codec.as_str() && cap.backend == "nvenc")
}

pub fn resolve_codec_candidates(
    requested: &str,
    capabilities: &[EncoderCapability],
    size: (u32, u32),
) -> Vec<WindowsVideoCodec> {
    let mut candidates = requested_codec_candidates(requested, capabilities);
    candidates.retain(|&codec| encodes_exact_size(codec, capabilities, size));
    candidates
}

fn requested_codec_candidates(
    requested: &str,
    capabilities: &[EncoderCapability],
) -> Vec<WindowsVideoCodec> {
    match requested {
        "av1" => vec![WindowsVideoCodec::Av1, WindowsVideoCodec::H264],
        "hevc" => vec![WindowsVideoCodec::Hevc, WindowsVideoCodec::H264],
        "h264" => vec![WindowsVideoCodec::H264],
        "auto" => {
            let mut candidates = Vec::with_capacity(3);
            for codec in [WindowsVideoCodec::Av1, WindowsVideoCodec::Hevc] {
                if capabilities.iter().any(|cap| {
                    cap.codec == codec.as_str() && cap.hardware && cap.can_decode_locally
                }) {
                    candidates.push(codec);
                }
            }
            candidates.push(WindowsVideoCodec::H264);
            candidates
        }
        _ => vec![WindowsVideoCodec::H264],
    }
}

pub fn resolve_container(requested: Option<&str>, output_path: &Path) -> String {
    let ext = output_path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("mp4") => "mp4".to_string(),
        Some("mov") => "mov".to_string(),
        _ => match requested {
            Some("mov") => "mov".to_string(),
            _ => "mp4".to_string(),
        },
    }
}

pub fn quality_level_to_mf_quality(quality_level: u32) -> u32 {
    let clamped = quality_level.min(51);
    ((51 - clamped) * 100 / 51).clamp(1, 100)
}

pub fn classify_mf_backend(friendly_name: Option<&str>) -> &'static str {
    let Some(name) = friendly_name else {
        return "mf";
    };
    let lower = name.to_ascii_lowercase();
    if lower.contains("nvidia") || lower.contains("nvenc") {
        return "nvenc";
    }
    if lower.contains("amd") || lower.contains("radeon") || lower.contains("amf") {
        return "amf";
    }
    if lower.contains("intel") || lower.contains("quick sync") || lower.contains("quicksync") {
        return "qsv";
    }
    if lower.contains("qualcomm") {
        return "qualcomm";
    }
    "mf"
}

fn probe_hardware_encoder_backend(subtype: GUID) -> Option<&'static str> {
    let output_type = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: subtype,
    };
    let activations = enumerate_mfts(
        MFT_CATEGORY_VIDEO_ENCODER,
        MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
        None,
        Some(&output_type),
    );
    activations
        .into_iter()
        .find(is_hardware_mft)
        .map(|activation| {
            let name = attribute_string(&activation, &MFT_FRIENDLY_NAME_Attribute);
            classify_mf_backend(name.as_deref())
        })
}

fn has_software_encoder(subtype: GUID) -> bool {
    let output_type = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: subtype,
    };
    !enumerate_mfts(
        MFT_CATEGORY_VIDEO_ENCODER,
        MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
        None,
        Some(&output_type),
    )
    .is_empty()
}

fn has_local_decoder(subtype: GUID) -> bool {
    let input_type = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: subtype,
    };
    !enumerate_mfts(
        MFT_CATEGORY_VIDEO_DECODER,
        MFT_ENUM_FLAG_SYNCMFT
            | MFT_ENUM_FLAG_ASYNCMFT
            | MFT_ENUM_FLAG_HARDWARE
            | MFT_ENUM_FLAG_SORTANDFILTER,
        Some(&input_type),
        None,
    )
    .is_empty()
}

fn enumerate_mfts(
    category: GUID,
    flags: MFT_ENUM_FLAG,
    input_type: Option<&MFT_REGISTER_TYPE_INFO>,
    output_type: Option<&MFT_REGISTER_TYPE_INFO>,
) -> Vec<IMFActivate> {
    let mut raw: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0_u32;
    let input_ptr = input_type.map(std::ptr::from_ref);
    let output_ptr = output_type.map(std::ptr::from_ref);
    let status = unsafe { MFTEnumEx(category, flags, input_ptr, output_ptr, &mut raw, &mut count) };
    if status.is_err() || raw.is_null() || count == 0 {
        if !raw.is_null() {
            unsafe {
                CoTaskMemFree(Some(raw.cast()));
            }
        }
        return Vec::new();
    }
    let entries = unsafe { std::slice::from_raw_parts_mut(raw, count as usize) };
    let mut activations = Vec::with_capacity(count as usize);
    for entry in entries {
        if let Some(activation) = entry.take() {
            activations.push(activation);
        }
    }
    unsafe {
        CoTaskMemFree(Some(raw.cast()));
    }
    activations
}

fn is_hardware_mft(activation: &IMFActivate) -> bool {
    if let Ok(flags) = unsafe { activation.GetUINT32(&MF_TRANSFORM_FLAGS_Attribute) } {
        return (flags & MFT_ENUM_FLAG_HARDWARE.0 as u32) != 0;
    }
    unsafe { activation.GetStringLength(&MFT_ENUM_HARDWARE_URL_Attribute) }.is_ok()
}

fn attribute_string(activation: &IMFActivate, key: &GUID) -> Option<String> {
    let length = unsafe { activation.GetStringLength(key) }.ok()?;
    let mut buffer = vec![0_u16; length as usize + 1];
    unsafe { activation.GetString(key, &mut buffer, None) }.ok()?;
    Some(String::from_utf16_lossy(&buffer[..length as usize]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capability(codec: &str, hardware: bool, can_decode_locally: bool) -> EncoderCapability {
        EncoderCapability {
            codec: codec.to_string(),
            backend: if hardware { "nvenc" } else { "mf" }.to_string(),
            hardware,
            can_decode_locally,
            max_width: None,
            max_height: None,
            max_fps: None,
        }
    }

    #[test]
    fn auto_codec_prefers_locally_decodable_hardware_av1_then_hevc_then_h264() {
        let all_supported = vec![
            capability("av1", true, true),
            capability("hevc", true, true),
            capability("h264", true, true),
        ];
        assert_eq!(
            resolve_codec_candidates("auto", &all_supported, (2560, 1440)),
            vec![
                WindowsVideoCodec::Av1,
                WindowsVideoCodec::Hevc,
                WindowsVideoCodec::H264,
            ]
        );

        let av1_not_decodable = vec![
            capability("av1", true, false),
            capability("hevc", true, true),
            capability("h264", true, true),
        ];
        assert_eq!(
            resolve_codec_candidates("auto", &av1_not_decodable, (2560, 1440)),
            vec![WindowsVideoCodec::Hevc, WindowsVideoCodec::H264]
        );

        let none_decodable_except_h264 = vec![
            capability("av1", true, false),
            capability("hevc", true, false),
            capability("h264", true, true),
        ];
        assert_eq!(
            resolve_codec_candidates("auto", &none_decodable_except_h264, (2560, 1440)),
            vec![WindowsVideoCodec::H264]
        );
    }

    #[test]
    fn auto_codec_ignores_software_av1_and_hevc_encoders() {
        let software_only = vec![
            capability("av1", false, true),
            capability("hevc", false, true),
            capability("h264", false, true),
        ];
        assert_eq!(
            resolve_codec_candidates("auto", &software_only, (2560, 1440)),
            vec![WindowsVideoCodec::H264]
        );
    }

    #[test]
    fn explicit_codec_requests_include_h264_fallback() {
        let capabilities = vec![capability("h264", true, true)];
        assert_eq!(
            resolve_codec_candidates("av1", &capabilities, (2560, 1440)),
            vec![WindowsVideoCodec::Av1, WindowsVideoCodec::H264]
        );
        assert_eq!(
            resolve_codec_candidates("hevc", &capabilities, (2560, 1440)),
            vec![WindowsVideoCodec::Hevc, WindowsVideoCodec::H264]
        );
        assert_eq!(
            resolve_codec_candidates("h264", &capabilities, (2560, 1440)),
            vec![WindowsVideoCodec::H264]
        );
        assert_eq!(
            resolve_codec_candidates("prores", &capabilities, (2560, 1440)),
            vec![WindowsVideoCodec::H264]
        );
    }

    #[test]
    fn only_a_gpu_vendor_encoder_for_the_same_codec_counts_as_refused() {
        let encoder = |codec: &str, backend: &str, hardware| EncoderCapability {
            backend: backend.into(),
            ..capability(codec, hardware, true)
        };

        assert!(lists_vendor_encoder(
            "h264",
            &[encoder("h264", "nvenc", true)]
        ));
        assert!(!lists_vendor_encoder(
            "h264",
            &[encoder("hevc", "nvenc", true)]
        ));
        assert!(!lists_vendor_encoder(
            "h264",
            &[encoder("h264", "mf", true)]
        ));
        assert!(!lists_vendor_encoder(
            "h264",
            &[encoder("h264", "mf", false)]
        ));
    }

    #[test]
    fn classifies_media_foundation_hardware_backends() {
        assert_eq!(
            classify_mf_backend(Some("NVIDIA NVENC HEVC Encoder MFT")),
            "nvenc"
        );
        assert_eq!(classify_mf_backend(Some("AMDh265Encoder")), "amf");
        assert_eq!(
            classify_mf_backend(Some("Intel Quick Sync Video H.264 Encoder MFT")),
            "qsv"
        );
        assert_eq!(
            classify_mf_backend(Some("Qualcomm Hardware Video Encoder")),
            "qualcomm"
        );
        assert_eq!(classify_mf_backend(Some("Generic Hardware MFT")), "mf");
        assert_eq!(classify_mf_backend(None), "mf");
    }

    #[test]
    fn resolves_container_from_extension_before_fallback() {
        assert_eq!(
            resolve_container(None, Path::new("Recording.mp4")),
            "mp4".to_string()
        );
        assert_eq!(
            resolve_container(Some("mov"), Path::new("Recording.mp4")),
            "mp4".to_string()
        );
        assert_eq!(
            resolve_container(None, Path::new("recording.mov")),
            "mov".to_string()
        );
        assert_eq!(
            resolve_container(Some("mov"), Path::new("recording")),
            "mov".to_string()
        );
        assert_eq!(
            resolve_container(Some("mkv"), Path::new("recording")),
            "mp4".to_string()
        );
    }

    #[test]
    fn maps_crf_quality_level_to_media_foundation_quality_scale() {
        assert_eq!(quality_level_to_mf_quality(0), 100);
        assert_eq!(quality_level_to_mf_quality(23), 54);
        assert_eq!(quality_level_to_mf_quality(51), 1);
        assert_eq!(quality_level_to_mf_quality(99), 1);
    }

    #[test]
    fn nvidia_av1_is_skipped_for_sizes_its_stream_header_cannot_describe() {
        use WindowsVideoCodec::{Av1, H264, Hevc};
        let nvidia = [
            capability("av1", true, true),
            capability("hevc", true, true),
            capability("h264", true, true),
        ];
        for size in [(464, 270), (1920, 1080), (1600, 1200), (1080, 1920)] {
            assert_eq!(
                resolve_codec_candidates("auto", &nvidia, size),
                [Hevc, H264]
            );
            assert_eq!(resolve_codec_candidates("av1", &nvidia, size), [H264]);
        }
        assert_eq!(
            resolve_codec_candidates("auto", &nvidia, (1920, 1088)),
            [Av1, Hevc, H264]
        );

        let mut intel = nvidia;
        intel[0].backend = "qsv".to_string();
        assert_eq!(
            resolve_codec_candidates("auto", &intel, (1920, 1080)),
            [Av1, Hevc, H264]
        );
    }
}
