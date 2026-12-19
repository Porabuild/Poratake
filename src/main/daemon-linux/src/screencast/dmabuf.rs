use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::os::fd::RawFd;
use std::ptr::{null, null_mut};
use std::sync::Mutex;

use pipewire::spa::param::video::VideoFormat;

use super::pixels::{PixelFormat, PlaneLayout, pack_rgba};

const fn fourcc_code(a: u8, b: u8, c: u8, d: u8) -> u32 {
    (a as u32) | ((b as u32) << 8) | ((c as u32) << 16) | ((d as u32) << 24)
}

pub const DRM_FORMAT_BGRX8888: u32 = fourcc_code(b'B', b'X', b'2', b'4');
pub const DRM_FORMAT_BGRA8888: u32 = fourcc_code(b'B', b'A', b'2', b'4');
pub const DRM_FORMAT_RGBX8888: u32 = fourcc_code(b'R', b'X', b'2', b'4');
pub const DRM_FORMAT_RGBA8888: u32 = fourcc_code(b'R', b'A', b'2', b'4');
pub const DRM_FORMAT_XRGB8888: u32 = fourcc_code(b'X', b'R', b'2', b'4');
pub const DRM_FORMAT_ARGB8888: u32 = fourcc_code(b'A', b'R', b'2', b'4');
pub const DRM_FORMAT_XBGR8888: u32 = fourcc_code(b'X', b'B', b'2', b'4');
pub const DRM_FORMAT_ABGR8888: u32 = fourcc_code(b'A', b'B', b'2', b'4');

pub const SUPPORTED_DRM_FOURCCS: [u32; 8] = [
    DRM_FORMAT_BGRX8888,
    DRM_FORMAT_BGRA8888,
    DRM_FORMAT_RGBX8888,
    DRM_FORMAT_RGBA8888,
    DRM_FORMAT_XRGB8888,
    DRM_FORMAT_ARGB8888,
    DRM_FORMAT_XBGR8888,
    DRM_FORMAT_ABGR8888,
];

pub const DRM_FORMAT_MOD_LINEAR: u64 = 0;
pub const DRM_FORMAT_MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;

const BYTES_PER_PIXEL: usize = 4;
const MAX_DMABUF_PLANES: usize = 4;

const DMA_BUF_IOCTL_SYNC: libc::Ioctl = 0x4008_6200 as libc::Ioctl;
const DMA_BUF_SYNC_READ: u64 = 1 << 0;
const DMA_BUF_SYNC_START: u64 = 0 << 2;
const DMA_BUF_SYNC_END: u64 = 1 << 2;

const EGL_LIB_NAME: &CStr = c"libEGL.so.1";
const GLES_LIB_NAME: &CStr = c"libGLESv2.so.2";

type EglInt = i32;
type EglEnum = c_uint;
type EglBoolean = c_uint;
type EglDisplay = *mut c_void;
type EglContext = *mut c_void;
type EglSurface = *mut c_void;
type EglConfig = *mut c_void;
type EglImage = *mut c_void;
type EglClientBuffer = *mut c_void;
type EglNativeDisplayType = *mut c_void;

type GlEnum = c_uint;
type GlInt = c_int;
type GlUint = c_uint;
type GlSizei = c_int;

const EGL_TRUE: EglBoolean = 1;
const EGL_NONE: EglInt = 0x3038;
const EGL_SURFACE_TYPE: EglInt = 0x3033;
const EGL_PBUFFER_BIT: EglInt = 0x0001;
const EGL_RENDERABLE_TYPE: EglInt = 0x3040;
const EGL_OPENGL_ES2_BIT: EglInt = 0x0004;
const EGL_OPENGL_ES_API: EglEnum = 0x30A0;
const EGL_CONTEXT_CLIENT_VERSION: EglInt = 0x3098;
const EGL_EXTENSIONS: EglInt = 0x3055;
const EGL_HEIGHT: EglInt = 0x3056;
const EGL_WIDTH: EglInt = 0x3057;
const EGL_PLATFORM_SURFACELESS_MESA: EglEnum = 0x31DD;
const EGL_LINUX_DMA_BUF_EXT: EglEnum = 0x3270;
const EGL_LINUX_DRM_FOURCC_EXT: EglInt = 0x3271;

const PLANE_ATTRS: [(EglInt, EglInt, EglInt, EglInt, EglInt); MAX_DMABUF_PLANES] = [
    (0x3272, 0x3273, 0x3274, 0x3443, 0x3444),
    (0x3275, 0x3276, 0x3277, 0x3445, 0x3446),
    (0x3278, 0x3279, 0x327A, 0x3447, 0x3448),
    (0x3440, 0x3441, 0x3442, 0x3449, 0x344A),
];

const GL_NO_ERROR: GlEnum = 0;
const GL_TEXTURE_2D: GlEnum = 0x0DE1;
const GL_PACK_ALIGNMENT: GlEnum = 0x0D05;
const GL_UNSIGNED_BYTE: GlEnum = 0x1401;
const GL_RGBA: GlEnum = 0x1908;
const GL_NEAREST: GlInt = 0x2600;
const GL_TEXTURE_MAG_FILTER: GlEnum = 0x2800;
const GL_TEXTURE_MIN_FILTER: GlEnum = 0x2801;
const GL_TEXTURE_WRAP_S: GlEnum = 0x2802;
const GL_TEXTURE_WRAP_T: GlEnum = 0x2803;
const GL_CLAMP_TO_EDGE: GlInt = 0x812F;
const GL_FRAMEBUFFER: GlEnum = 0x8D40;
const GL_COLOR_ATTACHMENT0: GlEnum = 0x8CE0;
const GL_FRAMEBUFFER_COMPLETE: GlEnum = 0x8CD5;

type EglGetDisplayFn = unsafe extern "C" fn(EglNativeDisplayType) -> EglDisplay;
type EglGetPlatformDisplayExtFn =
    unsafe extern "C" fn(EglEnum, *mut c_void, *const EglInt) -> EglDisplay;
