//! VA-API on the app's GPU (ADR 0004, decision 3): FFmpeg's VA-API device, opened on the render
//! node of the shared Vulkan device, what its encoders take per codec and what its decoders
//! decode. The export falls back to it where Vulkan Video can't encode a codec or a size
//! (`crate::encode`), and decoding where Vulkan Video can't decode a codec (`crate::decode`).
//!
//! FFmpeg can't derive a VA-API device from a Vulkan one (VA-API derives only from DRM), so the
//! device is opened on the GPU's render node (`GpuCaps::render_node`, found by
//! `clipra_platform::render_node_path`): the same GPU, never just the first node.
//!
//! What it encodes is asked from libva itself, loaded at run time: the profile and entry point
//! that FFmpeg's VA-API encoders take for 8-bit 4:2:0, and the largest surface of that
//! configuration, compared as FFmpeg compares it (after the codec's alignment, [`alignment`]).
//! What it decodes too: the profiles FFmpeg's VA-API decoders use for 4:2:0 at 8 and 10 bits,
//! with a decode entry point and the render target format of that depth ([`decode_support`]).
//! libva is loaded only once a VA-API device has opened, which takes an FFmpeg built with VA-API,
//! and that FFmpeg links libva already. Nothing of it is linked at build time, so the bindings
//! and the Windows build stay as they are.

use std::ffi::{CString, c_int, c_uint, c_void};
use std::path::{Path, PathBuf};
use std::ptr;

use clipra_gpu::{EncodeExtent, VideoCodecOps, VideoEncodeExtents};

use crate::decode::VaapiDecode;
use crate::encode::VideoCodecKind;
use crate::error::{MediaError, check};
use crate::sys;

/// FFmpeg's VA-API device on the app's GPU, and what its encoders take.
pub struct VaapiDevice {
    pub(crate) buf: *mut sys::AVBufferRef,
    /// The render node it was opened on.
    pub node: PathBuf,
    /// The codecs its encoders take, each with its largest picture: the surfaces' maximum, and
    /// what FFmpeg rounds a picture's size up to before comparing ([`alignment`]).
    pub encode: VideoEncodeExtents,
    /// The codecs its decoders decode, at 8 and at 10 bits ([`decode_support`]).
    pub decode: VaapiDecode,
}

// FFmpeg's device context is reference counted, and FFmpeg locks what it shares of it.
unsafe impl Send for VaapiDevice {}
unsafe impl Sync for VaapiDevice {}

impl VaapiDevice {
    /// Opens VA-API on the render node `node` and asks what it encodes and decodes. `Err` when
    /// there is no VA-API there (no driver for the GPU, or an FFmpeg built without VA-API).
    pub fn open(node: &Path) -> Result<Self, MediaError> {
        let c_node = CString::new(node.to_string_lossy().as_bytes())
            .map_err(|_| MediaError::Unsupported("a path with a NUL byte".into()))?;
        let mut buf = ptr::null_mut();
        // SAFETY: FFmpeg creates and initializes the context, and leaves `buf` null on failure.
        check("open VA-API", unsafe {
            sys::av_hwdevice_ctx_create(
                &mut buf,
                sys::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI,
                c_node.as_ptr(),
                ptr::null_mut(),
                0,
            )
        })?;
        let mut device = Self {
            buf,
            node: node.to_owned(),
            encode: VideoEncodeExtents::default(),
            decode: VaapiDecode::default(),
        };
        match Libva::load() {
            // SAFETY: `buf` is a live VA-API device context.
            Ok(va) => unsafe {
                device.encode = va.encode_extents(buf);
                device.decode = va.decode_support(buf);
            },
            Err(e) => log::info!(
                "VA-API: libva not loaded ({e}), so no VA-API encoder or decoder is used"
            ),
        }
        Ok(device)
    }
}

impl Drop for VaapiDevice {
    fn drop(&mut self) {
        unsafe { sys::av_buffer_unref(&mut self.buf) };
    }
}

/// libva's soname (libva 2.x, ABI 1.x).
const LIBVA: &str = "libva.so.2";

// What the queries need of va/va.h (libva 1.24; the values and sizes were checked against it).
type Display = *mut c_void;
type Status = c_int;
type Profile = c_int;
type Entrypoint = c_int;
type ConfigId = c_uint;

