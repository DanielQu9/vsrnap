use super::{Handle, OwnedHandle, Result, last_error, wide};
use std::collections::{HashMap, HashSet};
use std::mem::{MaybeUninit, size_of, zeroed};
use std::ptr::{null, null_mut};

const GPU_COUNTER: &str = r"\GPU Engine(*)\Utilization Percentage";
const PDH_FMT_DOUBLE: u32 = 0x200;
const PDH_MORE_DATA: u32 = 0x8000_07d2;
const DXGI_ERROR_NOT_FOUND: i32 = 0x887a_0002u32 as i32;
const NVIDIA_VENDOR: u32 = 0x10de;

#[link(name = "pdh")]
unsafe extern "system" {
    fn PdhOpenQueryW(source: *const u16, user_data: usize, query: *mut Handle) -> u32;
    fn PdhAddEnglishCounterW(
        query: Handle, path: *const u16, user_data: usize, counter: *mut Handle,
    ) -> u32;
    fn PdhCollectQueryData(query: Handle) -> u32;
    fn PdhGetFormattedCounterArrayW(
        counter: Handle, format: u32, bytes: *mut u32, count: *mut u32, items: *mut CounterItem,
    ) -> u32;
    fn PdhCloseQuery(query: Handle) -> u32;
}

// PDH_FMT_COUNTERVALUE's union is represented by its double member (PDH_FMT_DOUBLE).
#[repr(C)]
struct CounterItem {
    name: *const u16,
    status: u32,
    value: f64,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> Handle;
    fn Process32FirstW(snapshot: Handle, entry: *mut ProcessEntry) -> i32;
    fn Process32NextW(snapshot: Handle, entry: *mut ProcessEntry) -> i32;
    fn GetLastError() -> u32;
}

#[repr(C)]
struct ProcessEntry {
    size: u32,
    usage: u32,
    pid: u32,
    default_heap: usize,
    module_id: u32,
    threads: u32,
    parent_pid: u32,
    base_priority: i32,
    flags: u32,
    executable: [u16; 260],
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[repr(C)]
struct Luid {
    low: u32,
    high: u32,
}

#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

const IDXGI_FACTORY1: Guid = Guid(
    0x770aae78, 0xf26f, 0x4dba, [0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87],
);

#[repr(C)]
struct AdapterDesc1 {
    description: [u16; 128],
    vendor: u32,
    device: u32,
    subsystem: u32,
    revision: u32,
    dedicated_video_memory: usize,
    dedicated_system_memory: usize,
    shared_system_memory: usize,
    luid: Luid,
    flags: u32,
}

const _: () = {
    assert!(size_of::<CounterItem>() == 24);
    assert!(size_of::<ProcessEntry>() == 568);
    assert!(size_of::<AdapterDesc1>() == 312);
};

#[link(name = "dxgi")]
unsafe extern "system" {
    fn CreateDXGIFactory1(iid: *const Guid, factory: *mut Handle) -> i32;
}

// Vtable prefixes from dxgi.h. Unused slots represent inherited methods.
type ComMethod = unsafe extern "system" fn();

#[repr(C)]
struct DxgiObjectVtable {
    query_interface: ComMethod,
    add_ref: ComMethod,
    release: unsafe extern "system" fn(Handle) -> u32,
    object_methods: [ComMethod; 4],
}

#[repr(C)]
struct FactoryVtable {
    base: DxgiObjectVtable,
    factory_methods: [ComMethod; 5],
    enum_adapters1: unsafe extern "system" fn(Handle, u32, *mut Handle) -> i32,
}

#[repr(C)]
struct AdapterVtable {
    base: DxgiObjectVtable,
    adapter_methods: [ComMethod; 3],
    get_desc1: unsafe extern "system" fn(Handle, *mut AdapterDesc1) -> i32,
}

struct ComObject(Handle);

impl Drop for ComObject {
    fn drop(&mut self) {
        // Both interfaces derive from IUnknown and use its third slot for Release.
        let vtable = unsafe { *self.0.cast::<*const DxgiObjectVtable>() };
        unsafe { ((*vtable).release)(self.0) };
    }
}

fn nvidia_adapters() -> Result<HashSet<Luid>> {
    let mut factory = null_mut();
    let status = unsafe { CreateDXGIFactory1(&IDXGI_FACTORY1, &mut factory) };
    if status < 0 || factory.is_null() {
        return Err(format!("CreateDXGIFactory1 returned {status:#010x}."));
    }
    let factory = ComObject(factory);
    let vtable = unsafe { *factory.0.cast::<*const FactoryVtable>() };
    let mut adapters = HashSet::new();
    for index in 0.. {
        let mut adapter = null_mut();
        let status = unsafe { ((*vtable).enum_adapters1)(factory.0, index, &mut adapter) };
        if status == DXGI_ERROR_NOT_FOUND {
            break;
        }
        if status < 0 || adapter.is_null() {
            return Err(format!("IDXGIFactory1::EnumAdapters1 returned {status:#010x}."));
        }
        let adapter = ComObject(adapter);
        let vtable = unsafe { *adapter.0.cast::<*const AdapterVtable>() };
        let mut desc = MaybeUninit::<AdapterDesc1>::uninit();
        let status = unsafe { ((*vtable).get_desc1)(adapter.0, desc.as_mut_ptr()) };
        if status < 0 {
            return Err(format!("IDXGIAdapter1::GetDesc1 returned {status:#010x}."));
        }
        let desc = unsafe { desc.assume_init() };
        if desc.vendor == NVIDIA_VENDOR {
            adapters.insert(desc.luid);
        }
    }
    if adapters.is_empty() {
        return Err("DXGI found no NVIDIA adapters.".into());
    }
    Ok(adapters)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Engine {
    adapter: Luid,
    physical: u32,
    node: u32,
}

fn parse_instance(name: &str) -> Option<(u32, Engine)> {
    let mut fields = name.split('_');
    let hex = |value: &str| u32::from_str_radix(value.strip_prefix("0x")?, 16).ok();
    if fields.next()? != "pid" {
        return None;
    }
    let pid = fields.next()?.parse().ok()?;
    if fields.next()? != "luid" {
        return None;
    }
    let high = hex(fields.next()?)?;
    let low = hex(fields.next()?)?;
    if fields.next()? != "phys" {
        return None;
    }
    let physical = fields.next()?.parse().ok()?;
    if fields.next()? != "eng" {
        return None;
    }
    let node = fields.next()?.parse().ok()?;
    Some((pid, Engine { adapter: Luid { low, high }, physical, node }))
}

struct Query(Handle);

impl Drop for Query {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.0) };
    }
}