type EglInitializeFn = unsafe extern "C" fn(EglDisplay, *mut EglInt, *mut EglInt) -> EglBoolean;
type EglTerminateFn = unsafe extern "C" fn(EglDisplay) -> EglBoolean;
type EglBindApiFn = unsafe extern "C" fn(EglEnum) -> EglBoolean;
type EglChooseConfigFn = unsafe extern "C" fn(
    EglDisplay,
    *const EglInt,
    *mut EglConfig,
    EglInt,
    *mut EglInt,
) -> EglBoolean;
type EglCreateContextFn =
    unsafe extern "C" fn(EglDisplay, EglConfig, EglContext, *const EglInt) -> EglContext;
type EglDestroyContextFn = unsafe extern "C" fn(EglDisplay, EglContext) -> EglBoolean;
type EglCreatePbufferSurfaceFn =
    unsafe extern "C" fn(EglDisplay, EglConfig, *const EglInt) -> EglSurface;
type EglDestroySurfaceFn = unsafe extern "C" fn(EglDisplay, EglSurface) -> EglBoolean;
type EglMakeCurrentFn =
    unsafe extern "C" fn(EglDisplay, EglSurface, EglSurface, EglContext) -> EglBoolean;
type EglQueryStringFn = unsafe extern "C" fn(EglDisplay, EglInt) -> *const c_char;
type EglGetProcAddressFn = unsafe extern "C" fn(*const c_char) -> *mut c_void;
type EglCreateImageKhrFn = unsafe extern "C" fn(
    EglDisplay,
    EglContext,
    EglEnum,
    EglClientBuffer,
    *const EglInt,
) -> EglImage;
type EglDestroyImageKhrFn = unsafe extern "C" fn(EglDisplay, EglImage) -> EglBoolean;
type EglQueryDmaBufModifiersExtFn = unsafe extern "C" fn(
    EglDisplay,
    EglInt,
    EglInt,
    *mut u64,
    *mut EglBoolean,
    *mut EglInt,
) -> EglBoolean;

type GlGenTexturesFn = unsafe extern "C" fn(GlSizei, *mut GlUint);
type GlDeleteTexturesFn = unsafe extern "C" fn(GlSizei, *const GlUint);
type GlBindTextureFn = unsafe extern "C" fn(GlEnum, GlUint);
type GlTexParameteriFn = unsafe extern "C" fn(GlEnum, GlEnum, GlInt);
type GlGenFramebuffersFn = unsafe extern "C" fn(GlSizei, *mut GlUint);
type GlDeleteFramebuffersFn = unsafe extern "C" fn(GlSizei, *const GlUint);
type GlBindFramebufferFn = unsafe extern "C" fn(GlEnum, GlUint);
type GlFramebufferTexture2dFn = unsafe extern "C" fn(GlEnum, GlEnum, GlEnum, GlUint, GlInt);
type GlCheckFramebufferStatusFn = unsafe extern "C" fn(GlEnum) -> GlEnum;
type GlPixelStoreiFn = unsafe extern "C" fn(GlEnum, GlInt);
type GlReadPixelsFn =
    unsafe extern "C" fn(GlInt, GlInt, GlSizei, GlSizei, GlEnum, GlEnum, *mut c_void);
type GlGetErrorFn = unsafe extern "C" fn() -> GlEnum;
type GlEglImageTargetTexture2dOesFn = unsafe extern "C" fn(GlEnum, EglImage);

#[repr(C)]
struct DmaBufSync {
    flags: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DmaBufPlane {
    pub fd: RawFd,
    pub stride: u32,
    pub offset: u32,
}

pub fn drm_fourcc_from_video_format(format: VideoFormat) -> Option<u32> {
    match format {
        VideoFormat::BGRx => Some(DRM_FORMAT_XRGB8888),
        VideoFormat::BGRA => Some(DRM_FORMAT_ARGB8888),
        VideoFormat::RGBx => Some(DRM_FORMAT_XBGR8888),
        VideoFormat::RGBA => Some(DRM_FORMAT_ABGR8888),
        VideoFormat::xRGB => Some(DRM_FORMAT_BGRX8888),
        VideoFormat::ARGB => Some(DRM_FORMAT_BGRA8888),
        VideoFormat::xBGR => Some(DRM_FORMAT_RGBX8888),
        VideoFormat::ABGR => Some(DRM_FORMAT_RGBA8888),
        _ => None,
    }
}

pub fn drm_fourcc_to_pixel_format(drm_fourcc: u32) -> Option<PixelFormat> {
    match drm_fourcc {
        DRM_FORMAT_XRGB8888 => Some(PixelFormat::Bgrx),
        DRM_FORMAT_ARGB8888 => Some(PixelFormat::Bgra),
        DRM_FORMAT_XBGR8888 => Some(PixelFormat::Rgbx),
        DRM_FORMAT_ABGR8888 => Some(PixelFormat::Rgba),
        _ => None,
    }
}

fn is_supported_fourcc(drm_fourcc: u32) -> bool {
    SUPPORTED_DRM_FOURCCS.contains(&drm_fourcc)
}

fn is_opaque_fourcc(drm_fourcc: u32) -> bool {
    matches!(
        drm_fourcc,
        DRM_FORMAT_XRGB8888 | DRM_FORMAT_XBGR8888 | DRM_FORMAT_RGBX8888 | DRM_FORMAT_BGRX8888
    )
}

static ACTIVE_DISPLAYS: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

fn acquire_display(egl: &EglProcs, display: EglDisplay) -> bool {
    if display.is_null() {
        return false;
    }
    let mut displays = ACTIVE_DISPLAYS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut major: EglInt = 0;
    let mut minor: EglInt = 0;
    if unsafe { (egl.initialize)(display, &mut major, &mut minor) } != EGL_TRUE {
        return false;
    }
    let key = display as usize;
    if let Some((_, count)) = displays.iter_mut().find(|(entry, _)| *entry == key) {
        *count += 1;
    } else {
        displays.push((key, 1));
    }
    true
}

fn release_display(egl: &EglProcs, display: EglDisplay) {
    if display.is_null() {
        return;
    }
    let mut displays = ACTIVE_DISPLAYS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let key = display as usize;
    let Some(index) = displays.iter().position(|(entry, _)| *entry == key) else {
        return;
    };
    displays[index].1 = displays[index].1.saturating_sub(1);
    if displays[index].1 == 0 {
        displays.swap_remove(index);
        unsafe {
            (egl.terminate)(display);
        }
    }
}

struct DynamicLib {
    handle: *mut c_void,
}

impl DynamicLib {
    fn open(name: &CStr) -> Option<Self> {
        let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if handle.is_null() {
            return None;
        }
        Some(Self { handle })
    }