const STATUS_SUCCESS: Status = 0;
const PROFILE_H264_MAIN: Profile = 6;
const PROFILE_H264_HIGH: Profile = 7;
const PROFILE_H264_CONSTRAINED_BASELINE: Profile = 13;
const PROFILE_HEVC_MAIN: Profile = 17;
const PROFILE_HEVC_MAIN10: Profile = 18;
const PROFILE_VP9_PROFILE0: Profile = 19;
const PROFILE_VP9_PROFILE2: Profile = 21;
const PROFILE_AV1_PROFILE0: Profile = 32;
const PROFILE_H264_HIGH10: Profile = 36;
const ENTRYPOINT_VLD: Entrypoint = 1;
const ENTRYPOINT_ENC_SLICE: Entrypoint = 6;
const ENTRYPOINT_ENC_PICTURE: Entrypoint = 7;
const ENTRYPOINT_ENC_SLICE_LP: Entrypoint = 8;
/// `VAConfigAttribRTFormat` and `VAConfigAttribEncHEVCBlockSizes`.
const CONFIG_ATTRIB_RT_FORMAT: c_int = 0;
const CONFIG_ATTRIB_ENC_HEVC_BLOCK_SIZES: c_int = 51;
const ATTRIB_NOT_SUPPORTED: u32 = 0x8000_0000;
const RT_FORMAT_YUV420: u32 = 0x1;
const RT_FORMAT_YUV420_10: u32 = 0x100;
/// `VASurfaceAttribAlignmentSize`.
const SURFACE_ATTRIB_ALIGNMENT_SIZE: c_int = 10;

/// `VAConfigAttrib`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct ConfigAttrib {
    kind: c_int,
    value: u32,
}

/// `VASurfaceAttrib`: its type, flags and a `VAGenericValue`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SurfaceAttrib {
    kind: c_int,
    _flags: u32,
    value: GenericValue,
}

/// `VAGenericValue`: the value's type, then the value in a union as wide as a pointer.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct GenericValue {
    _kind: c_int,
    value: GenericUnion,
}

#[repr(C)]
#[derive(Clone, Copy)]
union GenericUnion {
    i: i32,
    _p: *mut c_void,
}

impl Default for GenericUnion {
    fn default() -> Self {
        Self {
            _p: ptr::null_mut(),
        }
    }
}

// The sizes and offsets of va/va.h on 64-bit targets.
#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(std::mem::size_of::<ConfigAttrib>() == 8);
    assert!(std::mem::size_of::<SurfaceAttrib>() == 24);
    assert!(std::mem::offset_of!(SurfaceAttrib, value) == 8);
    assert!(std::mem::size_of::<GenericValue>() == 16);
    assert!(std::mem::offset_of!(GenericValue, value) == 8);
};

/// `AVVAAPIDeviceContext` (libavutil/hwcontext_vaapi.h, which the bindings leave out).
#[repr(C)]
struct DeviceContext {
    display: Display,
    _driver_quirks: c_uint,
}

/// The few libva functions the queries need, loaded at run time.
struct Libva {
    max_num_profiles: unsafe extern "C" fn(Display) -> c_int,
    query_config_profiles: unsafe extern "C" fn(Display, *mut Profile, *mut c_int) -> Status,
    max_num_entrypoints: unsafe extern "C" fn(Display) -> c_int,
    query_config_entrypoints:
        unsafe extern "C" fn(Display, Profile, *mut Entrypoint, *mut c_int) -> Status,
    get_config_attributes:
        unsafe extern "C" fn(Display, Profile, Entrypoint, *mut ConfigAttrib, c_int) -> Status,
    create_config: unsafe extern "C" fn(
        Display,
        Profile,
        Entrypoint,
        *mut ConfigAttrib,
        c_int,
        *mut ConfigId,
    ) -> Status,
    destroy_config: unsafe extern "C" fn(Display, ConfigId) -> Status,
    query_surface_attributes:
        unsafe extern "C" fn(Display, ConfigId, *mut SurfaceAttrib, *mut c_uint) -> Status,
    /// Keeps the functions loaded.
    _library: libloading::Library,
}

