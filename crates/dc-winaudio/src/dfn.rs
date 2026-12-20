//! Safe dynamic loader for the optional standalone DeepFilterNet 3 module (`shadowcord-dfn.dll`).
//!
//! All FFI / `unsafe` code lives here so `dc-voice` keeps `unsafe_code = "forbid"`.
//! Callers should create and drop [`DfnInstance`] strictly on the dedicated
//! `"dc-voice-denoise"` thread so `dfn_destroy` and `FreeLibrary` run cleanly
//! before the DLL file is deleted or replaced.

use std::io;
use std::path::PathBuf;

pub const DFN_DLL_NAME: &str = "shadowcord-dfn.dll";
pub const DFN_ABI_VERSION: u32 = 1;
pub const DFN_BLOCK_LEN: usize = 480;

/// Directory where the optional module is installed (`%LOCALAPPDATA%\shadowcord\modules`).
pub fn dfn_module_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(|root| PathBuf::from(root).join("shadowcord").join("modules"))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Canonical install path (`%LOCALAPPDATA%\shadowcord\modules\shadowcord-dfn.dll`).
pub fn dfn_module_install_path() -> Option<PathBuf> {
    dfn_module_dir().map(|dir| dir.join(DFN_DLL_NAME))
}

/// Path to the existing `shadowcord-dfn.dll` to load.
///
/// Checks next to the current executable first (for portable / local test builds),
/// then `%LOCALAPPDATA%\shadowcord\modules\shadowcord-dfn.dll`.
pub fn dfn_module_path() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let beside = dir.join(DFN_DLL_NAME);
        if beside.is_file() {
            return Some(beside);
        }
    }
    let installed = dfn_module_install_path()?;
    installed.is_file().then_some(installed)
}

/// Whether `shadowcord-dfn.dll` is currently present on disk.
pub fn dfn_is_installed() -> bool {
    dfn_module_path().is_some()
}

/// Deletes the installed `shadowcord-dfn.dll` (and sidecar `.tmp` if present).
///
/// Callers must stop/unload any active [`DfnInstance`] first so Windows releases
/// the DLL lock via `FreeLibrary`.
pub fn dfn_delete_module() -> io::Result<()> {
    let mut removed_any = false;
    if let Some(installed) = dfn_module_install_path() {
        let tmp = installed.with_extension("dll.tmp");
        let _ = std::fs::remove_file(tmp);
        if installed.is_file() {
            std::fs::remove_file(&installed)?;
            removed_any = true;
        }
    }
    if !removed_any
        && let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let beside = dir.join(DFN_DLL_NAME);
        if beside.is_file() {
            std::fs::remove_file(&beside)?;
        }
    }
    Ok(())
}

