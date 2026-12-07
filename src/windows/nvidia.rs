use super::{Handle, Result, last_error, wide};
use std::ffi::{CStr, c_char};
use std::io;
use std::mem::size_of_val;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};

const DLL: &str = r"C:\Program Files\NVIDIA Corporation\NVIDIA App\NvCpl\NvCpl.dll";
const QUALITY: usize = 0x317;
const PRIORITY: usize = 0x32F;
const FLAGS: usize = 0x330;
const DISPLAY_CLASS: &str =
    r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
const HKLM: Handle = 0x8000_0002u32 as i32 as isize as Handle;
const ERROR_FILE_NOT_FOUND: i32 = 2;
const ERROR_NO_MORE_ITEMS: i32 = 259;
const RRF_RT_REG_SZ: u32 = 0x02;
const RRF_RT_REG_DWORD: u32 = 0x10;
const RRF_RT_ANY: u32 = 0xffff;
static INIT_CALLED: AtomicBool = AtomicBool::new(false);

// ABI and setting mappings verified by Alex-D-Green/VsrSwitcher (MIT).
type CplCall = unsafe extern "C" fn(usize, *mut u64, usize, *mut u64) -> i32;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryExW(path: *const u16, file: Handle, flags: u32) -> Handle;
    fn FreeLibrary(module: Handle) -> i32;
    fn GetProcAddress(module: Handle, name: *const c_char)
        -> Option<unsafe extern "system" fn() -> isize>;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegOpenKeyExW(root: Handle, subkey: *const u16, options: u32, access: u32, key: *mut Handle)
        -> i32;
    fn RegCloseKey(key: Handle) -> i32;
    fn RegEnumKeyExW(
        key: Handle,
        index: u32,
        name: *mut u16,
        name_len: *mut u32,
        reserved: *mut u32,
        class: *mut u16,
        class_len: *mut u32,
        last_write: Handle,
    ) -> i32;
    fn RegGetValueW(
        key: Handle,
        subkey: *const u16,
        value: *const u16,
        flags: u32,
        value_type: *mut u32,
        data: Handle,
        bytes: *mut u32,
    ) -> i32;
}

pub struct LiveState {
    pub quality: u32,
    pub priority: u32,
    pub flags: u32,
    pub adapter: String,
}

pub struct NvCpl {
    get: CplCall,
    set: CplCall,
    // NVIDIA can keep a thread inside the module after Init. Keep it loaded until process exit.
    _module: Handle,
}

impl NvCpl {
    pub fn open() -> Result<Self> {
        if INIT_CALLED.load(Ordering::Relaxed) {
            return Err("NvCplApiInit was already called in this process.".into());
        }
        // LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32
        let module = unsafe { LoadLibraryExW(wide(DLL).as_ptr(), null_mut(), 0x100 | 0x800) };
        if module.is_null() {
            return Err(last_error(DLL));
        }
        let exports = (|| {
            Ok((
                export(module, c"NvCplApiInit")?,
                export(module, c"NvCplApiGetSetting")?,
                export(module, c"NvCplApiSetSetting")?,
            ))
        })();
        let (init, get, set) = match exports {
            Ok(exports) => exports,
            Err(error) => {
                unsafe { FreeLibrary(module) };
                return Err(error);
            }
        };
        if INIT_CALLED.swap(true, Ordering::Relaxed) {
            unsafe { FreeLibrary(module) };
            return Err("NvCplApiInit was already called in this process.".into());
        }
        let status = unsafe { init(0, null_mut(), 0, null_mut()) };
        if status != 0 {
            return Err(format!("NvCplApiInit returned {status}."));
        }
        Ok(Self { get, set, _module: module })
    }

    fn read(&mut self, id: usize) -> Result<u32> {
        let mut target = [0u64; 16];
        let mut data = [0u64; 16];
        let status = unsafe { (self.get)(1, target.as_mut_ptr(), id, data.as_mut_ptr()) };
        if status != 0 {
            return Err(format!("NvCplApiGetSetting({id:#x}) returned {status}."));
        }
        Ok(data[0] as u32)
    }

    pub fn check(&mut self) -> Result<LiveState> {
        if self.read(0xffff).is_ok() {
            return Err("NvCpl accepted an invalid setting ID.".into());
        }
        let quality = self.read(QUALITY)?;
        let priority = self.read(PRIORITY)?;
        let flags = self.read(FLAGS)?;
        if quality > 5 || priority > 2 {
            return Err(format!("Unexpected NvCpl values (VSR {quality}, GPU priority {priority})."));
        }
        let adapter = verified_adapter(quality, priority, flags)?;
        Ok(LiveState { quality, priority, flags, adapter })
    }

