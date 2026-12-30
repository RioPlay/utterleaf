//! Zero-crate dynamic ONNX Runtime C-API bridge + Parakeet TDT v2/v3 speech engine.
//!
//! Loads the native ONNX Runtime library with `OrtGetApiBase()->GetApi(17)`
//! using the immutable v1.0–v1.17 `OrtApi` vtable slots (0..=100), then runs the exact
//! three-stage NeMo Conformer TDT pipeline:
//!   1. `nemo128.onnx`                  (waveforms -> 128-bin mel features)
//!   2. `encoder-model.int8.onnx`       (mel features -> 1024-dim acoustic frames @ 80ms)
//!   3. `decoder_joint-model.int8.onnx` (stateful 2-layer LSTM greedy TDT loop -> tokens + timestamps)

use std::borrow::Cow;
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::{Path, PathBuf};

use crate::wav::SAMPLE_RATE;
use crate::config;
#[cfg(windows)]
use crate::win32;

const ORT_API_VERSION: u32 = 17;
const ORT_LOGGING_LEVEL_WARNING: i32 = 2;
const ORT_ENABLE_ALL: i32 = 99;
const ORT_ARENA_ALLOCATOR: i32 = 0;
const ORT_MEM_TYPE_DEFAULT: i32 = 0;
const ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT: i32 = 1;
const ONNX_TENSOR_ELEMENT_DATA_TYPE_INT32: i32 = 6;
const ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64: i32 = 7;

// Pure-silence hallucination gate (suppresses parakeet-v3 phantom outputs on dead silence)
const SILENCE_RMS_THRESHOLD: f32 = 0.0018;
const SILENCE_PEAK_THRESHOLD: f32 = 0.012;
const MAX_TOKENS_PER_STEP: usize = 10;

// Exact immutable OrtApi vtable slot indices (verified against onnxruntime_c_api.h).
const SLOT_GET_ERROR_MESSAGE: usize = 2;
const SLOT_CREATE_ENV: usize = 3;
#[cfg(not(target_os = "macos"))]
const SLOT_CREATE_SESSION: usize = 7;
const SLOT_RUN: usize = 9;
const SLOT_CREATE_SESSION_OPTIONS: usize = 10;
const SLOT_SET_OPT_LEVEL: usize = 23;
const SLOT_SET_INTRA_THREADS: usize = 24;
const SLOT_SET_INTER_THREADS: usize = 25;
const SLOT_SESSION_GET_INPUT_TYPE_INFO: usize = 33;
const SLOT_CREATE_TENSOR_WITH_DATA: usize = 49;
const SLOT_GET_TENSOR_MUTABLE_DATA: usize = 51;
const SLOT_CAST_TYPE_INFO_TO_TENSOR_INFO: usize = 55;
const SLOT_GET_DIMENSIONS_COUNT: usize = 61;
const SLOT_GET_DIMENSIONS: usize = 62;
const SLOT_GET_TENSOR_TYPE_AND_SHAPE: usize = 65;
const SLOT_CREATE_CPU_MEMORY_INFO: usize = 69;
const SLOT_RELEASE_ENV: usize = 92;
const SLOT_RELEASE_STATUS: usize = 93;
const SLOT_RELEASE_MEMORY_INFO: usize = 94;
const SLOT_RELEASE_SESSION: usize = 95;
const SLOT_RELEASE_VALUE: usize = 96;
const SLOT_RELEASE_TYPE_INFO: usize = 98;
const SLOT_RELEASE_TENSOR_TYPE_AND_SHAPE_INFO: usize = 99;
const SLOT_RELEASE_SESSION_OPTIONS: usize = 100;

type OrtStatusPtr = *mut c_void;
type OrtEnvPtr = *mut c_void;
type OrtSessionOptionsPtr = *mut c_void;
type OrtSessionPtr = *mut c_void;
type OrtMemoryInfoPtr = *mut c_void;
type OrtValuePtr = *mut c_void;
type OrtTypeInfoPtr = *mut c_void;
type OrtTensorTypeAndShapeInfoPtr = *mut c_void;

