// SPDX-License-Identifier: GPL-3.0-or-later
//
// macOS "Start at Login" via `SMAppService.mainAppService()` (macOS 13+).
// Reading status directly from `SMAppService` ensures the UI stays in sync if
// the user toggles Walkie inside System Settings -> General -> Login Items.

use objc2_service_management::{SMAppService, SMAppServiceStatus};

pub fn is_enabled() -> bool {
    let service = unsafe { SMAppService::mainAppService() };
    let status = unsafe { service.status() };
    status == SMAppServiceStatus::Enabled
}

pub fn set(enabled: bool) -> Result<bool, String> {
    let service = unsafe { SMAppService::mainAppService() };
    let res = if enabled {
        unsafe { service.registerAndReturnError() }
    } else {
        unsafe { service.unregisterAndReturnError() }
    };
    res.map_err(|e| {
        format!(
            "Start at Login requires running Walkie from Walkie.app ({})",
            e.localizedDescription()
        )
    })?;
    Ok(is_enabled())
}