    pub fn set_quality(&mut self, quality: u32) -> Result<()> {
        if quality > 5 {
            return Err(format!("Invalid VSR quality {quality}."));
        }
        let mut target = [0u64; 16];
        let mut data = [0u64; 16];
        data[0] = quality.into();
        let status = unsafe { (self.set)(1, target.as_mut_ptr(), QUALITY, data.as_mut_ptr()) };
        let readback = self.read(QUALITY);
        match (status, readback) {
            (0, Ok(value)) if value == quality => Ok(()),
            (status, Ok(value)) => Err(format!(
                "VSR write {quality} returned {status}, readback returned {value}."
            )),
            (status, Err(error)) => Err(format!(
                "VSR write {quality} returned {status}, readback failed ({error})."
            )),
        }
    }
}

fn export(module: Handle, name: &CStr) -> Result<CplCall> {
    let address = unsafe { GetProcAddress(module, name.as_ptr()) }
        .ok_or_else(|| format!("NvCpl.dll is missing {}.", name.to_string_lossy()))?;
    // The named exports share the same four-argument ABI on x64 Windows.
    Ok(unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, CplCall>(address) })
}

struct RegistryKey(Handle);

impl Drop for RegistryKey {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

fn registry_error(operation: &str, status: i32) -> String {
    format!("{operation}: {}", io::Error::from_raw_os_error(status))
}

fn verified_adapter(quality: u32, priority: u32, flags: u32) -> Result<String> {
    let mut key = null_mut();
    // KEY_QUERY_VALUE | KEY_ENUMERATE_SUB_KEYS
    let status = unsafe { RegOpenKeyExW(HKLM, wide(DISPLAY_CLASS).as_ptr(), 0, 0x09, &mut key) };
    if status != 0 {
        return Err(registry_error("Open display class registry key", status));
    }
    let key = RegistryKey(key);
    for index in 0.. {
        let mut name = [0u16; 256];
        let mut len = name.len() as u32;
        let status = unsafe {
            RegEnumKeyExW(
                key.0, index, name.as_mut_ptr(), &mut len, null_mut(), null_mut(), null_mut(),
                null_mut(),
            )
        };
        match status {
            0 => {}
            ERROR_NO_MORE_ITEMS => break,
            status => return Err(registry_error("Enumerate display class registry keys", status)),
        }
        let name = String::from_utf16_lossy(&name[..len as usize]);
        if name.len() != 4 || !name.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        let subkey = wide(&name);
        if !read_string(key.0, &subkey, "MatchingDeviceId")
            .is_some_and(|id| id.to_ascii_lowercase().starts_with(r"pci\ven_10de"))
            && !read_string(key.0, &subkey, "ProviderName")
                .is_some_and(|provider| provider.to_ascii_lowercase().contains("nvidia"))
        {
            continue;
        }

        let stored_quality = read_dword(key.0, &subkey, "_User_Global_VAL_SuperResolution")?;
        let stored_priority = read_dword(key.0, &subkey, "_User_Global_VAL_SuperResolution_Auto")?;
        let stored_flags = read_dword(key.0, &subkey, "_User_Global_VAL_RTXVideoFlags")?;
        let supports_vsr = stored_quality.is_some()
            || stored_flags.is_some()
            || registry_value_exists(key.0, &subkey, "_User_Global_DAT_SuperResolution");
        if supports_vsr
            && stored_quality.unwrap_or(0) == quality
            && stored_priority.is_none_or(|value| value == priority)
            && stored_flags.unwrap_or(0) == flags
        {
            return Ok(name);
        }
    }
    Err(format!(
        "No NVIDIA display registry key verified live VSR={quality}, priority={priority}, flags={flags:#010x}."
    ))
}

fn read_dword(key: Handle, subkey: &[u16], name: &str) -> Result<Option<u32>> {
    let mut value = 0u32;
    let mut len = 4u32;
    let status = unsafe {
        RegGetValueW(
            key, subkey.as_ptr(), wide(name).as_ptr(), RRF_RT_REG_DWORD, null_mut(),
            (&mut value as *mut u32).cast(), &mut len,
        )
    };
    match status {
        0 => Ok(Some(value)),
        ERROR_FILE_NOT_FOUND => Ok(None),
        status => Err(registry_error(name, status)),
    }
}

fn registry_value_exists(key: Handle, subkey: &[u16], name: &str) -> bool {
    let mut len = 0u32;
    let status = unsafe {
        RegGetValueW(
            key, subkey.as_ptr(), wide(name).as_ptr(), RRF_RT_ANY, null_mut(), null_mut(),
            &mut len,
        )
    };
    status == 0
}

fn read_string(key: Handle, subkey: &[u16], name: &str) -> Option<String> {
    let mut buffer = [0u16; 512];
    let mut len = size_of_val(&buffer) as u32;
    let status = unsafe {
        RegGetValueW(
            key, subkey.as_ptr(), wide(name).as_ptr(), RRF_RT_REG_SZ, null_mut(),
            buffer.as_mut_ptr().cast(), &mut len,
        )
    };
    if status != 0 {
        return None;
    }
    buffer.split(|&unit| unit == 0).next().map(String::from_utf16_lossy)
}