#[repr(C)]
struct OrtApiBase {
    get_api: unsafe extern "system" fn(u32) -> *const *const c_void,
    get_version_string: unsafe extern "system" fn() -> *const c_char,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TimedWord {
    pub word: String,
    pub start: f32,
    pub end: f32,
}

#[derive(Clone, Debug, Default)]
pub struct TranscribeResult {
    pub text: String,
    pub words: Vec<TimedWord>,
}

pub struct ModelStatus {
    pub dir: PathBuf,
    pub installed: bool,
    pub missing: Vec<&'static str>,
    pub compatible: bool,
}

pub const ONNX_REQUIRED_FILES: &[&str] = &[
    "config.json",
    "encoder-model.int8.onnx",
    "decoder_joint-model.int8.onnx",
    "nemo128.onnx",
    "vocab.txt",
];

/// Inspect a local Parakeet ONNX model directory without loading weights or touching the network.
pub fn inspect_model(name: &str) -> ModelStatus {
    let dir = config::onnx_model_dir(name);
    let mut missing = Vec::new();
    for &f in ONNX_REQUIRED_FILES {
        let p = dir.join(f);
        let ok = std::fs::metadata(&p).map(|m| m.is_file() && m.len() > 0).unwrap_or(false);
        if !ok {
            missing.push(f);
        }
    }
    let compatible = if missing.is_empty() {
        config_compatible(&dir)
    } else {
        true
    };
    let installed = missing.is_empty() && compatible;
    ModelStatus {
        dir,
        installed,
        missing,
        compatible,
    }
}

/// Reject post-0.13 schema exports (`max_audio_samples`) that produce broken output under this graph.
fn config_compatible(dir: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(dir.join("config.json")) else {
        return false;
    };
    text.contains("nemo-conformer-tdt") && !text.contains("max_audio_samples")
}

/// Locate `onnxruntime.dll` locally (exe folder, appdata runtime, env override, or dev venv).
#[cfg(windows)]
pub fn find_onnxruntime_dll(configured_path: &str) -> Option<PathBuf> {
    if !configured_path.trim().is_empty() {
        let p = PathBuf::from(configured_path.trim());
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(env_p) = std::env::var("UTTERLEAF_ORT_DLL")
        && !env_p.trim().is_empty()
    {
        let p = PathBuf::from(env_p.trim());
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        for rel in [
            "onnxruntime.dll",
            "_internal\\onnxruntime\\capi\\onnxruntime.dll",
            "..\\..\\..\\..\\Utterleaf\\.venv\\Lib\\site-packages\\onnxruntime\\capi\\onnxruntime.dll",
            "..\\..\\..\\..\\.venv\\Lib\\site-packages\\onnxruntime\\capi\\onnxruntime.dll",
        ] {
            let p = dir.join(rel);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    let app_rt = config::data_dir().join("runtime").join("onnxruntime.dll");
    if app_rt.is_file() {
        return Some(app_rt);
    }
    // Check current working directory and sibling Python checkout venv
    for candidate in [
        PathBuf::from("onnxruntime.dll"),
        PathBuf::from(".venv\\Lib\\site-packages\\onnxruntime\\capi\\onnxruntime.dll"),
        PathBuf::from("..\\Utterleaf\\.venv\\Lib\\site-packages\\onnxruntime\\capi\\onnxruntime.dll"),
    ] {
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(unix)]
fn find_onnxruntime_dll(configured_path: &str) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    const LIBRARY: &str = "libonnxruntime.dylib";
    #[cfg(not(target_os = "macos"))]
    const LIBRARY: &str = "libonnxruntime.so";

    let explicit = [
        #[cfg(target_os = "macos")]
        std::env::current_exe().ok().and_then(|exe| {
            let dir = exe.parent()?;
            (dir.file_name()? == "MacOS").then(|| dir.join("../Frameworks").join(LIBRARY))
        }),
        std::env::var_os("UTTERLEAF_ORT_LIBRARY").map(PathBuf::from),
        (!configured_path.is_empty()).then(|| PathBuf::from(configured_path)),
        std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.join(LIBRARY))),
    ];
    explicit.into_iter().flatten().find(|path| {
        #[cfg(target_os = "macos")]
        if !path.is_absolute() { return false; }
        path.is_file()
    })
}

#[cfg(unix)]
#[cfg_attr(target_os = "linux", link(name = "dl"))]
unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: i32) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> i32;
    fn dlerror() -> *const c_char;
}

#[cfg(windows)]
type OrtPathChar = u16;
#[cfg(all(unix, not(target_os = "macos")))]
type OrtPathChar = c_char;

/// Owns the native library for the entire lifetime of its ORT function table.
struct RuntimeLibrary(*mut c_void);

impl RuntimeLibrary {
    fn open(path: &Path) -> Result<Self, String> {
        #[cfg(windows)]
        {
            let wide = win32::to_wide(&path.to_string_lossy());
            // The wide path is NUL-terminated and lives through the call.
            let handle = unsafe { win32::LoadLibraryW(wide.as_ptr()) };
            if handle.is_null() {
                // Capture the thread's error from the failed load.
                return Err(format!("Could not load ONNX Runtime (Win32 error {}).", unsafe {
                    win32::GetLastError()
                }));
            }
            Ok(Self(handle))
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;

            let absolute = path.canonicalize().map_err(|error| format!("ONNX Runtime path: {error}"))?;
            let path = CString::new(absolute.as_os_str().as_bytes()).map_err(|error| error.to_string())?;
            const RTLD_NOW: i32 = 2;
            // An explicitly resolved absolute path prevents a library-name search.
            let handle = unsafe { dlopen(path.as_ptr(), RTLD_NOW) };
            if handle.is_null() {
                // dlerror's string is copied before any other dynamic-loader call.
                let error = unsafe {
                    let message = dlerror();
                    if message.is_null() {
                        "unknown loader error".into()
                    } else {
                        CStr::from_ptr(message).to_string_lossy().into_owned()
                    }
                };
                return Err(format!("Could not load ONNX Runtime: {error}"));
            }
            Ok(Self(handle))
        }
    }

    fn api_base(&self) -> *const c_void {
        // The handle is live, and the symbol name has static NUL-terminated storage.
        unsafe {
            #[cfg(windows)]
            return win32::GetProcAddress(self.0, c"OrtGetApiBase".as_ptr().cast()).cast();
            #[cfg(unix)]
            return dlsym(self.0, c"OrtGetApiBase".as_ptr());
        }
    }
}

impl Drop for RuntimeLibrary {
    fn drop(&mut self) {
        // Successful open transfers ownership into this unique handle.
        unsafe {
            #[cfg(windows)]
            win32::FreeLibrary(self.0);
            #[cfg(unix)]
            dlclose(self.0);
        }
    }
}

#[cfg(unix)]
pub fn runtime_version() -> Result<String, String> {
    let path = find_onnxruntime_dll(&config::load_config().ort_path)
        .ok_or("ONNX Runtime library missing. Set UTTERLEAF_ORT_LIBRARY to the local runtime library.")?;
    Ok(OrtApiTable::load(&path)?.version)
}

struct OrtApiTable {
    _library: RuntimeLibrary,
    vtable: *const *const c_void,
    version: String,
}

unsafe impl Send for OrtApiTable {}
unsafe impl Sync for OrtApiTable {}

impl OrtApiTable {
    fn load(dll_path: &Path) -> Result<Self, String> {
        let library = RuntimeLibrary::open(dll_path)?;
        let sym = library.api_base();
        if sym.is_null() {
            return Err("ONNX Runtime is missing OrtGetApiBase.".into());
        }
        // The symbol is the documented ORT entry point, and the library stays loaded.
        unsafe {
            let get_base: unsafe extern "system" fn() -> *const OrtApiBase = std::mem::transmute(sym);
            let base = get_base().as_ref().ok_or("OrtGetApiBase returned null.")?;
            let ver_ptr = (base.get_version_string)();
            let version = if ver_ptr.is_null() {
                "unknown".to_string()
            } else {
                CStr::from_ptr(ver_ptr).to_string_lossy().into_owned()
            };
            let vtable = (base.get_api)(ORT_API_VERSION);
            if vtable.is_null() {
                return Err(format!(
                    "ONNX Runtime {version} does not support C API v{ORT_API_VERSION}."
                ));
            }
            Ok(Self { _library: library, vtable, version })
        }
    }