impl Libva {
    fn load() -> Result<Self, libloading::Error> {
        // SAFETY: loading libva runs no code that needs anything of us, and each symbol is
        // declared with its signature in va/va.h.
        unsafe {
            let library = libloading::Library::new(LIBVA)?;
            Ok(Self {
                max_num_profiles: *library.get(b"vaMaxNumProfiles\0")?,
                query_config_profiles: *library.get(b"vaQueryConfigProfiles\0")?,
                max_num_entrypoints: *library.get(b"vaMaxNumEntrypoints\0")?,
                query_config_entrypoints: *library.get(b"vaQueryConfigEntrypoints\0")?,
                get_config_attributes: *library.get(b"vaGetConfigAttributes\0")?,
                create_config: *library.get(b"vaCreateConfig\0")?,
                destroy_config: *library.get(b"vaDestroyConfig\0")?,
                query_surface_attributes: *library.get(b"vaQuerySurfaceAttributes\0")?,
                _library: library,
            })
        }
    }

    /// What the VA-API device `buf` encodes ([`VaapiDevice::encode`]).
    ///
    /// # Safety
    /// `buf` must be a live VA-API device context.
    unsafe fn encode_extents(&self, buf: *mut sys::AVBufferRef) -> VideoEncodeExtents {
        // SAFETY: a VA-API device context's `hwctx` is an `AVVAAPIDeviceContext`.
        let display = unsafe {
            let device = (*buf).data as *mut sys::AVHWDeviceContext;
            (*((*device).hwctx as *mut DeviceContext)).display
        };
        let profiles = self.profiles(display);
        // SAFETY: `buf` is live (the caller's promise) and `display` is its display.
        let each = |codec| match unsafe { self.encode_extent(buf, display, codec, &profiles) } {
            Ok(extent) => {
                log::info!("VA-API encodes {codec:?} up to {extent:?}");
                Some(extent)
            }
            Err(why) => {
                log::info!("VA-API doesn't encode {codec:?}: {why}");
                None
            }
        };
        VideoEncodeExtents {
            h264: each(VideoCodecKind::H264),
            h265: each(VideoCodecKind::Hevc),
            av1: each(VideoCodecKind::Av1),
        }
    }

    /// What the VA-API device `buf` decodes ([`VaapiDevice::decode`]): each profile the driver
    /// decodes (it has the `VLD` entry point for it) with the render target formats of that
    /// configuration, read by [`decode_support`].
    ///
    /// # Safety
    /// `buf` must be a live VA-API device context.
    unsafe fn decode_support(&self, buf: *mut sys::AVBufferRef) -> VaapiDecode {
        // SAFETY: as in `encode_extents`.
        let display = unsafe {
            let device = (*buf).data as *mut sys::AVHWDeviceContext;
            (*((*device).hwctx as *mut DeviceContext)).display
        };
        let decoders: Vec<(Profile, u32)> = self
            .profiles(display)
            .into_iter()
            .filter(|&p| self.entrypoints(display, p).contains(&ENTRYPOINT_VLD))
            .filter_map(|p| {
                let formats =
                    self.config_attribute(display, p, ENTRYPOINT_VLD, CONFIG_ATTRIB_RT_FORMAT)?;
                Some((p, formats))
            })
            .collect();
        let decode = decode_support(&decoders);
        log::info!(
            "VA-API decodes {:?} at 8 bits, {:?} at 10 bits",
            decode.eight_bit.names(),
            decode.ten_bit.names()
        );
        decode
    }