    fn raw_symbol(&self, name: &CStr) -> Option<*mut c_void> {
        let ptr = unsafe { libc::dlsym(self.handle, name.as_ptr()) };
        if ptr.is_null() { None } else { Some(ptr) }
    }

    unsafe fn symbol<T: Copy>(&self, name: &CStr) -> Option<T> {
        let ptr = self.raw_symbol(name)?;
        Some(unsafe { std::mem::transmute_copy(&ptr) })
    }
}

impl Drop for DynamicLib {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                libc::dlclose(self.handle);
            }
        }
    }
}

unsafe fn proc_symbol<T: Copy>(
    lib: &DynamicLib,
    get_proc: EglGetProcAddressFn,
    name: &CStr,
) -> Option<T> {
    let proc_ptr = unsafe { get_proc(name.as_ptr()) };
    let ptr = if proc_ptr.is_null() {
        lib.raw_symbol(name)?
    } else {
        proc_ptr
    };
    Some(unsafe { std::mem::transmute_copy(&ptr) })
}

struct EglProcs {
    get_display: EglGetDisplayFn,
    get_platform_display_ext: Option<EglGetPlatformDisplayExtFn>,
    initialize: EglInitializeFn,
    terminate: EglTerminateFn,
    bind_api: EglBindApiFn,
    choose_config: EglChooseConfigFn,
    create_context: EglCreateContextFn,
    destroy_context: EglDestroyContextFn,
    create_pbuffer_surface: EglCreatePbufferSurfaceFn,
    destroy_surface: EglDestroySurfaceFn,
    make_current: EglMakeCurrentFn,
    query_string: EglQueryStringFn,
    get_proc_address: EglGetProcAddressFn,
    create_image_khr: EglCreateImageKhrFn,
    destroy_image_khr: EglDestroyImageKhrFn,
    query_dmabuf_modifiers_ext: Option<EglQueryDmaBufModifiersExtFn>,
}

impl EglProcs {
    fn load(lib: &DynamicLib) -> Option<Self> {
        unsafe {
            let get_proc_address: EglGetProcAddressFn = lib.symbol(c"eglGetProcAddress")?;
            Some(Self {
                get_display: lib.symbol(c"eglGetDisplay")?,
                get_platform_display_ext: proc_symbol(
                    lib,
                    get_proc_address,
                    c"eglGetPlatformDisplayEXT",
                ),
                initialize: lib.symbol(c"eglInitialize")?,
                terminate: lib.symbol(c"eglTerminate")?,
                bind_api: lib.symbol(c"eglBindAPI")?,
                choose_config: lib.symbol(c"eglChooseConfig")?,
                create_context: lib.symbol(c"eglCreateContext")?,
                destroy_context: lib.symbol(c"eglDestroyContext")?,
                create_pbuffer_surface: lib.symbol(c"eglCreatePbufferSurface")?,
                destroy_surface: lib.symbol(c"eglDestroySurface")?,
                make_current: lib.symbol(c"eglMakeCurrent")?,
                query_string: lib.symbol(c"eglQueryString")?,
                get_proc_address,
                create_image_khr: proc_symbol(lib, get_proc_address, c"eglCreateImageKHR")?,
                destroy_image_khr: proc_symbol(lib, get_proc_address, c"eglDestroyImageKHR")?,
                query_dmabuf_modifiers_ext: proc_symbol(
                    lib,
                    get_proc_address,
                    c"eglQueryDmaBufModifiersEXT",
                ),
            })
        }
    }
}

struct GlesProcs {
    gen_textures: GlGenTexturesFn,
    delete_textures: GlDeleteTexturesFn,
    bind_texture: GlBindTextureFn,
    tex_parameteri: GlTexParameteriFn,
    gen_framebuffers: GlGenFramebuffersFn,
    delete_framebuffers: GlDeleteFramebuffersFn,
    bind_framebuffer: GlBindFramebufferFn,
    framebuffer_texture_2d: GlFramebufferTexture2dFn,
    check_framebuffer_status: GlCheckFramebufferStatusFn,
    pixel_storei: GlPixelStoreiFn,
    read_pixels: GlReadPixelsFn,
    get_error: GlGetErrorFn,
    egl_image_target_texture_2d_oes: GlEglImageTargetTexture2dOesFn,
}

unsafe fn lib_symbol_or_proc<T: Copy>(
    lib: &DynamicLib,
    get_proc: EglGetProcAddressFn,
    name: &CStr,
) -> Option<T> {
    let ptr = match lib.raw_symbol(name) {
        Some(ptr) => ptr,
        None => {
            let proc_ptr = unsafe { get_proc(name.as_ptr()) };
            if proc_ptr.is_null() {
                return None;
            }
            proc_ptr
        }
    };
    Some(unsafe { std::mem::transmute_copy(&ptr) })
}

impl GlesProcs {
    fn load(lib: &DynamicLib, get_proc: EglGetProcAddressFn) -> Option<Self> {
        unsafe {
            Some(Self {
                gen_textures: lib_symbol_or_proc(lib, get_proc, c"glGenTextures")?,
                delete_textures: lib_symbol_or_proc(lib, get_proc, c"glDeleteTextures")?,
                bind_texture: lib_symbol_or_proc(lib, get_proc, c"glBindTexture")?,
                tex_parameteri: lib_symbol_or_proc(lib, get_proc, c"glTexParameteri")?,
                gen_framebuffers: lib_symbol_or_proc(lib, get_proc, c"glGenFramebuffers")?,
                delete_framebuffers: lib_symbol_or_proc(lib, get_proc, c"glDeleteFramebuffers")?,
                bind_framebuffer: lib_symbol_or_proc(lib, get_proc, c"glBindFramebuffer")?,
                framebuffer_texture_2d: lib_symbol_or_proc(
                    lib,
                    get_proc,
                    c"glFramebufferTexture2D",
                )?,
                check_framebuffer_status: lib_symbol_or_proc(
                    lib,
                    get_proc,
                    c"glCheckFramebufferStatus",
                )?,
                pixel_storei: lib_symbol_or_proc(lib, get_proc, c"glPixelStorei")?,
                read_pixels: lib_symbol_or_proc(lib, get_proc, c"glReadPixels")?,
                get_error: lib_symbol_or_proc(lib, get_proc, c"glGetError")?,
                egl_image_target_texture_2d_oes: proc_symbol(
                    lib,
                    get_proc,
                    c"glEGLImageTargetTexture2DOES",
                )?,
            })
        }
    }
}