    #[inline]
    unsafe fn slot(&self, idx: usize) -> *const c_void {
        unsafe { *self.vtable.add(idx) }
    }

    unsafe fn check(&self, status: OrtStatusPtr) -> Result<(), String> {
        if status.is_null() {
            return Ok(());
        }
        unsafe {
            let get_msg: unsafe extern "system" fn(OrtStatusPtr) -> *const c_char =
                std::mem::transmute(self.slot(SLOT_GET_ERROR_MESSAGE));
            let release: unsafe extern "system" fn(OrtStatusPtr) =
                std::mem::transmute(self.slot(SLOT_RELEASE_STATUS));
            let ptr = get_msg(status);
            let msg = if ptr.is_null() {
                "ONNX Runtime error".to_string()
            } else {
                CStr::from_ptr(ptr).to_string_lossy().into_owned()
            };
            release(status);
            Err(msg)
        }
    }

    unsafe fn create_env(&self, name: &str) -> Result<OrtEnvPtr, String> {
        unsafe {
            let f: unsafe extern "system" fn(i32, *const c_char, *mut OrtEnvPtr) -> OrtStatusPtr =
                std::mem::transmute(self.slot(SLOT_CREATE_ENV));
            let cname = CString::new(name).unwrap();
            let mut env = std::ptr::null_mut();
            self.check(f(ORT_LOGGING_LEVEL_WARNING, cname.as_ptr(), &mut env))?;
            Ok(env)
        }
    }

    unsafe fn create_session_options(&self, threads: i32) -> Result<OrtSessionOptionsPtr, String> {
        unsafe {
            let create: unsafe extern "system" fn(*mut OrtSessionOptionsPtr) -> OrtStatusPtr =
                std::mem::transmute(self.slot(SLOT_CREATE_SESSION_OPTIONS));
            let set_opt: unsafe extern "system" fn(OrtSessionOptionsPtr, i32) -> OrtStatusPtr =
                std::mem::transmute(self.slot(SLOT_SET_OPT_LEVEL));
            let set_intra: unsafe extern "system" fn(OrtSessionOptionsPtr, i32) -> OrtStatusPtr =
                std::mem::transmute(self.slot(SLOT_SET_INTRA_THREADS));
            let set_inter: unsafe extern "system" fn(OrtSessionOptionsPtr, i32) -> OrtStatusPtr =
                std::mem::transmute(self.slot(SLOT_SET_INTER_THREADS));

            let mut opts = std::ptr::null_mut();
            self.check(create(&mut opts))?;
            if let Err(e) = self.check(set_opt(opts, ORT_ENABLE_ALL))
                .and_then(|_| self.check(set_intra(opts, threads)))
                .and_then(|_| self.check(set_inter(opts, 1)))
            {
                self.release_session_options(opts);
                return Err(e);
            }
            Ok(opts)
        }
    }

    // Keep verified bytes alive through CreateSessionFromArray. Reopening the
    // model by path here would let a file swap bypass verification.
    #[cfg(target_os = "macos")]
    unsafe fn create_session(&self, env: OrtEnvPtr, path: &Path, opts: OrtSessionOptionsPtr) -> Result<OrtSessionPtr, String> {
        let bytes = crate::verified_model::read(path)?;
        let mut session = std::ptr::null_mut();
        // ORT v17, slot 8. The default session options copy model data.
        unsafe {
            let create: unsafe extern "system" fn(OrtEnvPtr, *const c_void, usize, OrtSessionOptionsPtr, *mut OrtSessionPtr) -> OrtStatusPtr =
                std::mem::transmute(self.slot(8));
            self.check(create(env, bytes.as_ptr().cast(), bytes.len(), opts, &mut session))?;
        }
        Ok(session)
    }

    #[cfg(not(target_os = "macos"))]
    unsafe fn create_session(&self, env: OrtEnvPtr, path: &Path, opts: OrtSessionOptionsPtr) -> Result<OrtSessionPtr, String> {
        unsafe {
            let f: unsafe extern "system" fn(OrtEnvPtr, *const OrtPathChar, OrtSessionOptionsPtr, *mut OrtSessionPtr) -> OrtStatusPtr =
                std::mem::transmute(self.slot(SLOT_CREATE_SESSION));
            #[cfg(windows)]
            let native_path = win32::to_wide(&path.to_string_lossy());
            #[cfg(unix)]
            let native_path = {
                use std::os::unix::ffi::OsStrExt;
                CString::new(path.as_os_str().as_bytes()).map_err(|e| e.to_string())?
            };
            let mut sess = std::ptr::null_mut();
            self.check(f(env, native_path.as_ptr(), opts, &mut sess))?;
            Ok(sess)
        }
    }

    unsafe fn create_cpu_memory_info(&self) -> Result<OrtMemoryInfoPtr, String> {
        unsafe {
            let f: unsafe extern "system" fn(i32, i32, *mut OrtMemoryInfoPtr) -> OrtStatusPtr =
                std::mem::transmute(self.slot(SLOT_CREATE_CPU_MEMORY_INFO));
            let mut info = std::ptr::null_mut();
            self.check(f(ORT_ARENA_ALLOCATOR, ORT_MEM_TYPE_DEFAULT, &mut info))?;
            Ok(info)
        }
    }