    /// The largest picture `codec`'s FFmpeg encoder takes on `display`, or why it doesn't open
    /// there. It goes as `ff_vaapi_encode_init` goes (libavcodec/vaapi_encode.c): the profile
    /// and entry point, the render target format, HEVC's block sizes, a configuration's surface
    /// alignment, then its surface constraints through FFmpeg (`ff_hw_base_get_recon_format`).
    ///
    /// # Safety
    /// `buf` must be a live VA-API device context and `display` its display.
    unsafe fn encode_extent(
        &self,
        buf: *mut sys::AVBufferRef,
        display: Display,
        codec: VideoCodecKind,
        profiles: &[Profile],
    ) -> Result<EncodeExtent, String> {
        let profile = pick_profile(codec, profiles).ok_or("no profile for 8-bit 4:2:0")?;
        let entrypoint = pick_entrypoint(&self.entrypoints(display, profile))
            .ok_or_else(|| format!("no encode entry point for profile {profile}"))?;
        let rt_format = self
            .config_attribute(display, profile, entrypoint, CONFIG_ATTRIB_RT_FORMAT)
            .ok_or("the render target formats can't be read")?;
        if rt_format != ATTRIB_NOT_SUPPORTED && rt_format & RT_FORMAT_YUV420 == 0 {
            return Err(format!(
                "render target formats {rt_format:#x} without 4:2:0"
            ));
        }
        let block_sizes = match codec {
            VideoCodecKind::Hevc => self
                .config_attribute(
                    display,
                    profile,
                    entrypoint,
                    CONFIG_ATTRIB_ENC_HEVC_BLOCK_SIZES,
                )
                .ok_or("the block sizes can't be read")
                .map(|v| (v != ATTRIB_NOT_SUPPORTED).then_some(v))?,
            _ => None,
        };
        let config = self.create_config(display, profile, entrypoint)?;
        let surface_alignment = self.surface_alignment(display, config);
        // SAFETY: `config` is a configuration of this device.
        let max = unsafe { max_surface(buf, config) };
        // SAFETY: `config` was created above and nothing else uses it.
        unsafe { (self.destroy_config)(display, config) };
        let (max_width, max_height) = max.ok_or("no surface constraints")?;
        let (granularity_width, granularity_height) =
            alignment(codec, block_sizes, surface_alignment?);
        Ok(EncodeExtent {
            max_width,
            max_height,
            granularity_width,
            granularity_height,
        })
    }

    /// The profiles the driver has, for decoding or encoding.
    fn profiles(&self, display: Display) -> Vec<Profile> {
        // SAFETY: a valid display, and a list as long as libva says it may fill.
        unsafe {
            let mut count = (self.max_num_profiles)(display).max(0);
            let mut list = vec![0; count as usize];
            if (self.query_config_profiles)(display, list.as_mut_ptr(), &mut count)
                != STATUS_SUCCESS
            {
                return Vec::new();
            }
            list.truncate(count.max(0) as usize);
            list
        }
    }

    /// The entry points the driver has for `profile`.
    fn entrypoints(&self, display: Display, profile: Profile) -> Vec<Entrypoint> {
        // SAFETY: as in `profiles`.
        unsafe {
            let mut count = (self.max_num_entrypoints)(display).max(0);
            let mut list = vec![0; count as usize];
            if (self.query_config_entrypoints)(display, profile, list.as_mut_ptr(), &mut count)
                != STATUS_SUCCESS
            {
                return Vec::new();
            }
            list.truncate(count.max(0) as usize);
            list
        }
    }

    /// One configuration attribute's value (`ATTRIB_NOT_SUPPORTED` when the driver has none);
    /// `None` when the query fails.
    fn config_attribute(
        &self,
        display: Display,
        profile: Profile,
        entrypoint: Entrypoint,
        kind: c_int,
    ) -> Option<u32> {
        let mut attrib = ConfigAttrib { kind, value: 0 };
        // SAFETY: a valid display and one attribute to fill.
        let status =
            unsafe { (self.get_config_attributes)(display, profile, entrypoint, &mut attrib, 1) };
        (status == STATUS_SUCCESS).then_some(attrib.value)
    }

    /// A configuration without attributes, as FFmpeg creates one to read the surfaces'
    /// alignment.
    fn create_config(
        &self,
        display: Display,
        profile: Profile,
        entrypoint: Entrypoint,
    ) -> Result<ConfigId, String> {
        let mut config = 0;
        // SAFETY: a valid display, no attributes.
        let status = unsafe {
            (self.create_config)(
                display,
                profile,
                entrypoint,
                ptr::null_mut(),
                0,
                &mut config,
            )
        };
        if status == STATUS_SUCCESS {
            Ok(config)
        } else {
            Err(format!("no configuration (status {status})"))
        }
    }