struct CurrentContextGuard<'a> {
    egl: &'a EglProcs,
    display: EglDisplay,
}

impl<'a> CurrentContextGuard<'a> {
    fn make_current(
        egl: &'a EglProcs,
        display: EglDisplay,
        surface: EglSurface,
        context: EglContext,
    ) -> Option<Self> {
        if unsafe { (egl.make_current)(display, surface, surface, context) } != EGL_TRUE {
            return None;
        }
        Some(Self { egl, display })
    }
}

impl Drop for CurrentContextGuard<'_> {
    fn drop(&mut self) {
        unsafe {
            (self.egl.make_current)(self.display, null_mut(), null_mut(), null_mut());
        }
    }
}

struct EglImageGuard<'a> {
    egl: &'a EglProcs,
    display: EglDisplay,
    image: EglImage,
}

impl Drop for EglImageGuard<'_> {
    fn drop(&mut self) {
        if !self.image.is_null() {
            unsafe {
                (self.egl.destroy_image_khr)(self.display, self.image);
            }
        }
    }
}

struct EglContextState {
    egl: EglProcs,
    gles: GlesProcs,
    display: EglDisplay,
    context: EglContext,
    surface: EglSurface,
    texture: GlUint,
    fbo: GlUint,
    supports_modifiers: bool,
    _gles_lib: DynamicLib,
    _egl_lib: DynamicLib,
}

impl EglContextState {
    fn open_with_libraries(egl_lib_name: &CStr, gles_lib_name: &CStr) -> Option<Self> {
        if let Some(state) = Self::open_on_display(egl_lib_name, gles_lib_name, true) {
            return Some(state);
        }
        Self::open_on_display(egl_lib_name, gles_lib_name, false)
    }

    fn open_on_display(
        egl_lib_name: &CStr,
        gles_lib_name: &CStr,
        surfaceless_platform: bool,
    ) -> Option<Self> {
        let egl_lib = DynamicLib::open(egl_lib_name)?;
        let gles_lib = DynamicLib::open(gles_lib_name)?;
        let egl = EglProcs::load(&egl_lib)?;
        let gles = GlesProcs::load(&gles_lib, egl.get_proc_address)?;
        let display = open_egl_display(&egl, surfaceless_platform)?;
        let mut state = Self {
            egl,
            gles,
            display,
            context: null_mut(),
            surface: null_mut(),
            texture: 0,
            fbo: 0,
            supports_modifiers: false,
            _gles_lib: gles_lib,
            _egl_lib: egl_lib,
        };
        state.init_context()?;
        Some(state)
    }