    unsafe fn create_tensor<T>(
        &self,
        mem: OrtMemoryInfoPtr,
        data: &[T],
        shape: &[i64],
        elem_type: i32,
    ) -> Result<OrtValuePtr, String> {
        unsafe {
            let f: unsafe extern "system" fn(
                OrtMemoryInfoPtr,
                *mut c_void,
                usize,
                *const i64,
                usize,
                i32,
                *mut OrtValuePtr,
            ) -> OrtStatusPtr = std::mem::transmute(self.slot(SLOT_CREATE_TENSOR_WITH_DATA));
            let mut val = std::ptr::null_mut();
            self.check(f(
                mem,
                data.as_ptr() as *mut c_void,
                std::mem::size_of_val(data),
                shape.as_ptr(),
                shape.len(),
                elem_type,
                &mut val,
            ))?;
            Ok(val)
        }
    }

    unsafe fn run(
        &self,
        sess: OrtSessionPtr,
        in_names: &[*const c_char],
        inputs: &[OrtValuePtr],
        out_names: &[*const c_char],
    ) -> Result<Vec<OrtValuePtr>, String> {
        unsafe {
            let f: unsafe extern "system" fn(
                OrtSessionPtr,
                *const c_void,
                *const *const c_char,
                *const OrtValuePtr,
                usize,
                *const *const c_char,
                usize,
                *mut OrtValuePtr,
            ) -> OrtStatusPtr = std::mem::transmute(self.slot(SLOT_RUN));
            let mut outputs = vec![std::ptr::null_mut(); out_names.len()];
            self.check(f(
                sess,
                std::ptr::null(),
                in_names.as_ptr(),
                inputs.as_ptr(),
                inputs.len(),
                out_names.as_ptr(),
                out_names.len(),
                outputs.as_mut_ptr(),
            ))?;
            Ok(outputs)
        }
    }

    unsafe fn tensor_shape(&self, val: OrtValuePtr) -> Result<Vec<i64>, String> {
        unsafe {
            let get_info: unsafe extern "system" fn(OrtValuePtr, *mut OrtTensorTypeAndShapeInfoPtr) -> OrtStatusPtr =
                std::mem::transmute(self.slot(SLOT_GET_TENSOR_TYPE_AND_SHAPE));
            let get_ndims: unsafe extern "system" fn(OrtTensorTypeAndShapeInfoPtr, *mut usize) -> OrtStatusPtr =
                std::mem::transmute(self.slot(SLOT_GET_DIMENSIONS_COUNT));
            let get_dims: unsafe extern "system" fn(OrtTensorTypeAndShapeInfoPtr, *mut i64, usize) -> OrtStatusPtr =
                std::mem::transmute(self.slot(SLOT_GET_DIMENSIONS));
            let release: unsafe extern "system" fn(OrtTensorTypeAndShapeInfoPtr) =
                std::mem::transmute(self.slot(SLOT_RELEASE_TENSOR_TYPE_AND_SHAPE_INFO));

            let mut info = std::ptr::null_mut();
            self.check(get_info(val, &mut info))?;
            let mut ndims = 0usize;
            let res = self.check(get_ndims(info, &mut ndims)).and_then(|_| {
                let mut dims = vec![0i64; ndims];
                self.check(get_dims(info, dims.as_mut_ptr(), ndims))?;
                Ok(dims)
            });
            release(info);
            res
        }
    }

    unsafe fn session_input_shape(&self, sess: OrtSessionPtr, index: usize) -> Result<Vec<i64>, String> {
        unsafe {
            let get_type: unsafe extern "system" fn(OrtSessionPtr, usize, *mut OrtTypeInfoPtr) -> OrtStatusPtr =
                std::mem::transmute(self.slot(SLOT_SESSION_GET_INPUT_TYPE_INFO));
            let cast: unsafe extern "system" fn(OrtTypeInfoPtr, *mut OrtTensorTypeAndShapeInfoPtr) -> OrtStatusPtr =
                std::mem::transmute(self.slot(SLOT_CAST_TYPE_INFO_TO_TENSOR_INFO));
            let get_ndims: unsafe extern "system" fn(OrtTensorTypeAndShapeInfoPtr, *mut usize) -> OrtStatusPtr =
                std::mem::transmute(self.slot(SLOT_GET_DIMENSIONS_COUNT));
            let get_dims: unsafe extern "system" fn(OrtTensorTypeAndShapeInfoPtr, *mut i64, usize) -> OrtStatusPtr =
                std::mem::transmute(self.slot(SLOT_GET_DIMENSIONS));
            let rel_type: unsafe extern "system" fn(OrtTypeInfoPtr) =
                std::mem::transmute(self.slot(SLOT_RELEASE_TYPE_INFO));

            let mut tinfo = std::ptr::null_mut();
            self.check(get_type(sess, index, &mut tinfo))?;
            let mut tensor_info = std::ptr::null_mut();
            let res = self.check(cast(tinfo, &mut tensor_info)).and_then(|_| {
                let mut ndims = 0usize;
                self.check(get_ndims(tensor_info, &mut ndims))?;
                let mut dims = vec![0i64; ndims];
                self.check(get_dims(tensor_info, dims.as_mut_ptr(), ndims))?;
                Ok(dims)
            });
            rel_type(tinfo);
            res
        }
    }

    unsafe fn tensor_data_ptr<T>(&self, val: OrtValuePtr) -> Result<*const T, String> {
        unsafe {
            let f: unsafe extern "system" fn(OrtValuePtr, *mut *mut c_void) -> OrtStatusPtr =
                std::mem::transmute(self.slot(SLOT_GET_TENSOR_MUTABLE_DATA));
            let mut ptr = std::ptr::null_mut();
            self.check(f(val, &mut ptr))?;
            Ok(ptr as *const T)
        }
    }

    unsafe fn release_value(&self, val: OrtValuePtr) {
        if !val.is_null() {
            unsafe {
                let f: unsafe extern "system" fn(OrtValuePtr) =
                    std::mem::transmute(self.slot(SLOT_RELEASE_VALUE));
                f(val);
            }
        }
    }

    unsafe fn release_session(&self, s: OrtSessionPtr) {
        if !s.is_null() {
            unsafe {
                let f: unsafe extern "system" fn(OrtSessionPtr) =
                    std::mem::transmute(self.slot(SLOT_RELEASE_SESSION));
                f(s);
            }
        }
    }

