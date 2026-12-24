// SPDX-License-Identifier: GPL-3.0-or-later
//
// macOS "Start at Login" via `SMAppService.mainAppService()` (macOS 13+).
// Reading status directly from `SMAppService` ensures the UI stays in sync if
// the user toggles Walkie inside System Settings -> General -> Login Items.

use std::sync::{Condvar, Mutex};
use std::time::Duration;

use objc2::msg_send;
use objc2::rc::Retained;
use objc2_foundation::{NSAppleEventDescriptor, NSAppleEventManager};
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

const KAE_OPEN_APPLICATION: u32 = u32::from_be_bytes(*b"oapp");
const KEY_AE_PROP_DATA: u32 = u32::from_be_bytes(*b"prdt");
const KEY_AE_LAUNCHED_AS_LOG_IN_ITEM: u32 = u32::from_be_bytes(*b"lgit");

static LAUNCH: (Mutex<Option<bool>>, Condvar) = (Mutex::new(None), Condvar::new());

fn is_login_launch(event: &NSAppleEventDescriptor) -> bool {
    // objc2-foundation only binds these two with its `objc2-core-services` feature.
    let id: u32 = unsafe { msg_send![event, eventID] };
    let kind: Option<Retained<NSAppleEventDescriptor>> =
        unsafe { msg_send![event, paramDescriptorForKeyword: KEY_AE_PROP_DATA] };
    id == KAE_OPEN_APPLICATION
        && kind.is_some_and(|kind| kind.enumCodeValue() == KEY_AE_LAUNCHED_AS_LOG_IN_ITEM)
}

/// Record how macOS launched us. Only valid inside `applicationDidFinishLaunching:`,
/// while the "open application" Apple event is still the current one.
pub fn note_launch() {
    let login = NSAppleEventManager::sharedAppleEventManager()
        .currentAppleEvent()
        .is_some_and(|event| is_login_launch(&event));
    if let Ok(mut launch) = LAUNCH.0.lock() {
        *launch = Some(login);
    }
    LAUNCH.1.notify_all();
}

/// Whether macOS started Walkie as a login item (`SMAppService` passes no
/// arguments). Waits for `note_launch`, so never call it on the main thread; if
/// launching takes too long it counts as an ordinary launch.
pub fn launched_at_login() -> bool {
    let Ok(launch) = LAUNCH.0.lock() else { return false };
    LAUNCH
        .1
        .wait_timeout_while(launch, Duration::from_secs(3), |launch| launch.is_none())
        .is_ok_and(|(launch, _)| *launch == Some(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_login_item_open_event_counts_as_a_login_launch() {
        let event = |id: &[u8; 4], kind: Option<&[u8; 4]>| {
            let event: Retained<NSAppleEventDescriptor> = unsafe {
                msg_send![
                    objc2::class!(NSAppleEventDescriptor),
                    appleEventWithEventClass: u32::from_be_bytes(*b"aevt"),
                    eventID: u32::from_be_bytes(*id),
                    targetDescriptor: None::<&NSAppleEventDescriptor>,
                    returnID: -1i16,
                    transactionID: 0i32,
                ]
            };
            if let Some(kind) = kind {
                let kind = NSAppleEventDescriptor::descriptorWithEnumCode(u32::from_be_bytes(*kind));
                let _: () = unsafe {
                    msg_send![&*event, setParamDescriptor: &*kind, forKeyword: KEY_AE_PROP_DATA]
                };
            }
            event
        };
        assert!(is_login_launch(&event(b"oapp", Some(b"lgit"))));
        assert!(!is_login_launch(&event(b"oapp", None)));
        assert!(!is_login_launch(&event(b"oapp", Some(b"svit"))));
        assert!(!is_login_launch(&event(b"rapp", Some(b"lgit"))));
    }
}