    fn init_context(&mut self) -> Option<()> {
        let extensions = query_egl_extensions(&self.egl, self.display);
        let has_image = has_extension(&extensions, "EGL_KHR_image_base")
            || has_extension(&extensions, "EGL_KHR_image");
        if !has_image || !has_extension(&extensions, "EGL_EXT_image_dma_buf_import") {
            return None;
        }
        self.supports_modifiers =
            has_extension(&extensions, "EGL_EXT_image_dma_buf_import_modifiers");
        if unsafe { (self.egl.bind_api)(EGL_OPENGL_ES_API) } != EGL_TRUE {
            return None;
        }
        let no_config = has_extension(&extensions, "EGL_KHR_no_config_context");
        let surfaceless = has_extension(&extensions, "EGL_KHR_surfaceless_context");
        let (context, surface) =
            create_gles_context(&self.egl, self.display, no_config, surfaceless)?;
        self.context = context;
        self.surface = surface;

        let _current =
            CurrentContextGuard::make_current(&self.egl, self.display, self.surface, self.context)?;
        unsafe {
            (self.gles.gen_textures)(1, &mut self.texture);
            (self.gles.gen_framebuffers)(1, &mut self.fbo);
            if self.texture == 0 || self.fbo == 0 {
                return None;
            }
            (self.gles.bind_texture)(GL_TEXTURE_2D, self.texture);
            (self.gles.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
            (self.gles.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
            (self.gles.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            (self.gles.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            (self.gles.bind_texture)(GL_TEXTURE_2D, 0);
            (self.gles.pixel_storei)(GL_PACK_ALIGNMENT, 1);
        }
        Some(())
    }

    fn query_modifiers(&self, drm_fourcc: u32) -> Vec<u64> {
        if !self.supports_modifiers {
            return Vec::new();
        }
        let Some(query_fn) = self.egl.query_dmabuf_modifiers_ext else {
            return Vec::new();
        };
        let mut count: EglInt = 0;
        let ok = unsafe {
            query_fn(
                self.display,
                drm_fourcc as EglInt,
                0,
                null_mut(),
                null_mut(),
                &mut count,
            )
        };
        if ok != EGL_TRUE || count <= 0 {
            return Vec::new();
        }
        let capacity = count as usize;
        let mut modifiers = vec![0u64; capacity];
        let mut external_only = vec![0 as EglBoolean; capacity];
        let mut actual: EglInt = 0;
        let ok = unsafe {
            query_fn(
                self.display,
                drm_fourcc as EglInt,
                count,
                modifiers.as_mut_ptr(),
                external_only.as_mut_ptr(),
                &mut actual,
            )
        };
        if ok != EGL_TRUE || actual <= 0 {
            return Vec::new();
        }
        let len = (actual as usize).min(capacity);
        let mut supported = Vec::with_capacity(len);
        for index in 0..len {
            if external_only[index] != 0 {
                continue;
            }
            let modifier = modifiers[index];
            if !supported.contains(&modifier) {
                supported.push(modifier);
            }
        }
        supported
    }

    fn import_planes_to_rgba(
        &mut self,
        planes: &[DmaBufPlane],
        width: u32,
        height: u32,
        drm_fourcc: u32,
        modifier: u64,
        dst: &mut Vec<u8>,
    ) -> bool {
        let Some(attrs) = build_dmabuf_egl_attrs(
            planes,
            width,
            height,
            drm_fourcc,
            modifier,
            self.supports_modifiers,
        ) else {
            return false;
        };
        let Some(byte_len) = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(BYTES_PER_PIXEL))
        else {
            return false;
        };
        let Some(_current) =
            CurrentContextGuard::make_current(&self.egl, self.display, self.surface, self.context)
        else {
            return false;
        };
        let image = unsafe {
            (self.egl.create_image_khr)(
                self.display,
                null_mut(),
                EGL_LINUX_DMA_BUF_EXT,
                null_mut(),
                attrs.as_ptr(),
            )
        };
        if image.is_null() {
            return false;
        }
        let _image_guard = EglImageGuard {
            egl: &self.egl,
            display: self.display,
            image,
        };
        let read_ok = unsafe {
            while (self.gles.get_error)() != GL_NO_ERROR {}
            (self.gles.bind_texture)(GL_TEXTURE_2D, self.texture);
            (self.gles.egl_image_target_texture_2d_oes)(GL_TEXTURE_2D, image);
            (self.gles.bind_framebuffer)(GL_FRAMEBUFFER, self.fbo);
            (self.gles.framebuffer_texture_2d)(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                GL_TEXTURE_2D,
                self.texture,
                0,
            );
            let complete =
                (self.gles.check_framebuffer_status)(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE;
            let ok = if complete {
                dst.resize(byte_len, 0);
                (self.gles.read_pixels)(
                    0,
                    0,
                    width as GlSizei,
                    height as GlSizei,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    dst.as_mut_ptr().cast(),
                );
                (self.gles.get_error)() == GL_NO_ERROR
            } else {
                false
            };
            (self.gles.framebuffer_texture_2d)(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                GL_TEXTURE_2D,
                0,
                0,
            );
            (self.gles.bind_framebuffer)(GL_FRAMEBUFFER, 0);
            (self.gles.bind_texture)(GL_TEXTURE_2D, 0);
            ok
        };
        if !read_ok {
            return false;
        }
        if is_opaque_fourcc(drm_fourcc) {
            force_opaque_alpha(dst);
        }
        true
    }
}

impl Drop for EglContextState {
    fn drop(&mut self) {
        if !self.context.is_null() {
            if let Some(_current) = CurrentContextGuard::make_current(
                &self.egl,
                self.display,
                self.surface,
                self.context,
            ) {
                unsafe {
                    if self.fbo != 0 {
                        (self.gles.delete_framebuffers)(1, &self.fbo);
                        self.fbo = 0;
                    }
                    if self.texture != 0 {
                        (self.gles.delete_textures)(1, &self.texture);
                        self.texture = 0;
                    }
                }
            }
            unsafe {
                (self.egl.destroy_context)(self.display, self.context);
            }
            self.context = null_mut();
        }
        if !self.surface.is_null() {
            unsafe {
                (self.egl.destroy_surface)(self.display, self.surface);
            }
            self.surface = null_mut();
        }
        release_display(&self.egl, self.display);
        self.display = null_mut();
    }
}

fn open_egl_display(egl: &EglProcs, surfaceless_platform: bool) -> Option<EglDisplay> {
    let display = if surfaceless_platform {
        let get_platform_display = egl.get_platform_display_ext?;
        unsafe { get_platform_display(EGL_PLATFORM_SURFACELESS_MESA, null_mut(), null()) }
    } else {
        unsafe { (egl.get_display)(null_mut()) }
    };
    if acquire_display(egl, display) {
        return Some(display);
    }
    None
}

fn query_egl_extensions(egl: &EglProcs, display: EglDisplay) -> String {
    let ptr = unsafe { (egl.query_string)(display, EGL_EXTENSIONS) };
    if ptr.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

fn has_extension(extensions: &str, name: &str) -> bool {
    extensions.split_whitespace().any(|entry| entry == name)
}

fn create_gles_context(
    egl: &EglProcs,
    display: EglDisplay,
    no_config: bool,
    surfaceless: bool,
) -> Option<(EglContext, EglSurface)> {
    let context_attrs = [EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE];
    if no_config && surfaceless {
        let context = unsafe {
            (egl.create_context)(display, null_mut(), null_mut(), context_attrs.as_ptr())
        };
        if !context.is_null() {
            if CurrentContextGuard::make_current(egl, display, null_mut(), context).is_some() {
                return Some((context, null_mut()));
            }
            unsafe {
                (egl.destroy_context)(display, context);
            }
        }
    }
    let config = choose_gles_config(egl, display)?;
    let context =
        unsafe { (egl.create_context)(display, config, null_mut(), context_attrs.as_ptr()) };
    if context.is_null() {
        return None;
    }
    if surfaceless && CurrentContextGuard::make_current(egl, display, null_mut(), context).is_some()
    {
        return Some((context, null_mut()));
    }
    let pbuffer_attrs = [EGL_WIDTH, 1, EGL_HEIGHT, 1, EGL_NONE];
    let surface = unsafe { (egl.create_pbuffer_surface)(display, config, pbuffer_attrs.as_ptr()) };
    if surface.is_null() {
        unsafe {
            (egl.destroy_context)(display, context);
        }
        return None;
    }
    if CurrentContextGuard::make_current(egl, display, surface, context).is_none() {
        unsafe {
            (egl.destroy_surface)(display, surface);
            (egl.destroy_context)(display, context);
        }
        return None;
    }
    Some((context, surface))
}

fn choose_gles_config(egl: &EglProcs, display: EglDisplay) -> Option<EglConfig> {
    let pbuffer_attrs = [
        EGL_RENDERABLE_TYPE,
        EGL_OPENGL_ES2_BIT,
        EGL_SURFACE_TYPE,
        EGL_PBUFFER_BIT,
        EGL_NONE,
    ];
    if let Some(config) = choose_config_with_attrs(egl, display, &pbuffer_attrs) {
        return Some(config);
    }
    let fallback_attrs = [EGL_RENDERABLE_TYPE, EGL_OPENGL_ES2_BIT, EGL_NONE];
    choose_config_with_attrs(egl, display, &fallback_attrs)
}

fn choose_config_with_attrs(
    egl: &EglProcs,
    display: EglDisplay,
    attrs: &[EglInt],
) -> Option<EglConfig> {
    let mut config: EglConfig = null_mut();
    let mut count: EglInt = 0;
    let ok = unsafe { (egl.choose_config)(display, attrs.as_ptr(), &mut config, 1, &mut count) };
    if ok != EGL_TRUE || count <= 0 || config.is_null() {
        return None;
    }
    Some(config)
}

fn build_dmabuf_egl_attrs(
    planes: &[DmaBufPlane],
    width: u32,
    height: u32,
    drm_fourcc: u32,
    modifier: u64,
    supports_modifiers: bool,
) -> Option<Vec<EglInt>> {
    if planes.is_empty() || planes.len() > MAX_DMABUF_PLANES {
        return None;
    }
    let width = EglInt::try_from(width).ok().filter(|&w| w > 0)?;
    let height = EglInt::try_from(height).ok().filter(|&h| h > 0)?;
    let include_modifier = modifier != DRM_FORMAT_MOD_INVALID && supports_modifiers;
    let modifier_lo = (modifier & 0xffff_ffff) as u32 as EglInt;
    let modifier_hi = (modifier >> 32) as u32 as EglInt;

    let mut attrs = Vec::with_capacity(7 + planes.len() * 10);
    attrs.extend_from_slice(&[
        EGL_WIDTH,
        width,
        EGL_HEIGHT,
        height,
        EGL_LINUX_DRM_FOURCC_EXT,
        drm_fourcc as EglInt,
    ]);
    for (plane, &(fd_key, offset_key, pitch_key, mod_lo_key, mod_hi_key)) in
        planes.iter().zip(PLANE_ATTRS.iter())
    {
        if plane.fd < 0 {
            return None;
        }
        let offset = EglInt::try_from(plane.offset).ok()?;
        let pitch = EglInt::try_from(plane.stride).ok().filter(|&p| p > 0)?;
        attrs.extend_from_slice(&[fd_key, plane.fd, offset_key, offset, pitch_key, pitch]);
        if include_modifier {
            attrs.extend_from_slice(&[mod_lo_key, modifier_lo, mod_hi_key, modifier_hi]);
        }
    }
    attrs.push(EGL_NONE);
    Some(attrs)
}

fn force_opaque_alpha(rgba: &mut [u8]) {
    for pixel in rgba.as_chunks_mut::<BYTES_PER_PIXEL>().0 {
        pixel[3] = u8::MAX;
    }
}

fn dma_buf_sync(fd: RawFd, flags: u64) -> bool {
    let sync = DmaBufSync { flags };
    loop {
        let result = unsafe { libc::ioctl(fd, DMA_BUF_IOCTL_SYNC, &sync) };
        if result == 0 {
            return true;
        }
        let err = std::io::Error::last_os_error().raw_os_error();
        if err != Some(libc::EINTR) && err != Some(libc::EAGAIN) {
            return false;
        }
    }
}

struct DmaBufSyncGuard {
    fd: RawFd,
    active: bool,
}

impl Drop for DmaBufSyncGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = dma_buf_sync(self.fd, DMA_BUF_SYNC_END | DMA_BUF_SYNC_READ);
        }
    }
}

struct MappedMemory {
    ptr: *mut c_void,
    len: usize,
}

impl MappedMemory {
    fn as_slice(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr.cast::<u8>(), self.len) }
    }
}