    unsafe fn release_session_options(&self, o: OrtSessionOptionsPtr) {
        if !o.is_null() {
            unsafe {
                let f: unsafe extern "system" fn(OrtSessionOptionsPtr) =
                    std::mem::transmute(self.slot(SLOT_RELEASE_SESSION_OPTIONS));
                f(o);
            }
        }
    }

    unsafe fn release_memory_info(&self, m: OrtMemoryInfoPtr) {
        if !m.is_null() {
            unsafe {
                let f: unsafe extern "system" fn(OrtMemoryInfoPtr) =
                    std::mem::transmute(self.slot(SLOT_RELEASE_MEMORY_INFO));
                f(m);
            }
        }
    }

    unsafe fn release_env(&self, e: OrtEnvPtr) {
        if !e.is_null() {
            unsafe {
                let f: unsafe extern "system" fn(OrtEnvPtr) =
                    std::mem::transmute(self.slot(SLOT_RELEASE_ENV));
                f(e);
            }
        }
    }
}

pub struct ParakeetEngine {
    api: OrtApiTable,
    env: OrtEnvPtr,
    mem: OrtMemoryInfoPtr,
    preproc: OrtSessionPtr,
    encoder: OrtSessionPtr,
    decoder_joint: OrtSessionPtr,
    vocab: Vec<String>,
    blank_idx: i32,
    subsampling_factor: usize,
    state_layers: usize,
    state_dim: usize,
    pub model_name: String,
}

unsafe impl Send for ParakeetEngine {}

#[cfg(not(target_os = "macos"))]
fn installed_model_dir(model_name: &str) -> Result<PathBuf, String> {
    let status = inspect_model(model_name);
    if !status.installed {
        if !status.compatible {
            return Err(format!(
                "Model '{}' has incompatible config.json schema. Re-download the onnx-asr-v0.13 pack.",
                model_name
            ));
        }
        return Err(format!(
            "Model '{}' is not installed in {} (missing: {}).",
            model_name,
            status.dir.display(),
            status.missing.join(", ")
        ));
    }
    Ok(status.dir)
}

impl ParakeetEngine {
    pub fn load(model_name: &str, ort_dll_override: &str) -> Result<Self, String> {
        #[cfg(target_os = "macos")]
        let dir = config::onnx_model_dir(model_name);
        #[cfg(not(target_os = "macos"))]
        let dir = installed_model_dir(model_name)?;
        let dll_path = find_onnxruntime_dll(ort_dll_override).ok_or_else(|| {
            "ONNX Runtime library missing. Configure a local runtime path or place the runtime beside the executable.".to_string()
        })?;

        let api = OrtApiTable::load(&dll_path)?;
        #[cfg(target_os = "macos")]
        let ((vocab, blank_idx), subsampling_factor) = {
            let config = crate::verified_model::read(&dir.join("config.json"))?;
            let vocab = crate::verified_model::read(&dir.join("vocab.txt"))?;
            (parse_vocab(std::str::from_utf8(&vocab).map_err(|_| "Invalid vocabulary")?)?,
             subsampling(std::str::from_utf8(&config).map_err(|_| "Invalid config")?))
        };
        #[cfg(not(target_os = "macos"))]
        let ((vocab, blank_idx), subsampling_factor) = (
            load_vocab(&dir.join("vocab.txt"))?, parse_subsampling_factor(&dir.join("config.json")),
        );

        let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        let threads = (cpus / 2).clamp(2, 8) as i32;

        unsafe {
            let env = api.create_env("utterleaf-rs")?;
            let mem = match api.create_cpu_memory_info() {
                Ok(m) => m,
                Err(e) => {
                    api.release_env(env);
                    return Err(e);
                }
            };
            let opts = match api.create_session_options(threads) {
                Ok(o) => o,
                Err(e) => {
                    api.release_memory_info(mem);
                    api.release_env(env);
                    return Err(e);
                }
            };

            let load_all = || -> Result<(OrtSessionPtr, OrtSessionPtr, OrtSessionPtr), String> {
                let preproc = api.create_session(env, &dir.join("nemo128.onnx"), opts)?;
                let encoder = match api.create_session(env, &dir.join("encoder-model.int8.onnx"), opts) {
                    Ok(s) => s,
                    Err(e) => {
                        api.release_session(preproc);
                        return Err(e);
                    }
                };
                let decoder = match api.create_session(env, &dir.join("decoder_joint-model.int8.onnx"), opts) {
                    Ok(s) => s,
                    Err(e) => {
                        api.release_session(encoder);
                        api.release_session(preproc);
                        return Err(e);
                    }
                };
                Ok((preproc, encoder, decoder))
            };

            let (preproc, encoder, decoder_joint) = match load_all() {
                Ok(s) => {
                    api.release_session_options(opts);
                    s
                }
                Err(e) => {
                    api.release_session_options(opts);
                    api.release_memory_info(mem);
                    api.release_env(env);
                    return Err(e);
                }
            };

            // Read LSTM state shape [layers, batch, hidden] from input index 3 (input_states_1)
            let state_shape = api.session_input_shape(decoder_joint, 3).unwrap_or_else(|_| vec![2, 1, 640]);
            let state_layers = state_shape.first().copied().filter(|&d| d > 0).unwrap_or(2) as usize;
            let state_dim = state_shape.get(2).copied().filter(|&d| d > 0).unwrap_or(640) as usize;

            Ok(Self {
                api,
                env,
                mem,
                preproc,
                encoder,
                decoder_joint,
                vocab,
                blank_idx,
                subsampling_factor,
                state_layers,
                state_dim,
                model_name: model_name.to_string(),
            })
        }
    }

    pub fn runtime_version(&self) -> &str {
        &self.api.version
    }

