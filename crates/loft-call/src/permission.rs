//! Whether loft may use the microphone. Only a Mac has a question of its own. It gives a program
//! that may not listen silence, not an error, so loft must ask first.

/// Waits for the person's answer if the system asks.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn microphone() -> bool {
    use std::sync::mpsc::channel;

    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};

    // SAFETY: a constant of the framework, which is linked.
    let Some(audio) = (unsafe { AVMediaTypeAudio }) else { return true };
    // SAFETY: `audio` is one of the two media types that this function takes.
    match unsafe { AVCaptureDevice::authorizationStatusForMediaType(audio) } {
        AVAuthorizationStatus::Authorized => true,
        AVAuthorizationStatus::NotDetermined => {
            let (say, answer) = channel();
            let block = RcBlock::new(move |yes: Bool| {
                say.send(yes.as_bool()).ok();
            });
            // SAFETY: as above, and the system copies the block, which owns all it uses.
            unsafe {
                AVCaptureDevice::requestAccessForMediaType_completionHandler(audio, &block);
            }
            answer.recv().unwrap_or(false)
        }
        _ => false,
    }
}

#[cfg(not(target_os = "macos"))]
pub fn microphone() -> bool {
    true
}