impl Drop for MappedMemory {
    fn drop(&mut self) {
        unsafe {
            libc::munmap(self.ptr, self.len);
        }
    }
}

fn page_size() -> usize {
    let raw = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    usize::try_from(raw)
        .ok()
        .filter(|&size| size.is_power_of_two())
        .unwrap_or(4096)
}

fn import_linear_mmap(
    plane: DmaBufPlane,
    width: u32,
    height: u32,
    drm_fourcc: u32,
    dst: &mut Vec<u8>,
) -> bool {
    if plane.fd < 0 || width == 0 || height == 0 {
        return false;
    }
    let Some(row) = (width as usize).checked_mul(BYTES_PER_PIXEL) else {
        return false;
    };
    let stride = match plane.stride {
        0 => row,
        stride => stride as usize,
    };
    if stride < row {
        return false;
    }
    let Some(needed) = stride
        .checked_mul(height as usize - 1)
        .and_then(|rows| rows.checked_add(row))
    else {
        return false;
    };
    let offset = plane.offset as usize;
    let Some(required_end) = offset.checked_add(needed) else {
        return false;
    };
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(plane.fd, &mut stat) } == 0
        && stat.st_size >= 0
        && (stat.st_size as u64) < (required_end as u64)
    {
        return false;
    }
    let align = page_size();
    let map_offset = offset & !(align - 1);
    let delta = offset - map_offset;
    let Some(map_len) = delta.checked_add(needed) else {
        return false;
    };
    let Ok(off_t) = libc::off_t::try_from(map_offset) else {
        return false;
    };
    let synced = dma_buf_sync(plane.fd, DMA_BUF_SYNC_START | DMA_BUF_SYNC_READ);
    let _sync_guard = DmaBufSyncGuard {
        fd: plane.fd,
        active: synced,
    };
    let ptr = unsafe {
        libc::mmap(
            null_mut(),
            map_len,
            libc::PROT_READ,
            libc::MAP_SHARED,
            plane.fd,
            off_t,
        )
    };
    if ptr == libc::MAP_FAILED {
        return false;
    }
    let mapped = MappedMemory { ptr, len: map_len };
    let bytes = &mapped.as_slice()[delta..delta + needed];
    convert_linear_fourcc_to_rgba(drm_fourcc, width, height, stride, bytes, dst)
}

fn convert_linear_fourcc_to_rgba(
    drm_fourcc: u32,
    width: u32,
    height: u32,
    stride: usize,
    bytes: &[u8],
    dst: &mut Vec<u8>,
) -> bool {
    if let Some(pixel_format) = drm_fourcc_to_pixel_format(drm_fourcc) {
        let Ok(size) = u32::try_from(bytes.len()) else {
            return false;
        };
        let Ok(stride_i32) = i32::try_from(stride) else {
            return false;
        };
        let layout = PlaneLayout {
            width,
            height,
            offset: 0,
            size,
            stride: stride_i32,
        };
        let Ok(converted) = pack_rgba(pixel_format, layout, bytes) else {
            return false;
        };
        *dst = converted;
        return true;
    }
    let row = width as usize * BYTES_PER_PIXEL;
    dst.resize(row * height as usize, 0);
    for (src_row, dst_row) in bytes
        .chunks(stride)
        .take(height as usize)
        .zip(dst.chunks_exact_mut(row))
    {
        convert_reversed_row(drm_fourcc, &src_row[..row], dst_row);
    }
    true
}