    /// Transcribe 16 kHz mono float32 audio into text + word-level timestamps.
    pub fn transcribe(&self, audio: &[f32]) -> Result<TranscribeResult, String> {
        if audio.len() < SAMPLE_RATE / 20 {
            return Ok(TranscribeResult::default());
        }
        // DC-removed pure-silence gate (prevents phantom hallucinations on dead silence)
        let mean = audio.iter().copied().sum::<f32>() / audio.len() as f32;
        let mut sum_sq = 0.0f32;
        let mut peak = 0.0f32;
        for &s in audio {
            let v = s - mean;
            sum_sq += v * v;
            peak = peak.max(v.abs());
        }
        let rms = (sum_sq / audio.len() as f32).sqrt();
        if rms < SILENCE_RMS_THRESHOLD && peak < SILENCE_PEAK_THRESHOLD {
            return Ok(TranscribeResult::default());
        }

        if audio.len() > MAX_CHUNK {
            let mut all_text = Vec::new();
            let mut all_words = Vec::new();
            for (offset, chunk) in chunks(audio) {
                let res = self.transcribe_chunk(&chunk)?;
                let base_sec = offset as f32 / SAMPLE_RATE as f32;
                if !res.text.is_empty() {
                    all_text.push(res.text);
                }
                for mut w in res.words {
                    w.start += base_sec;
                    w.end += base_sec;
                    all_words.push(w);
                }
            }
            return Ok(TranscribeResult {
                text: all_text.join(" "),
                words: all_words,
            });
        }

        self.transcribe_chunk(audio)
    }

    fn transcribe_chunk(&self, audio: &[f32]) -> Result<TranscribeResult, String> {
        unsafe {
            // Stage 1: nemo128.onnx
            let wav_shape = [1i64, audio.len() as i64];
            let wav_lens = [audio.len() as i64];
            let len_shape = [1i64];
            let t_wav = self.api.create_tensor(self.mem, audio, &wav_shape, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT)?;
            let t_wlen = match self.api.create_tensor(self.mem, &wav_lens, &len_shape, ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64) {
                Ok(v) => v,
                Err(e) => {
                    self.api.release_value(t_wav);
                    return Err(e);
                }
            };
            let pre_out = self.api.run(
                self.preproc,
                &[c"waveforms".as_ptr(), c"waveforms_lens".as_ptr()],
                &[t_wav, t_wlen],
                &[c"features".as_ptr(), c"features_lens".as_ptr()],
            );
            self.api.release_value(t_wav);
            self.api.release_value(t_wlen);
            let pre_out = pre_out?;

            // Stage 2: encoder-model.int8.onnx (feeds Stage 1 outputs directly — zero copy!)
            let enc_out = self.api.run(
                self.encoder,
                &[c"audio_signal".as_ptr(), c"length".as_ptr()],
                &[pre_out[0], pre_out[1]],
                &[c"outputs".as_ptr(), c"encoded_lengths".as_ptr()],
            );
            self.api.release_value(pre_out[0]);
            self.api.release_value(pre_out[1]);
            let enc_out = enc_out?;

            let decode_res = self.greedy_tdt_decode(enc_out[0], enc_out[1]);
            self.api.release_value(enc_out[0]);
            self.api.release_value(enc_out[1]);
            decode_res
        }
    }

