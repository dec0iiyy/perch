//! Launch at login through SMAppService; works only from an .app bundle.

use objc2_service_management::{SMAppService, SMAppServiceStatus};

/// Whether we run from inside an .app bundle, where SMAppService can register us.
pub fn is_bundled() -> bool {
    std::env::current_exe().is_ok_and(|p| p.to_string_lossy().contains(".app/Contents/MacOS/"))
}

pub fn is_enabled() -> bool {
    // SAFETY: plain ObjC calls with no preconditions inside an app process.
    unsafe { SMAppService::mainAppService().status() == SMAppServiceStatus::Enabled }
}

/// Registers or unregisters the login item; returns the state it ended up in.
pub fn set_enabled(enable: bool) -> Result<bool, String> {
    // SAFETY: as above.
    let service = unsafe { SMAppService::mainAppService() };
    // SAFETY: as above.
    let result = unsafe {
        if enable { service.registerAndReturnError() } else { service.unregisterAndReturnError() }
    };
    result.map(|()| enable).map_err(|e| e.localizedDescription().to_string())
}