fn convert_reversed_row(drm_fourcc: u32, src: &[u8], dst: &mut [u8]) {
    let src_pixels = src.as_chunks::<BYTES_PER_PIXEL>().0;
    let dst_pixels = dst.as_chunks_mut::<BYTES_PER_PIXEL>().0;
    match drm_fourcc {
        DRM_FORMAT_BGRX8888 => {
            for (s, d) in src_pixels.iter().zip(dst_pixels.iter_mut()) {
                *d = [s[1], s[2], s[3], u8::MAX];
            }
        }
        DRM_FORMAT_BGRA8888 => {
            for (s, d) in src_pixels.iter().zip(dst_pixels.iter_mut()) {
                *d = [s[1], s[2], s[3], s[0]];
            }
        }
        DRM_FORMAT_RGBX8888 => {
            for (s, d) in src_pixels.iter().zip(dst_pixels.iter_mut()) {
                *d = [s[3], s[2], s[1], u8::MAX];
            }
        }
        DRM_FORMAT_RGBA8888 => {
            for (s, d) in src_pixels.iter().zip(dst_pixels.iter_mut()) {
                *d = [s[3], s[2], s[1], s[0]];
            }
        }
        _ => {}
    }
}

pub struct DmaBufImporter {
    egl: Option<EglContextState>,
    modifiers: Vec<(u32, Vec<u64>)>,
}

impl DmaBufImporter {
    pub fn new() -> Self {
        Self::with_libraries(EGL_LIB_NAME, GLES_LIB_NAME)
    }

    pub(crate) fn with_libraries(egl_lib: &CStr, gles_lib: &CStr) -> Self {
        let egl = EglContextState::open_with_libraries(egl_lib, gles_lib);
        let modifiers = SUPPORTED_DRM_FOURCCS
            .into_iter()
            .map(|fourcc| {
                let mut supported = egl
                    .as_ref()
                    .map(|ctx| ctx.query_modifiers(fourcc))
                    .unwrap_or_default();
                if !supported.contains(&DRM_FORMAT_MOD_LINEAR) {
                    supported.push(DRM_FORMAT_MOD_LINEAR);
                }
                (fourcc, supported)
            })
            .collect();
        Self { egl, modifiers }
    }

    pub fn has_egl(&self) -> bool {
        self.egl.is_some()
    }

    pub fn modifiers_for(&self, drm_fourcc: u32) -> &[u64] {
        self.modifiers
            .iter()
            .find(|(fourcc, _)| *fourcc == drm_fourcc)
            .map(|(_, modifiers)| modifiers.as_slice())
            .unwrap_or(&[])
    }

    pub fn import_to_rgba(
        &mut self,
        fd: RawFd,
        width: u32,
        height: u32,
        stride: u32,
        offset: u32,
        drm_fourcc: u32,
        modifier: u64,
        dst: &mut Vec<u8>,
    ) -> bool {
        self.import_planes_to_rgba(
            &[DmaBufPlane { fd, stride, offset }],
            width,
            height,
            drm_fourcc,
            modifier,
            dst,
        )
    }

    pub fn import_planes_to_rgba(
        &mut self,
        planes: &[DmaBufPlane],
        width: u32,
        height: u32,
        drm_fourcc: u32,
        modifier: u64,
        dst: &mut Vec<u8>,
    ) -> bool {
        if planes.is_empty()
            || planes.len() > MAX_DMABUF_PLANES
            || width == 0
            || height == 0
            || !is_supported_fourcc(drm_fourcc)
        {
            return false;
        }
        let try_linear = planes.len() == 1
            && (modifier == DRM_FORMAT_MOD_LINEAR || modifier == DRM_FORMAT_MOD_INVALID);
        if try_linear && import_linear_mmap(planes[0], width, height, drm_fourcc, dst) {
            return true;
        }
        let Some(egl) = self.egl.as_mut() else {
            return false;
        };
        egl.import_planes_to_rgba(planes, width, height, drm_fourcc, modifier, dst)
    }
}