    /// The surfaces' `VASurfaceAttribAlignmentSize` in `config`, when the driver gives one;
    /// `Err` when the surface attributes can't be read, which FFmpeg's encoders refuse.
    fn surface_alignment(&self, display: Display, config: ConfigId) -> Result<Option<u32>, String> {
        let mut count: c_uint = 0;
        // SAFETY: a valid display and configuration; the second call gets a list as long as
        // the first said.
        unsafe {
            if (self.query_surface_attributes)(display, config, ptr::null_mut(), &mut count)
                != STATUS_SUCCESS
            {
                return Err("the surface attributes can't be read".into());
            }
            let mut list = vec![SurfaceAttrib::default(); count as usize];
            if (self.query_surface_attributes)(display, config, list.as_mut_ptr(), &mut count)
                != STATUS_SUCCESS
            {
                return Err("the surface attributes can't be read".into());
            }
            list.truncate(count as usize);
            Ok(list
                .iter()
                .find(|a| a.kind == SURFACE_ATTRIB_ALIGNMENT_SIZE)
                .map(|a| a.value.value.i as u32))
        }
    }
}

/// The largest surface of configuration `config`, read as FFmpeg's encoders read it
/// (`av_hwdevice_get_hwframe_constraints` with the configuration; `INT_MAX` when the driver
/// gives no maximum).
///
/// # Safety
/// `buf` must be a live VA-API device context and `config` one of its configurations.
unsafe fn max_surface(buf: *mut sys::AVBufferRef, config: ConfigId) -> Option<(u32, u32)> {
    unsafe {
        let hwconfig = sys::av_hwdevice_hwconfig_alloc(buf);
        if hwconfig.is_null() {
            return None;
        }
        // `AVVAAPIHWConfig` holds the configuration's id only.
        *(hwconfig as *mut ConfigId) = config;
        let mut constraints = sys::av_hwdevice_get_hwframe_constraints(buf, hwconfig);
        sys::av_free(hwconfig);
        if constraints.is_null() {
            return None;
        }
        let (width, height) = ((*constraints).max_width, (*constraints).max_height);
        sys::av_hwframe_constraints_free(&mut constraints);
        Some((u32::try_from(width).ok()?, u32::try_from(height).ok()?))
    }
}

/// The VA-API profiles of `codec` that FFmpeg's encoder takes for 8-bit 4:2:0, in its order
/// (`vaapi_encode_h264_profiles` and the like in libavcodec/vaapi_encode_*.c).
fn profiles_of(codec: VideoCodecKind) -> &'static [Profile] {
    match codec {
        VideoCodecKind::H264 => &[
            PROFILE_H264_HIGH,
            PROFILE_H264_MAIN,
            PROFILE_H264_CONSTRAINED_BASELINE,
        ],
        VideoCodecKind::Hevc => &[PROFILE_HEVC_MAIN],
        VideoCodecKind::Av1 => &[PROFILE_AV1_PROFILE0],
    }
}

/// The profile FFmpeg's encoder takes: the first of its list that the driver has at all, for
/// decoding or encoding (`vaapi_encode_profile_entrypoint`). An encode entry point is then
/// looked for in that profile only, as FFmpeg does.
fn pick_profile(codec: VideoCodecKind, driver: &[Profile]) -> Option<Profile> {
    profiles_of(codec)
        .iter()
        .copied()
        .find(|p| driver.contains(p))
}

/// The entry point FFmpeg's encoder takes: the driver's first that encodes slices, pictures or
/// low-power slices (`vaapi_encode_entrypoints_normal`).
fn pick_entrypoint(driver: &[Entrypoint]) -> Option<Entrypoint> {
    driver.iter().copied().find(|e| {
        [
            ENTRYPOINT_ENC_SLICE,
            ENTRYPOINT_ENC_PICTURE,
            ENTRYPOINT_ENC_SLICE_LP,
        ]
        .contains(e)
    })
}