    unsafe fn greedy_tdt_decode(
        &self,
        enc_tensor: OrtValuePtr,
        enc_len_tensor: OrtValuePtr,
    ) -> Result<TranscribeResult, String> {
        unsafe {
            let enc_shape = self.api.tensor_shape(enc_tensor)?;
            if enc_shape.len() != 3 || enc_shape[1] <= 0 || enc_shape[2] < 0 {
                return Err(format!("Unexpected encoder output shape: {:?}", enc_shape));
            }
            let enc_dim = enc_shape[1] as usize;
            let enc_frames = enc_shape[2] as usize;
            let enc_total = enc_dim
                .checked_mul(enc_frames)
                .ok_or_else(|| "Encoder output element count overflow.".to_string())?;
            let enc_ptr = self.api.tensor_data_ptr::<f32>(enc_tensor)?;
            if enc_ptr.is_null() {
                return Err("Encoder output tensor data pointer was null.".to_string());
            }
            // SAFETY: ORT owns `enc_tensor` until release at end of `transcribe_chunk`;
            // `enc_total` matches verified shape `[1, enc_dim, enc_frames]` of f32 elements.
            let enc_slice = std::slice::from_raw_parts(enc_ptr, enc_total);
            let len_ptr = self.api.tensor_data_ptr::<i64>(enc_len_tensor)?;
            if len_ptr.is_null() {
                return Err("Encoder length tensor pointer was null.".to_string());
            }
            let enc_len = ((*len_ptr).max(0) as usize).min(enc_frames);

            let state_elems = self.state_layers * self.state_dim;
            let state_shape = [self.state_layers as i64, 1, self.state_dim as i64];
            // Pin backing buffers at fixed heap addresses so we create the 5 input OrtValue
            // views ONCE and mutate their raw bytes between synchronous Run() calls (zero per-frame FFI allocs!).
            let mut state1 = vec![0.0f32; state_elems].into_boxed_slice();
            let mut state2 = vec![0.0f32; state_elems].into_boxed_slice();
            let mut frame_buf = vec![0.0f32; enc_dim].into_boxed_slice();
            let mut target_val = Box::new([self.blank_idx]);
            let target_len = Box::new([1i32]);

            let frame_shape = [1i64, enc_dim as i64, 1];
            let target_shape = [1i64, 1];
            let target_len_shape = [1i64];

            let t_enc = self.api.create_tensor(self.mem, &frame_buf, &frame_shape, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT)?;
            let t_tgt = match self.api.create_tensor(self.mem, &*target_val, &target_shape, ONNX_TENSOR_ELEMENT_DATA_TYPE_INT32) {
                Ok(v) => v,
                Err(e) => {
                    self.api.release_value(t_enc);
                    return Err(e);
                }
            };
            let t_tlen = match self.api.create_tensor(self.mem, &*target_len, &target_len_shape, ONNX_TENSOR_ELEMENT_DATA_TYPE_INT32) {
                Ok(v) => v,
                Err(e) => {
                    self.api.release_value(t_tgt);
                    self.api.release_value(t_enc);
                    return Err(e);
                }
            };
            let t_s1 = match self.api.create_tensor(self.mem, &state1, &state_shape, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT) {
                Ok(v) => v,
                Err(e) => {
                    self.api.release_value(t_tlen);
                    self.api.release_value(t_tgt);
                    self.api.release_value(t_enc);
                    return Err(e);
                }
            };
            let t_s2 = match self.api.create_tensor(self.mem, &state2, &state_shape, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT) {
                Ok(v) => v,
                Err(e) => {
                    self.api.release_value(t_s1);
                    self.api.release_value(t_tlen);
                    self.api.release_value(t_tgt);
                    self.api.release_value(t_enc);
                    return Err(e);
                }
            };

            let in_names = [
                c"encoder_outputs".as_ptr(),
                c"targets".as_ptr(),
                c"target_length".as_ptr(),
                c"input_states_1".as_ptr(),
                c"input_states_2".as_ptr(),
            ];
            let in_vals = [t_enc, t_tgt, t_tlen, t_s1, t_s2];
            let out_names = [
                c"outputs".as_ptr(),
                c"output_states_1".as_ptr(),
                c"output_states_2".as_ptr(),
            ];

            let vocab_size = self.vocab.len();
            let mut tokens: Vec<usize> = Vec::with_capacity(64);
            let mut start_frames: Vec<usize> = Vec::with_capacity(64);
            let mut end_frames: Vec<usize> = Vec::with_capacity(64);

            let mut t = 0usize;
            let mut emitted = 0usize;
            let mut loop_err: Option<String> = None;

            while t < enc_len {
                // Gather column t from [1, enc_dim, enc_frames] into persistent frame_buf
                for c in 0..enc_dim {
                    frame_buf[c] = enc_slice[c * enc_frames + t];
                }
                target_val[0] = tokens.last().map(|&id| id as i32).unwrap_or(self.blank_idx);

                let step_out = match self.api.run(self.decoder_joint, &in_names, &in_vals, &out_names) {
                    Ok(o) => o,
                    Err(e) => {
                        loop_err = Some(e);
                        break;
                    }
                };

                let out_shape = match self.api.tensor_shape(step_out[0]) {
                    Ok(s) => s,
                    Err(e) => {
                        for v in step_out { self.api.release_value(v); }
                        loop_err = Some(e);
                        break;
                    }
                };
                let total_logits: usize = out_shape.iter().map(|&d| d.max(1) as usize).product();
                let logits_ptr = match self.api.tensor_data_ptr::<f32>(step_out[0]) {
                    Ok(p) => p,
                    Err(e) => {
                        for v in step_out { self.api.release_value(v); }
                        loop_err = Some(e);
                        break;
                    }
                };
                let logits = std::slice::from_raw_parts(logits_ptr, total_logits);

                let tok_logits = &logits[..vocab_size.min(total_logits)];
                let dur_logits = if total_logits > vocab_size {
                    &logits[vocab_size..]
                } else {
                    &[]
                };

                let token = argmax(tok_logits);
                let step = if dur_logits.is_empty() { 0 } else { argmax(dur_logits) };

                if token as i32 != self.blank_idx {
                    if let (Ok(ns1_ptr), Ok(ns2_ptr)) = (
                        self.api.tensor_data_ptr::<f32>(step_out[1]),
                        self.api.tensor_data_ptr::<f32>(step_out[2]),
                    ) {
                        state1.copy_from_slice(std::slice::from_raw_parts(ns1_ptr, state_elems));
                        state2.copy_from_slice(std::slice::from_raw_parts(ns2_ptr, state_elems));
                    }
                    tokens.push(token);
                    start_frames.push(t);
                    end_frames.push(t + step.max(1));
                    emitted += 1;
                }

                self.api.release_value(step_out[0]);
                self.api.release_value(step_out[1]);
                self.api.release_value(step_out[2]);

                if step > 0 {
                    t += step;
                    emitted = 0;
                } else if token as i32 == self.blank_idx || emitted >= MAX_TOKENS_PER_STEP {
                    t += 1;
                    emitted = 0;
                }
            }

            // Release the 5 persistent input wrappers once after the entire utterance
            self.api.release_value(t_s2);
            self.api.release_value(t_s1);
            self.api.release_value(t_tlen);
            self.api.release_value(t_tgt);
            self.api.release_value(t_enc);

            if let Some(e) = loop_err {
                return Err(e);
            }
            Ok(assemble_words(&self.vocab, &tokens, &start_frames, &end_frames, self.subsampling_factor))
        }
    }
}

impl Drop for ParakeetEngine {
    fn drop(&mut self) {
        unsafe {
            self.api.release_session(self.decoder_joint);
            self.api.release_session(self.encoder);
            self.api.release_session(self.preproc);
            self.api.release_memory_info(self.mem);
            self.api.release_env(self.env);
        }
    }
}

/// Longest piece given to the model at once.
const MAX_CHUNK: usize = SAMPLE_RATE * 24;
/// The preprocessor rejects a few milliseconds of audio, which failed the
/// whole take when it was what remained after the last full chunk.
const MIN_CHUNK: usize = SAMPLE_RATE / 2;

// Split long audio with no samples dropped, padding a short remainder.
fn chunks(audio: &[f32]) -> impl Iterator<Item = (usize, Cow<'_, [f32]>)> {
    audio.chunks(MAX_CHUNK).enumerate().map(|(i, chunk)| {
        let mut chunk = Cow::Borrowed(chunk);
        if chunk.len() < MIN_CHUNK {
            chunk.to_mut().resize(MIN_CHUNK, 0.0);
        }
        (i * MAX_CHUNK, chunk)
    })
}

#[inline]
fn argmax(slice: &[f32]) -> usize {
    let mut best_idx = 0usize;
    let mut best_val = f32::NEG_INFINITY;
    for (i, &v) in slice.iter().enumerate() {
        if v > best_val {
            best_val = v;
            best_idx = i;
        }
    }
    best_idx
}

