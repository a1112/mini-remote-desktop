//! C layout shared by native backends and their hosts. See include/mrd_plugin.h.
use std::ffi::c_void;

pub const ABI_V1: u32 = 1;
pub const ENCODE: u32 = 1;
/// Codec creation mode for the authenticated session-agent encoder. Manifests advertise ENCODE.
pub const ENCODE_AGENT_CAPTURE: u32 = 0x1_0001;
pub const AGENT_CAPTURE_MAX_ACCESS_UNIT_BYTES: usize = 128 * 1024;
pub const DECODE: u32 = 2;
pub const RESIDENT: u32 = 4;
pub const CAPTURE: u32 = 8;
pub const INPUT: u32 = 16;
pub const AUDIO: u32 = 32;
pub const HARDWARE_CODEC: u32 = 64;
pub const TRANSPORT: u32 = 128;
pub const BGRA: u32 = 1;
pub const RGBA: u32 = 2;
pub const RGB: u32 = 3;
pub const NV12: u32 = 4;
pub const I420: u32 = 5;
pub const H264: u32 = 6;
pub const OK: i32 = 0;
pub const INVALID: i32 = -1;
pub const FAILED: i32 = -2;
pub const INCOMPATIBLE: i32 = -3;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CodecConfig {
    pub role: u32,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: u32,
}

/// Data is borrowed for one call. row/uv_pitch are bytes per row for planar output.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Packet {
    pub format: u32,
    pub width: u32,
    pub height: u32,
    pub row_pitch: u32,
    pub uv_pitch: u32,
    pub keyframe: u32,
    pub timestamp_us: u64,
    pub data: *const u8,
    pub len: usize,
}

pub type Emit = unsafe extern "C" fn(*mut c_void, *const Packet) -> i32;
pub type Create = unsafe extern "C" fn(*const CodecConfig, *mut *mut c_void) -> i32;
pub type Process =
    unsafe extern "C" fn(*mut c_void, *const Packet, Option<Emit>, *mut c_void) -> i32;
pub type Destroy = unsafe extern "C" fn(*mut c_void);
pub type Query = unsafe extern "C" fn(u32, usize, *mut PluginApi) -> i32;

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct PluginApi {
    pub abi_major: u32,
    pub struct_size: u32,
    pub roles: u32,
    pub create: Option<Create>,
    pub process: Option<Process>,
    pub destroy: Option<Destroy>,
}

/// Lifetime of run is the lifetime of the resident service. Its caller owns process termination.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ResidentApi {
    pub abi_major: u32,
    pub struct_size: u32,
    pub run: Option<unsafe extern "C" fn(*const [u8; 32]) -> i32>,
}
pub type ResidentQuery = unsafe extern "C" fn(u32, usize, *mut ResidentApi) -> i32;

pub type BytesCallback = unsafe extern "C" fn(*mut c_void, *const u8, usize) -> i32;

/// UTF-8 image directory, exact signed envelope and independently supplied Ed25519 key.
/// The receiving library may borrow the buffers only during open.
#[repr(C)]
pub struct PinnedCatalog {
    pub image_dir: *const std::ffi::c_char,
    pub envelope: *const u8,
    pub envelope_len: usize,
    pub public_key: *const [u8; 32],
}
pub type HostOpen = unsafe extern "C" fn(
    *const PinnedCatalog,
    *const u8,
    usize,
    *const [u8; 32],
    *mut *mut c_void,
) -> i32;
pub type HostRequest = unsafe extern "C" fn(
    *const c_void,
    *const u8,
    usize,
    Option<BytesCallback>,
    *mut c_void,
) -> i32;
pub type HostClose = unsafe extern "C" fn(*mut c_void) -> i32;
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct EmbeddedApi {
    pub abi_major: u32,
    pub struct_size: u32,
    pub open: Option<HostOpen>,
    pub request: Option<HostRequest>,
    pub close: Option<HostClose>,
}
pub type EmbeddedQuery = unsafe extern "C" fn(u32, usize, *mut EmbeddedApi) -> i32;

/// Rust function tables are private to the official distribution built together.
pub const CAPABILITY_EPOCH: &[u8; 32] =
    include_bytes!(concat!(env!("OUT_DIR"), "/capability-epoch"));

/// # Safety
/// Each role and catalogue ID must permanently identify exactly one Rust table
/// type within an epoch. The table may contain only immutable, process-valid data.
pub unsafe trait CapabilityTable: Copy + Send + Sync + 'static {
    const ID: &'static str;
    const ROLE: u32;
}

pub type CapabilityQuery = unsafe extern "C" fn(*const [u8; 32], u32, usize, *mut c_void) -> i32;

/// # Safety
/// The caller supplies a readable epoch and writable, aligned table storage.
/// Only a caller from the same build may use the Rust functions in the table.
pub unsafe fn publish_capability<T: CapabilityTable>(
    epoch: *const [u8; 32],
    role: u32,
    table_size: usize,
    out: *mut c_void,
    expected_role: u32,
    table: T,
) -> i32 {
    if epoch.as_ref() != Some(CAPABILITY_EPOCH)
        || role != expected_role
        || role != T::ROLE
        || table_size != std::mem::size_of::<T>()
    {
        return INCOMPATIBLE;
    }
    if out.is_null() || !out.cast::<T>().is_aligned() {
        return INVALID;
    }
    out.cast::<T>().write(table);
    OK
}
