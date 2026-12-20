//! The native Launcher owns macOS consent. Run these requests on a worker
//! thread. Screen Recording and runtime setup remain connector responsibilities.

use serde_json::Value;

#[cfg(target_os = "macos")]
pub fn handle(action: &str, payload: &Value) -> Result<Value, String> {
    objc2::rc::autoreleasepool(|_| match action {
        "accessibilityTrusted" => Ok(Value::Bool(macos::accessibility_trusted(
            payload["prompt"].as_bool().unwrap_or(false),
        ))),
        "microphoneStatus" => Ok(Value::from(macos::microphone_status())),
        "requestMicrophone" => macos::request_microphone().map(Value::Bool),
        _ => Err("Unknown macOS permission request".into()),
    })
}

#[cfg(not(target_os = "macos"))]
pub fn handle(_action: &str, _payload: &Value) -> Result<Value, String> {
    Err("macOS permissions are unavailable on this platform".into())
}

#[cfg(target_os = "macos")]
mod macos {
    use std::{sync::mpsc, time::Duration};

    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_application_services::{
        AXIsProcessTrusted, AXIsProcessTrustedWithOptions, kAXTrustedCheckOptionPrompt,
    };
    use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
    use objc2_core_foundation::{CFBoolean, CFDictionary};
    use objc2_foundation::{NSBundle, NSString, ns_string};

    pub fn accessibility_trusted(prompt: bool) -> bool {
        if !prompt {
            // SAFETY: A query with no arguments never requests permission.
            return unsafe { AXIsProcessTrusted() };
        }
        // SAFETY: The only entry has the documented CFString key and
        // CFBoolean value. The dictionary stays alive for the entire call.
        unsafe {
            let options =
                CFDictionary::from_slices(&[kAXTrustedCheckOptionPrompt], &[CFBoolean::new(true)]);
            AXIsProcessTrustedWithOptions(Some(options.as_opaque()))
        }
    }

    pub fn microphone_status() -> &'static str {
        // SAFETY: AVFoundation accepts its own audio constant for this query.
        let Some(audio) = (unsafe { AVMediaTypeAudio }) else {
            return "unknown";
        };
        match unsafe { AVCaptureDevice::authorizationStatusForMediaType(audio) } {
            AVAuthorizationStatus::NotDetermined => "not-determined",
            AVAuthorizationStatus::Restricted => "restricted",
            AVAuthorizationStatus::Denied => "denied",
            AVAuthorizationStatus::Authorized => "granted",
            _ => "unknown",
        }
    }

    pub fn request_microphone() -> Result<bool, String> {
        match microphone_status() {
            "granted" => return Ok(true),
            "not-determined" => {}
            _ => return Ok(false),
        }

        // macOS terminates a process that requests microphone access without
        // a usage description. A standalone development executable may lack it.
        let description = NSBundle::mainBundle()
            .objectForInfoDictionaryKey(ns_string!("NSMicrophoneUsageDescription"));
        if description
            .as_ref()
            .and_then(|value| value.downcast_ref::<NSString>())
            .is_none_or(|value| value.is_empty())
        {
            return Err("Open the Launcher app bundle to request microphone access.".into());
        }

        let (send, receive) = mpsc::channel();
        let completion = RcBlock::new(move |granted: Bool| {
            let _ = send.send(granted.as_bool());
        });
        // SAFETY: The documented media constant and heap block are valid
        // through the call. AVFoundation copies the completion block.
        unsafe {
            let audio = AVMediaTypeAudio.ok_or("Microphone access is unavailable.")?;
            AVCaptureDevice::requestAccessForMediaType_completionHandler(audio, &completion);
        }
        receive
            .recv_timeout(Duration::from_secs(120))
            .map_err(|_| "Microphone permission request timed out.".into())
    }
}