#[cfg(any(not(target_os = "macos"), test))]
fn load_vocab(path: &Path) -> Result<(Vec<String>, i32), String> {
    let content = std::fs::read_to_string(path).map_err(|e| format!("Could not read vocab.txt: {e}"))?;
    parse_vocab(&content)
}

fn parse_vocab(content: &str) -> Result<(Vec<String>, i32), String> {
    const MAX_VOCAB_ID: usize = 250_000;
    let mut pairs: Vec<(usize, String)> = Vec::with_capacity(2048);
    let mut max_id = 0usize;
    let mut blank_idx: Option<i32> = None;
    for line in content.lines() {
        let Some((tok, id_str)) = line.rsplit_once(' ') else {
            continue;
        };
        let Ok(id) = id_str.trim().parse::<usize>() else {
            continue;
        };
        if id > MAX_VOCAB_ID {
            return Err(format!("vocab.txt token id {id} exceeds safe bound {MAX_VOCAB_ID}."));
        }
        let piece = tok.replace('\u{2581}', " ");
        if piece == "<blk>" {
            blank_idx = Some(id as i32);
        }
        max_id = max_id.max(id);
        pairs.push((id, piece));
    }
    if pairs.is_empty() {
        return Err("vocab.txt is empty.".to_string());
    }
    let mut vocab = vec![String::new(); max_id + 1];
    for (id, piece) in pairs {
        vocab[id] = piece;
    }
    let blank = blank_idx.unwrap_or((vocab.len() - 1) as i32);
    Ok((vocab, blank))
}

#[cfg(not(target_os = "macos"))]
fn parse_subsampling_factor(path: &Path) -> usize {
    let Ok(text) = std::fs::read_to_string(path) else {
        return 8;
    };
    subsampling(&text)
}

fn subsampling(text: &str) -> usize {
    if let Some(pos) = text.find("subsampling_factor") {
        let tail = &text[pos..];
        if let Some(colon) = tail.find(':') {
            let digits: String = tail[colon + 1..]
                .chars()
                .skip_while(|c| !c.is_ascii_digit())
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(v) = digits.parse::<usize>() && v > 0 {
                return v;
            }
        }
    }
    8
}

/// Group SentencePiece subword tokens into whole words with exact frame start/end timestamps.
fn assemble_words(
    vocab: &[String],
    tokens: &[usize],
    start_frames: &[usize],
    end_frames: &[usize],
    subsampling_factor: usize,
) -> TranscribeResult {
    let frame_sec = 0.01f32 * subsampling_factor as f32;
    let mut raw = String::new();
    let mut words: Vec<TimedWord> = Vec::new();
    let mut cur_word = String::new();
    let mut cur_start = 0.0f32;
    let mut cur_end = 0.0f32;

    for i in 0..tokens.len() {
        let piece = vocab.get(tokens[i]).map(String::as_str).unwrap_or("");
        if piece.is_empty() || piece == "<blk>" || piece == "<unk>" {
            continue;
        }
        raw.push_str(piece);
        let st = start_frames[i] as f32 * frame_sec;
        let en = end_frames[i] as f32 * frame_sec;

        if piece.starts_with(' ') {
            if !cur_word.is_empty() {
                words.push(TimedWord {
                    word: std::mem::take(&mut cur_word),
                    start: cur_start,
                    end: cur_end,
                });
            }
            let trimmed = piece.trim_start();
            if !trimmed.is_empty() {
                cur_word.push_str(trimmed);
                cur_start = st;
                cur_end = en;
            }
        } else {
            // Punctuation can arrive after a long pause. Such a late mark
            // says nothing about when the word ended.
            let late_mark = !cur_word.is_empty()
                && st > cur_end + 0.5
                && !piece.chars().any(char::is_alphanumeric);
            if cur_word.is_empty() {
                cur_start = st;
            }
            cur_word.push_str(piece);
            if !late_mark {
                cur_end = en;
            }
        }
    }
    if !cur_word.is_empty() {
        words.push(TimedWord {
            word: cur_word,
            start: cur_start,
            end: cur_end,
        });
    }

    TranscribeResult {
        text: raw.trim().to_string(),
        words,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subword_assembly_groups_sentencepiece_words_with_timestamps() {
        let vocab = vec![
            "<unk>".into(),
            " Hello".into(),
            ",".into(),
            " wor".into(),
            "ld".into(),
            "!".into(),
            "<blk>".into(),
        ];
        let res = assemble_words(&vocab, &[1, 2, 3, 4, 5], &[0, 2, 4, 6, 90], &[2, 3, 6, 8, 91], 8);
        assert_eq!(res.text, "Hello, world!");
        assert_eq!(res.words.len(), 2);
        assert_eq!(res.words[0].word, "Hello,");
        assert!((res.words[0].start - 0.0).abs() < 1e-5);
        assert!((res.words[0].end - 0.24).abs() < 1e-5);
        assert_eq!(res.words[1].word, "world!");
        assert!((res.words[1].start - 0.32).abs() < 1e-5);
        assert!((res.words[1].end - 0.64).abs() < 1e-5, "late punctuation");
    }

    #[test]
    fn a_short_remainder_is_padded_instead_of_failing_the_take() {
        let audio = vec![0.1; MAX_CHUNK + 160];
        let pieces: Vec<_> = chunks(&audio).map(|(at, c)| (at, c.len())).collect();
        assert_eq!(pieces, [(0, MAX_CHUNK), (MAX_CHUNK, MIN_CHUNK)]);
    }

    #[test]
    fn vocab_loader_rejects_huge_token_ids_without_oom() {
        let path = std::env::temp_dir().join(format!("utterleaf-bad-vocab-{}.txt", std::process::id()));
        std::fs::write(&path, "<unk> 0\nbad 999999999\n").unwrap();
        let err = load_vocab(&path).unwrap_err();
        let _ = std::fs::remove_file(&path);
        assert!(err.contains("exceeds safe bound"), "unexpected error: {err}");
    }
}