pub struct Monitor {
    query: Query,
    counter: Handle,
    adapters: HashSet<Luid>,
    allowlist: HashSet<String>,
    buffer: Vec<u64>,
}

impl Monitor {
    pub fn open(allowlist: HashSet<String>) -> Result<Self> {
        let adapters = nvidia_adapters()?;
        let mut query = null_mut();
        pdh_status("PdhOpenQueryW", unsafe { PdhOpenQueryW(null(), 0, &mut query) })?;
        let query = Query(query);
        let mut counter = null_mut();
        pdh_status("PdhAddEnglishCounterW (GPU Engine)", unsafe {
            PdhAddEnglishCounterW(query.0, wide(GPU_COUNTER).as_ptr(), 0, &mut counter)
        })?;
        let monitor = Self { query, counter, adapters, allowlist, buffer: Vec::new() };
        // Rate counters need a previous collection before they can report utilization.
        monitor.collect()?;
        Ok(monitor)
    }

    fn collect(&self) -> Result<()> {
        pdh_status("PdhCollectQueryData", unsafe { PdhCollectQueryData(self.query.0) })
    }

    pub fn sample(&mut self) -> Result<f64> {
        self.collect()?;
        let excluded = excluded_pids(&self.allowlist)?;
        let (count, used_bytes) = self.format_counters()?;
        let items = unsafe {
            std::slice::from_raw_parts(self.buffer.as_ptr().cast::<CounterItem>(), count)
        };
        let mut engines = HashMap::<Engine, f64>::new();
        let mut valid_rows = 0;
        let mut nvidia_rows = 0;
        let mut valid_nvidia_rows = 0;
        for row in items {
            let name = self.instance_name(row, count, used_bytes)?;
            let Some((pid, engine)) = parse_instance(&name) else {
                continue;
            };
            let nvidia = self.adapters.contains(&engine.adapter);
            nvidia_rows += usize::from(nvidia);
            // PDH_CSTATUS_VALID_DATA and PDH_CSTATUS_NEW_DATA are both usable.
            if row.status > 1 || !row.value.is_finite() || row.value < 0.0 {
                continue;
            }
            valid_rows += 1;
            if nvidia {
                valid_nvidia_rows += 1;
                if !excluded.contains(&pid) {
                    *engines.entry(engine).or_default() += row.value;
                }
            }
        }
        if valid_rows == 0 || (nvidia_rows > 0 && valid_nvidia_rows == 0) {
            return Err("No usable GPU Engine utilization data.".into());
        }
        // Processes share an engine. Sum within each engine and choose the busiest engine.
        Ok(engines.into_values().fold(0.0, f64::max).min(100.0))
    }

