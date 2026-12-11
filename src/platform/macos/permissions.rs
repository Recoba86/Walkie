// SPDX-License-Identifier: GPL-3.0-or-later
//
// macOS TCC permissions: Microphone (`AVCaptureDevice`) and Accessibility
// (`AXIsProcessTrustedWithOptions`), plus one-click deep links to System Settings.

use block2::RcBlock;
use objc2::runtime::Bool;
use objc2_app_kit::NSWorkspace;
use objc2_application_services::{AXIsProcessTrusted, AXIsProcessTrustedWithOptions};
use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
use objc2_core_foundation::{CFBoolean, CFDictionary, CFString};
use objc2_foundation::{NSString, NSURL};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MicStatus {
    Authorized,
    NotDetermined,
    Denied,
    Restricted,
}

impl MicStatus {
    pub fn label(self) -> &'static str {
        match self {
            MicStatus::Authorized => "Granted",
            MicStatus::NotDetermined => "Not requested yet",
            MicStatus::Denied => "Denied — open System Settings",
            MicStatus::Restricted => "Restricted by system policy",
        }
    }
}

pub fn microphone_status() -> MicStatus {
    let Some(media) = (unsafe { AVMediaTypeAudio }) else {
        return MicStatus::NotDetermined;
    };
    let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(media) };
    if status == AVAuthorizationStatus::Authorized {
        MicStatus::Authorized
    } else if status == AVAuthorizationStatus::Denied {
        MicStatus::Denied
    } else if status == AVAuthorizationStatus::Restricted {
        MicStatus::Restricted
    } else {
        MicStatus::NotDetermined
    }
}

/// Request macOS microphone permission asynchronously via `AVCaptureDevice`.
pub fn request_microphone(on_done: impl Fn(bool) + Send + 'static) {
    let Some(media) = (unsafe { AVMediaTypeAudio }) else {
        on_done(false);
        return;
    };
    let block = RcBlock::new(move |granted: Bool| {
        on_done(granted.as_bool());
    });
    unsafe {
        AVCaptureDevice::requestAccessForMediaType_completionHandler(media, &block);
    }
}

/// Check Accessibility trust (required for `CGEventTap` global shortcut and
/// `CGEventPostToPid` / `AXUIElement` text injection). Pass `prompt = true` to
/// trigger macOS's native Accessibility prompt once.
pub fn accessibility_trusted(prompt: bool) -> bool {
    if !prompt {
        return unsafe { AXIsProcessTrusted() };
    }
    let key = CFString::from_static_str("AXTrustedCheckOptionPrompt");
    let val = CFBoolean::new(true);
    let keys: [&CFString; 1] = [&*key];
    let vals: [&CFBoolean; 1] = [&*val];
    let dict = CFDictionary::from_slices(&keys, &vals);
    unsafe { AXIsProcessTrustedWithOptions(Some(dict.as_opaque())) }
}

/// Open the macOS System Settings pane for Microphone privacy.
pub fn open_microphone_settings() {
    open_url("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone");
}

/// Open the macOS System Settings pane for Accessibility privacy.
pub fn open_accessibility_settings() {
    open_url("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility");
}

fn open_url(url_str: &str) {
    let ns_str = NSString::from_str(url_str);
    if let Some(url) = NSURL::URLWithString(&ns_str) {
        let ws = NSWorkspace::sharedWorkspace();
        ws.openURL(&url);
    }
}

/// Human-readable summary if any required permission is missing.
pub fn missing_summary() -> Option<String> {
    let mic_ok = microphone_status() == MicStatus::Authorized;
    let ax_ok = accessibility_trusted(false);
    match (mic_ok, ax_ok) {
        (true, true) => None,
        (false, false) => Some(String::from(
            "Grant Microphone and Accessibility access in Settings to dictate globally.",
        )),
        (false, true) => {
            Some(String::from("Grant Microphone access in Settings so Walkie can hear you."))
        }
        (true, false) => Some(String::from(
            "Grant Accessibility access in Settings for global shortcuts and typing.",
        )),
    }
}