impl Default for DmaBufImporter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::Write;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    use super::*;

    fn create_memfd(bytes: &[u8]) -> OwnedFd {
        let fd = unsafe { libc::memfd_create(c"poratake-dmabuf-test".as_ptr(), libc::MFD_CLOEXEC) };
        assert!(fd >= 0, "memfd_create failed");
        let mut file = unsafe { File::from_raw_fd(fd) };
        file.write_all(bytes).expect("write memfd");
        file.flush().expect("flush memfd");
        OwnedFd::from(file)
    }

    fn linear_only_importer() -> DmaBufImporter {
        DmaBufImporter::with_libraries(
            c"libEGL_missing_poratake.so.1",
            c"libGLESv2_missing_poratake.so.2",
        )
    }

    #[test]
    fn maps_every_supported_video_format_to_drm_fourcc() {
        assert_eq!(
            drm_fourcc_from_video_format(VideoFormat::BGRx),
            Some(DRM_FORMAT_XRGB8888)
        );
        assert_eq!(
            drm_fourcc_from_video_format(VideoFormat::BGRA),
            Some(DRM_FORMAT_ARGB8888)
        );
        assert_eq!(
            drm_fourcc_from_video_format(VideoFormat::RGBx),
            Some(DRM_FORMAT_XBGR8888)
        );
        assert_eq!(
            drm_fourcc_from_video_format(VideoFormat::RGBA),
            Some(DRM_FORMAT_ABGR8888)
        );
        assert_eq!(
            drm_fourcc_from_video_format(VideoFormat::xRGB),
            Some(DRM_FORMAT_BGRX8888)
        );
        assert_eq!(
            drm_fourcc_from_video_format(VideoFormat::ARGB),
            Some(DRM_FORMAT_BGRA8888)
        );
        assert_eq!(
            drm_fourcc_from_video_format(VideoFormat::xBGR),
            Some(DRM_FORMAT_RGBX8888)
        );
        assert_eq!(
            drm_fourcc_from_video_format(VideoFormat::ABGR),
            Some(DRM_FORMAT_RGBA8888)
        );
        assert_eq!(drm_fourcc_from_video_format(VideoFormat::NV12), None);
    }

    #[test]
    fn maps_primary_drm_fourccs_to_pixel_formats() {
        assert_eq!(
            drm_fourcc_to_pixel_format(DRM_FORMAT_XRGB8888),
            Some(PixelFormat::Bgrx)
        );
        assert_eq!(
            drm_fourcc_to_pixel_format(DRM_FORMAT_ARGB8888),
            Some(PixelFormat::Bgra)
        );
        assert_eq!(
            drm_fourcc_to_pixel_format(DRM_FORMAT_XBGR8888),
            Some(PixelFormat::Rgbx)
        );
        assert_eq!(
            drm_fourcc_to_pixel_format(DRM_FORMAT_ABGR8888),
            Some(PixelFormat::Rgba)
        );
        assert_eq!(drm_fourcc_to_pixel_format(0), None);
    }

    #[test]
    fn degrades_gracefully_when_egl_libraries_are_unavailable() {
        let mut importer = linear_only_importer();
        assert!(!importer.has_egl());
        for fourcc in SUPPORTED_DRM_FOURCCS {
            assert_eq!(importer.modifiers_for(fourcc), &[DRM_FORMAT_MOD_LINEAR]);
        }
        assert!(importer.modifiers_for(0).is_empty());

        let memfd = create_memfd(&[10, 20, 30, 40]);
        let mut dst = Vec::new();
        assert!(!importer.import_to_rgba(
            memfd.as_raw_fd(),
            1,
            1,
            4,
            0,
            DRM_FORMAT_XRGB8888,
            0x0300_0000_0000_0001,
            &mut dst,
        ));
    }

    #[test]
    fn reads_linear_dmabuf_memfd_and_converts_via_pixels_with_offset_and_stride() {
        let mut importer = linear_only_importer();
        let raw = [
            0xEE, 0xEE, 0xEE, 0xEE, 30, 20, 10, 0, 0xAA, 0xAA, 0xAA, 0xAA, 60, 50, 40, 0,
        ];
        let memfd = create_memfd(&raw);
        let mut dst = Vec::new();
        assert!(importer.import_to_rgba(
            memfd.as_raw_fd(),
            1,
            2,
            8,
            4,
            DRM_FORMAT_XRGB8888,
            DRM_FORMAT_MOD_LINEAR,
            &mut dst,
        ));
        assert_eq!(dst, vec![10, 20, 30, 255, 40, 50, 60, 255]);
    }

    #[test]
    fn converts_every_supported_linear_drm_fourcc_to_rgba() {
        let mut importer = linear_only_importer();
        let cases = [
            (DRM_FORMAT_XRGB8888, [30, 20, 10, 40], [10, 20, 30, 255]),
            (DRM_FORMAT_ARGB8888, [30, 20, 10, 40], [10, 20, 30, 40]),
            (DRM_FORMAT_XBGR8888, [10, 20, 30, 40], [10, 20, 30, 255]),
            (DRM_FORMAT_ABGR8888, [10, 20, 30, 40], [10, 20, 30, 40]),
            (DRM_FORMAT_BGRX8888, [40, 10, 20, 30], [10, 20, 30, 255]),
            (DRM_FORMAT_BGRA8888, [40, 10, 20, 30], [10, 20, 30, 40]),
            (DRM_FORMAT_RGBX8888, [40, 30, 20, 10], [10, 20, 30, 255]),
            (DRM_FORMAT_RGBA8888, [40, 30, 20, 10], [10, 20, 30, 40]),
        ];
        for (fourcc, input, expected) in cases {
            let memfd = create_memfd(&input);
            let mut dst = Vec::new();
            assert!(
                importer.import_to_rgba(
                    memfd.as_raw_fd(),
                    1,
                    1,
                    4,
                    0,
                    fourcc,
                    DRM_FORMAT_MOD_INVALID,
                    &mut dst,
                ),
                "fourcc {fourcc:#x}"
            );
            assert_eq!(dst, expected, "fourcc {fourcc:#x}");
        }
    }

    #[test]
    fn rejects_truncated_linear_memfd_without_faulting() {
        let mut importer = linear_only_importer();
        let memfd = create_memfd(&[1, 2, 3, 4]);
        let mut dst = Vec::new();
        assert!(!importer.import_to_rgba(
            memfd.as_raw_fd(),
            2,
            2,
            8,
            0,
            DRM_FORMAT_ABGR8888,
            DRM_FORMAT_MOD_LINEAR,
            &mut dst,
        ));
    }

    #[test]
    fn default_importer_includes_linear_modifier_and_drops_cleanly() {
        let first = DmaBufImporter::new();
        let second = DmaBufImporter::new();
        for fourcc in SUPPORTED_DRM_FOURCCS {
            assert!(first.modifiers_for(fourcc).contains(&DRM_FORMAT_MOD_LINEAR));
            assert!(
                second
                    .modifiers_for(fourcc)
                    .contains(&DRM_FORMAT_MOD_LINEAR)
            );
        }
        drop(first);
        drop(second);
    }

    #[test]
    fn builds_egl_dmabuf_attributes_with_and_without_explicit_modifier() {
        let plane = DmaBufPlane {
            fd: 7,
            stride: 256,
            offset: 16,
        };
        let with_mod = build_dmabuf_egl_attrs(
            &[plane],
            64,
            32,
            DRM_FORMAT_XRGB8888,
            0x0100_0000_0000_0002,
            true,
        )
        .expect("attrs with modifier");
        assert_eq!(with_mod.last(), Some(&EGL_NONE));
        assert!(with_mod.contains(&PLANE_ATTRS[0].3));
        assert!(with_mod.contains(&PLANE_ATTRS[0].4));

        let implicit = build_dmabuf_egl_attrs(
            &[plane],
            64,
            32,
            DRM_FORMAT_XRGB8888,
            DRM_FORMAT_MOD_INVALID,
            true,
        )
        .expect("attrs with implicit modifier");
        assert_eq!(implicit.last(), Some(&EGL_NONE));
        assert!(!implicit.contains(&PLANE_ATTRS[0].3));
        assert!(!implicit.contains(&PLANE_ATTRS[0].4));
    }
}