    fn format_counters(&mut self) -> Result<(usize, usize)> {
        // PDH only guarantees an accurate required size when called with a zero-size buffer.
        let mut bytes = 0;
        let mut count = 0;
        let status = unsafe {
            PdhGetFormattedCounterArrayW(
                self.counter, PDH_FMT_DOUBLE, &mut bytes, &mut count, null_mut(),
            )
        };
        if status != PDH_MORE_DATA {
            pdh_status("Size GPU Engine counter array", status)?;
        }
        if bytes == 0 {
            return Err("PDH returned an empty GPU Engine counter array.".into());
        }
        let allocated_bytes = bytes as usize;
        self.buffer.resize(allocated_bytes.div_ceil(size_of::<u64>()), 0);
        pdh_status("Read GPU Engine counter array", unsafe {
            PdhGetFormattedCounterArrayW(
                self.counter, PDH_FMT_DOUBLE, &mut bytes, &mut count, self.buffer.as_mut_ptr().cast(),
            )
        })?;
        let used_bytes = bytes as usize;
        let count = count as usize;
        if used_bytes > allocated_bytes || count > used_bytes / size_of::<CounterItem>() {
            return Err("PDH GPU Engine item count exceeds its buffer.".into());
        }
        Ok((count, used_bytes))
    }

    fn instance_name(&self, row: &CounterItem, count: usize, used_bytes: usize) -> Result<String> {
        let base = self.buffer.as_ptr() as usize;
        let end = base + used_bytes;
        let start = row.name as usize;
        if start < base + count * size_of::<CounterItem>() || start >= end || start % 2 != 0 {
            return Err("PDH GPU Engine instance name is outside its buffer.".into());
        }
        let name = unsafe { std::slice::from_raw_parts(row.name, (end - start) / 2) };
        let terminator = name.iter().position(|&unit| unit == 0)
            .ok_or("PDH GPU Engine instance name is unterminated.")?;
        Ok(String::from_utf16_lossy(&name[..terminator]))
    }
}

fn excluded_pids(allowlist: &HashSet<String>) -> Result<HashSet<u32>> {
    let mut excluded = HashSet::new();
    if allowlist.is_empty() {
        return Ok(excluded);
    }
    let snapshot = unsafe { CreateToolhelp32Snapshot(0x0000_0002, 0) }; // TH32CS_SNAPPROCESS
    if snapshot == (-1isize as Handle) {
        return Err(last_error("CreateToolhelp32Snapshot"));
    }
    let snapshot = OwnedHandle(snapshot);
    let mut entry: ProcessEntry = unsafe { zeroed() };
    entry.size = size_of::<ProcessEntry>() as u32;
    if unsafe { Process32FirstW(snapshot.0, &mut entry) } == 0 {
        return Err(last_error("Process32FirstW"));
    }
    loop {
        let name = entry.executable.split(|&unit| unit == 0).next().unwrap_or_default();
        if allowlist.contains(&String::from_utf16_lossy(name).to_lowercase()) {
            excluded.insert(entry.pid);
        }
        if unsafe { Process32NextW(snapshot.0, &mut entry) } == 0 {
            if unsafe { GetLastError() } == 18 { // ERROR_NO_MORE_FILES
                return Ok(excluded);
            }
            return Err(last_error("Process32NextW"));
        }
    }
}

fn pdh_status(operation: &str, status: u32) -> Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(format!("{operation} returned {status:#010x}."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gpu_engine_identity_with_multiword_suffix() {
        let (pid, engine) = parse_instance(
            "pid_86_luid_0xffffffff_0x00007abc_phys_2_eng_3_engtype_Compute_0#1",
        ).unwrap();
        assert_eq!(pid, 86);
        assert_eq!(engine.adapter.high, u32::MAX);
        assert_eq!(engine.adapter.low, 0x7abc);
        assert_eq!(engine.physical, 2);
        assert_eq!(engine.node, 3);
        assert!(parse_instance("pid_86_luid_broken").is_none());
    }
}