#[cfg(windows)]
mod imp {
    use std::ffi::{CString, c_void};
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    use windows::Win32::Foundation::{FreeLibrary, HMODULE};
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
        LoadLibraryExW,
    };
    use windows::core::{PCSTR, PCWSTR};

    use super::{DFN_ABI_VERSION, DFN_BLOCK_LEN};

    type AbiVersionFn = unsafe extern "C" fn() -> u32;
    type CreateFn = unsafe extern "C" fn(f32, f32, f32, f32, *mut u32) -> *mut c_void;
    type ProcessFn = unsafe extern "C" fn(*mut c_void, *const f32, *mut f32, *mut f32) -> i32;
    type ResetFn = unsafe extern "C" fn(*mut c_void) -> i32;
    type DestroyFn = unsafe extern "C" fn(*mut c_void);

    struct DfnLib {
        handle: HMODULE,
        create: CreateFn,
        process: ProcessFn,
        reset: ResetFn,
        destroy: DestroyFn,
    }

    impl Drop for DfnLib {
        fn drop(&mut self) {
            unsafe {
                let _ = FreeLibrary(self.handle);
            }
        }
    }

    unsafe fn load_sym<T>(handle: HMODULE, name: &str) -> Result<T, String> {
        let c_name = CString::new(name).map_err(|e| format!("invalid symbol name {name}: {e}"))?;
        let proc = unsafe { GetProcAddress(handle, PCSTR(c_name.as_ptr() as *const u8)) }
            .ok_or_else(|| format!("missing export {name}"))?;
        // Transmuting a non-null FARPROC to the matching extern "C" fn pointer.
        Ok(unsafe { std::mem::transmute_copy(&proc) })
    }

    impl DfnLib {
        fn load(path: &Path) -> Result<Self, String> {
            let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
            wide.push(0);
            let flags = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32;
            let handle = unsafe { LoadLibraryExW(PCWSTR(wide.as_ptr()), None, flags) }
                .map_err(|e| format!("LoadLibraryExW({}) failed: {e}", path.display()))?;

            let abi_res = unsafe { load_sym::<AbiVersionFn>(handle, "dfn_abi_version") };
            let abi = match abi_res {
                Ok(f) => unsafe { f() },
                Err(e) => {
                    unsafe {
                        let _ = FreeLibrary(handle);
                    }
                    return Err(e);
                }
            };
            if abi != DFN_ABI_VERSION {
                unsafe {
                    let _ = FreeLibrary(handle);
                }
                return Err(format!(
                    "shadowcord-dfn.dll ABI mismatch: got {abi}, expected {DFN_ABI_VERSION}"
                ));
            }

            let load_all = || -> Result<(CreateFn, ProcessFn, ResetFn, DestroyFn), String> {
                unsafe {
                    Ok((
                        load_sym(handle, "dfn_create")?,
                        load_sym(handle, "dfn_process")?,
                        load_sym(handle, "dfn_reset")?,
                        load_sym(handle, "dfn_destroy")?,
                    ))
                }
            };
            match load_all() {
                Ok((create, process, reset, destroy)) => Ok(Self {
                    handle,
                    create,
                    process,
                    reset,
                    destroy,
                }),
                Err(e) => {
                    unsafe {
                        let _ = FreeLibrary(handle);
                    }
                    Err(e)
                }
            }
        }
    }

    /// Loaded DeepFilterNet 3 model instance backed by `shadowcord-dfn.dll`.
    ///
    /// Field order matters: `Drop` explicitly destroys `state` before `lib`
    /// is dropped and `FreeLibrary` runs.
    pub struct DfnInstance {
        state: *mut c_void,
        delay: usize,
        lib: DfnLib,
    }

    impl DfnInstance {
        pub fn load_and_create(
            atten_lim_db: f32,
            min_db_thresh: f32,
            max_db_erb_thresh: f32,
            max_db_df_thresh: f32,
        ) -> Result<Self, String> {
            let path = super::dfn_module_path()
                .ok_or_else(|| "shadowcord-dfn.dll is not installed".to_owned())?;
            let lib = DfnLib::load(&path)?;
            let mut delay: u32 = 1440;
            let state = unsafe {
                (lib.create)(
                    atten_lim_db,
                    min_db_thresh,
                    max_db_erb_thresh,
                    max_db_df_thresh,
                    &mut delay,
                )
            };
            if state.is_null() {
                return Err("dfn_create returned null".to_owned());
            }
            Ok(Self {
                state,
                delay: delay as usize,
                lib,
            })
        }

        pub fn delay(&self) -> usize {
            self.delay
        }

        pub fn process(
            &mut self,
            noisy: &[f32; DFN_BLOCK_LEN],
            enhanced: &mut [f32; DFN_BLOCK_LEN],
        ) -> Result<f32, ()> {
            let mut lsnr: f32 = f32::NAN;
            let rc = unsafe {
                (self.lib.process)(
                    self.state,
                    noisy.as_ptr(),
                    enhanced.as_mut_ptr(),
                    &mut lsnr,
                )
            };
            if rc == 0 { Ok(lsnr) } else { Err(()) }
        }

        pub fn reset(&mut self) {
            unsafe {
                let _ = (self.lib.reset)(self.state);
            }
        }
    }

    impl Drop for DfnInstance {
        fn drop(&mut self) {
            if !self.state.is_null() {
                unsafe {
                    (self.lib.destroy)(self.state);
                }
                self.state = std::ptr::null_mut();
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::DFN_BLOCK_LEN;

    pub struct DfnInstance;

    impl DfnInstance {
        pub fn load_and_create(_: f32, _: f32, _: f32, _: f32) -> Result<Self, String> {
            Err("DeepFilterNet optional module is supported on Windows only".to_owned())
        }

        pub fn delay(&self) -> usize {
            1440
        }

        pub fn process(
            &mut self,
            _: &[f32; DFN_BLOCK_LEN],
            _: &mut [f32; DFN_BLOCK_LEN],
        ) -> Result<f32, ()> {
            Err(())
        }

        pub fn reset(&mut self) {}
    }
}

pub use imp::DfnInstance;
