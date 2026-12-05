//! The few IOKit calls the sampler needs, and an owner for IOKit object handles.

use std::ffi::{CStr, c_char};
use std::ptr::{self, NonNull};

use objc2_core_foundation::{CFDictionary, CFMutableDictionary, CFRetained, CFString, CFType};

/// `kIORegistryIterateRecursively | kIORegistryIterateParents`.
const SEARCH_PARENTS: u32 = 1 | 2;
/// `kIOMainPortDefault`: lets IOKit pick the main port.
const MAIN_PORT_DEFAULT: u32 = 0;

unsafe extern "C" {
    /// The task's own port, which `mach_task_self()` reads in C.
    static mach_task_self_: u32;
}

/// This task's Mach port.
pub fn task_self() -> u32 {
    // SAFETY: set by the kernel at launch and never written after.
    unsafe { mach_task_self_ }
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> *mut CFMutableDictionary;
    /// Consumes one reference to `matching`.
    fn IOServiceGetMatchingServices(main_port: u32, matching: *mut CFMutableDictionary, iterator: *mut u32) -> i32;
    fn IOIteratorNext(iterator: u32) -> u32;
    fn IOObjectRelease(object: u32) -> i32;
    fn IORegistryEntrySearchCFProperty(
        entry: u32,
        plane: *const c_char,
        key: &CFString,
        allocator: *const CFType,
        options: u32,
    ) -> *mut CFType;
    fn IORegistryEntryGetName(entry: u32, name: *mut c_char) -> i32;
    fn IORegistryEntryGetRegistryEntryID(entry: u32, id: *mut u64) -> i32;
    fn IORegistryEntryCreateCFProperty(
        entry: u32,
        key: &CFString,
        allocator: *const CFType,
        options: u32,
    ) -> *mut CFType;
}

/// An IOKit object handle (`io_object_t`), released on drop.
#[derive(Debug)]
pub struct IoObject(u32);

impl Drop for IoObject {
    fn drop(&mut self) {
        // SAFETY: the handle came from IOKit and this is its only owner.
        unsafe { IOObjectRelease(self.0) };
    }
}

impl IoObject {
    /// Every registered service of IOKit class `class`.
    pub fn services(class: &CStr) -> Vec<Self> {
        let mut iterator = 0;
        // SAFETY: `class` is a NUL-terminated string; IOServiceGetMatchingServices consumes the
        // matching dictionary, null or not, and fills `iterator` on success.
        let result = unsafe {
            let matching = IOServiceMatching(class.as_ptr());
            IOServiceGetMatchingServices(MAIN_PORT_DEFAULT, matching, &raw mut iterator)
        };
        if result != 0 {
            return Vec::new();
        }
        let iterator = Self(iterator);
        // SAFETY: `iterator` is a live iterator handle; each object it returns is ours to release.
        std::iter::from_fn(|| match unsafe { IOIteratorNext(iterator.0) } {
            0 => None,
            object => Some(Self(object)),
        })
        .collect()
    }

    /// The raw handle, for IOKit calls this module doesn't wrap.
    pub fn raw(&self) -> u32 {
        self.0
    }

    /// The entry's name in the registry.
    pub fn name(&self) -> Option<String> {
        // `io_name_t` is 128 bytes.
        let mut name = [0 as c_char; 128];
        // SAFETY: `self.0` is a live registry entry and `name` holds an `io_name_t`.
        if unsafe { IORegistryEntryGetName(self.0, name.as_mut_ptr()) } != 0 {
            return None;
        }
        // SAFETY: IOKit wrote a NUL-terminated string into `name`.
        Some(unsafe { CStr::from_ptr(name.as_ptr()) }.to_string_lossy().into_owned())
    }

    /// The entry's registry ID, unique for the system's uptime.
    pub fn registry_id(&self) -> Option<u64> {
        let mut id = 0;
        // SAFETY: `self.0` is a live registry entry and `id` a valid out-pointer.
        (unsafe { IORegistryEntryGetRegistryEntryID(self.0, &raw mut id) } == 0).then_some(id)
    }

    /// One property of the entry, or None when it has none by that name.
    pub fn property(&self, key: &CFString) -> Option<CFRetained<CFType>> {
        // SAFETY: `self.0` is a live registry entry; a null allocator means the default one.
        let value = unsafe { IORegistryEntryCreateCFProperty(self.0, key, ptr::null(), 0) };
        // SAFETY: the Create rule hands us one reference to a non-null result.
        NonNull::new(value).map(|value| unsafe { CFRetained::from_raw(value) })
    }

    /// Whether this storage driver belongs to a mounted disk image: some parent's `Device
    /// Characteristics` names the product "Disk Image".
    pub fn on_disk_image(&self) -> bool {
        let key = CFString::from_static_str("Device Characteristics");
        // SAFETY: a live entry, a NUL-terminated plane name, the default allocator.
        let found = unsafe {
            IORegistryEntrySearchCFProperty(self.0, c"IOService".as_ptr(), &key, ptr::null(), SEARCH_PARENTS)
        };
        // SAFETY: the Create rule hands us one reference to a non-null result.
        let Some(found) = NonNull::new(found).map(|f| unsafe { CFRetained::from_raw(f) }) else {
            return false;
        };
        let Ok(characteristics) = found.downcast::<CFDictionary>() else {
            return false;
        };
        // SAFETY: Device Characteristics is keyed by strings.
        let characteristics: CFRetained<CFDictionary<CFString, CFType>> =
            unsafe { CFRetained::cast_unchecked(characteristics) };
        let product = characteristics.get(&CFString::from_static_str("Product Name"));
        product
            .and_then(|p| p.downcast::<CFString>().ok())
            .is_some_and(|p| p.to_string() == "Disk Image")
    }
}