/// The VA-API profiles FFmpeg's decoders use for 4:2:0 pictures of the codec with decode
/// operation `op` ([`VideoCodecOps`]), at 10 bits when `ten_bit` (`vaapi_profile_map` in
/// libavcodec/vaapi_decode.c): H.264 High (High 10), HEVC Main (Main 10), VP9 Profile 0
/// (Profile 2), AV1 Profile 0 at both depths. H.264's Main and Constrained Baseline are left out:
/// a driver that decodes H.264 has High, which phones and cameras record.
fn decode_profiles(op: u32, ten_bit: bool) -> &'static [Profile] {
    match (op, ten_bit) {
        (VideoCodecOps::DECODE_H264, false) => &[PROFILE_H264_HIGH],
        (VideoCodecOps::DECODE_H264, true) => &[PROFILE_H264_HIGH10],
        (VideoCodecOps::DECODE_H265, false) => &[PROFILE_HEVC_MAIN],
        (VideoCodecOps::DECODE_H265, true) => &[PROFILE_HEVC_MAIN10],
        (VideoCodecOps::DECODE_VP9, false) => &[PROFILE_VP9_PROFILE0],
        (VideoCodecOps::DECODE_VP9, true) => &[PROFILE_VP9_PROFILE2],
        (VideoCodecOps::DECODE_AV1, _) => &[PROFILE_AV1_PROFILE0],
        _ => &[],
    }
}

/// The codecs a driver decodes, from its decoding profiles, each with the render target formats
/// of its `VLD` configuration (`VAConfigAttribRTFormat`; `ATTRIB_NOT_SUPPORTED` when it gives
/// none, which counts as any): a codec decodes at a depth when one of [`decode_profiles`] is
/// there with that depth's 4:2:0 format.
fn decode_support(decoders: &[(Profile, u32)]) -> VaapiDecode {
    let decodes = |op: u32, ten_bit: bool| {
        let format = if ten_bit {
            RT_FORMAT_YUV420_10
        } else {
            RT_FORMAT_YUV420
        };
        decode_profiles(op, ten_bit).iter().any(|wanted| {
            decoders.iter().any(|&(profile, formats)| {
                profile == *wanted && (formats == ATTRIB_NOT_SUPPORTED || formats & format != 0)
            })
        })
    };
    let ops = |ten_bit: bool| {
        VideoCodecOps(
            [
                VideoCodecOps::DECODE_H264,
                VideoCodecOps::DECODE_H265,
                VideoCodecOps::DECODE_AV1,
                VideoCodecOps::DECODE_VP9,
            ]
            .into_iter()
            .filter(|&op| decodes(op, ten_bit))
            .fold(0, |all, op| all | op),
        )
    };
    VaapiDecode {
        eight_bit: ops(false),
        ten_bit: ops(true),
    }
}

/// What FFmpeg's encoder of `codec` rounds a picture's width and height up to before it compares
/// them with the surfaces' maximum (its `surface_width` and `surface_height`): 16 for H.264
/// (vaapi_encode_h264.c); a 64-pixel superblock for AV1 (vaapi_encode_av1.c, which never sets
/// `use_128x128_superblock`); for HEVC the larger of the smallest coding block, from the driver's
/// `block_sizes` (`VAConfigAttribValEncHEVCBlockSizes`, 16 without), and the surfaces'
/// `surface_alignment` (`VASurfaceAttribAlignmentStruct`, as log2 values) (vaapi_encode_h265.c).
fn alignment(
    codec: VideoCodecKind,
    block_sizes: Option<u32>,
    surface_alignment: Option<u32>,
) -> (u32, u32) {
    match codec {
        VideoCodecKind::H264 => (16, 16),
        VideoCodecKind::Av1 => (64, 64),
        VideoCodecKind::Hevc => {
            // `log2_min_luma_coding_block_size_minus3`, bits 4 and 5.
            let min_cb = block_sizes.map_or(16, |v| 1 << (((v >> 4) & 3) + 3));
            let (width, height) =
                surface_alignment.map_or((0, 0), |v| (1 << (v & 0xf), 1 << ((v >> 4) & 0xf)));
            (min_cb.max(width), min_cb.max(height))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extent(codec: VideoCodecKind, max: (u32, u32), block_sizes: Option<u32>) -> EncodeExtent {
        let (granularity_width, granularity_height) = alignment(codec, block_sizes, None);
        EncodeExtent {
            max_width: max.0,
            max_height: max.1,
            granularity_width,
            granularity_height,
        }
    }

    /// #22: a size is compared with the surfaces' maximum after FFmpeg's alignment, per codec.
    #[test]
    fn vaapi_sizes_are_aligned_as_ffmpeg_aligns_them() {
        // AV1 codes 64-pixel superblocks: 2160 lines are 2176, so a limit of 2160 refuses
        // them, and 4096 x 2176 takes them.
        let av1 = extent(VideoCodecKind::Av1, (4096, 2160), None);
        assert!(!av1.takes(3840, 2160));
        assert!(av1.takes(3840, 2112));
        assert!(extent(VideoCodecKind::Av1, (4096, 2176), None).takes(3840, 2160));
        // H.264 in 16 x 16 macroblocks: 1080 lines are 1088.
        let h264 = extent(VideoCodecKind::H264, (1920, 1080), None);
        assert!(!h264.takes(1920, 1080));
        assert!(h264.takes(1920, 1072));
        assert!(extent(VideoCodecKind::H264, (1920, 1088), None).takes(1920, 1080));
        // HEVC without the driver's block sizes: 16, so 1080 is 1088 as for H.264.
        assert_eq!(alignment(VideoCodecKind::Hevc, None, None), (16, 16));
        assert!(!extent(VideoCodecKind::Hevc, (1920, 1080), None).takes(1920, 1080));
        // With them: the smallest coding block (8 x 8 here, `minus3` 0) leaves 1080 as it is.
        let blocks_8 = 0x00;
        assert_eq!(
            alignment(VideoCodecKind::Hevc, Some(blocks_8), None),
            (8, 8)
        );
        assert!(extent(VideoCodecKind::Hevc, (1920, 1080), Some(blocks_8)).takes(1920, 1080));
        // 16 x 16 (`minus3` 1, bits 4 and 5), and 32 x 32.
        assert_eq!(alignment(VideoCodecKind::Hevc, Some(0x10), None), (16, 16));
        assert_eq!(alignment(VideoCodecKind::Hevc, Some(0x20), None), (32, 32));
        // The surfaces' alignment counts where it is larger: 64 wide, 16 high (log2 6 and 4).
        assert_eq!(
            alignment(VideoCodecKind::Hevc, Some(blocks_8), Some(0x46)),
            (64, 16)
        );
        assert_eq!(alignment(VideoCodecKind::Hevc, None, Some(0x33)), (16, 16));
        // H.264 and AV1 ignore both.
        assert_eq!(
            alignment(VideoCodecKind::H264, Some(0x20), Some(0x66)),
            (16, 16)
        );
        assert_eq!(
            alignment(VideoCodecKind::Av1, Some(0x20), Some(0x77)),
            (64, 64)
        );
    }

    /// FFmpeg takes the first profile of its list the driver has at all, and in it the driver's
    /// first encode entry point.
    #[test]
    fn the_profile_and_entry_point_are_ffmpeg_s() {
        // H.264: High before Main before Constrained Baseline, whatever the driver's order.
        assert_eq!(
            pick_profile(VideoCodecKind::H264, &[13, 6, 7]),
            Some(PROFILE_H264_HIGH)
        );
        assert_eq!(
            pick_profile(VideoCodecKind::H264, &[13, 6]),
            Some(PROFILE_H264_MAIN)
        );
        assert_eq!(
            pick_profile(VideoCodecKind::H264, &[13]),
            Some(PROFILE_H264_CONSTRAINED_BASELINE)
        );
        // Baseline (5) and HEVC Main 10 (18) are not 8-bit 4:2:0 profiles FFmpeg takes here.
        assert_eq!(pick_profile(VideoCodecKind::H264, &[5]), None);
        assert_eq!(pick_profile(VideoCodecKind::Hevc, &[18]), None);
        assert_eq!(
            pick_profile(VideoCodecKind::Hevc, &[18, 17]),
            Some(PROFILE_HEVC_MAIN)
        );
        assert_eq!(
            pick_profile(VideoCodecKind::Av1, &[32, 33]),
            Some(PROFILE_AV1_PROFILE0)
        );
        // Decoding only (VLD, 1) is no encoder; low power alone is one.
        assert_eq!(pick_entrypoint(&[1]), None);
        assert_eq!(pick_entrypoint(&[1, 8]), Some(ENTRYPOINT_ENC_SLICE_LP));
        assert_eq!(pick_entrypoint(&[8, 6]), Some(ENTRYPOINT_ENC_SLICE_LP));
        assert_eq!(pick_entrypoint(&[1, 6, 8]), Some(ENTRYPOINT_ENC_SLICE));
        assert_eq!(pick_entrypoint(&[]), None);
    }

    /// #33: a codec decodes at a depth when the driver has FFmpeg's profile for it with that
    /// depth's 4:2:0 render target format.
    #[test]
    fn decoding_is_read_from_the_driver_s_profiles() {
        let (h264, hevc, av1, vp9) = (
            VideoCodecOps::DECODE_H264,
            VideoCodecOps::DECODE_H265,
            VideoCodecOps::DECODE_AV1,
            VideoCodecOps::DECODE_VP9,
        );
        // A driver like Mesa's on a recent AMD GPU: H.264 High, HEVC Main and Main 10, VP9
        // Profile 0 and 2, AV1 Profile 0 at both depths.
        let mesa = [
            (PROFILE_H264_CONSTRAINED_BASELINE, RT_FORMAT_YUV420),
            (PROFILE_H264_MAIN, RT_FORMAT_YUV420),
            (PROFILE_H264_HIGH, RT_FORMAT_YUV420),
            (PROFILE_HEVC_MAIN, RT_FORMAT_YUV420),
            (PROFILE_HEVC_MAIN10, RT_FORMAT_YUV420_10),
            (PROFILE_VP9_PROFILE0, RT_FORMAT_YUV420),
            (PROFILE_VP9_PROFILE2, RT_FORMAT_YUV420_10),
            (PROFILE_AV1_PROFILE0, RT_FORMAT_YUV420 | RT_FORMAT_YUV420_10),
        ];
        let all = decode_support(&mesa);
        assert_eq!(all.eight_bit, VideoCodecOps(h264 | hevc | av1 | vp9));
        assert_eq!(all.ten_bit, VideoCodecOps(hevc | av1 | vp9));
        assert!(all.decodes(hevc, true));
        assert!(!all.decodes(h264, true), "no High 10");
        // AV1 Profile 0 at 8 bits only, and HEVC Main 10 without the 10-bit format.
        let older = [
            (PROFILE_AV1_PROFILE0, RT_FORMAT_YUV420),
            (PROFILE_HEVC_MAIN10, RT_FORMAT_YUV420),
        ];
        let older = decode_support(&older);
        assert_eq!(older.eight_bit, VideoCodecOps(av1));
        assert_eq!(older.ten_bit, VideoCodecOps(0));
        // H.264 High 10, and a driver that gives no formats (counted as any).
        let high10 = decode_support(&[(PROFILE_H264_HIGH10, ATTRIB_NOT_SUPPORTED)]);
        assert_eq!(high10.ten_bit, VideoCodecOps(h264));
        assert_eq!(high10.eight_bit, VideoCodecOps(0));
        // Main and Constrained Baseline alone, and nothing at all.
        let main = [
            (PROFILE_H264_MAIN, RT_FORMAT_YUV420),
            (PROFILE_H264_CONSTRAINED_BASELINE, RT_FORMAT_YUV420),
        ];
        assert_eq!(decode_support(&main), VaapiDecode::default());
        assert_eq!(decode_support(&[]), VaapiDecode::default());
    }

    /// The machine's own VA-API, whatever it has: opening the render node of a device that
    /// lists one returns, and what it encodes is printed.
    #[test]
    fn opens_vaapi_on_the_gpu_s_render_node() {
        let allow = clipra_gpu::SharedDevice::software_allowed_by_env();
        let Ok(gpu) = clipra_gpu::SharedDevice::create(allow) else {
            return eprintln!("no GPU to test on");
        };
        let Some((major, minor)) = gpu.caps.render_node else {
            return eprintln!("no render node (no VK_EXT_physical_device_drm)");
        };
        let Some(node) = clipra_platform::render_node_path(major, minor) else {
            return eprintln!("no device file for {major}:{minor}");
        };
        match VaapiDevice::open(&node) {
            Ok(va) => println!(
                "VA-API on {}: encodes {:?}, decodes {:?}",
                va.node.display(),
                va.encode,
                va.decode
            ),
            Err(e) => eprintln!("no VA-API on {}: {e}", node.display()),
        }
    }
}
