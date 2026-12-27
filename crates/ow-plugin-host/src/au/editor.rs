//! The unit's own view in an OpenWave editor window. Main thread only.

#![allow(unsafe_code)]

use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2_app_kit::{NSView, NSViewController};
use objc2_audio_toolbox::AUAudioUnit;
use objc2_foundation::{NSPoint, NSRect, NSSize};

use super::unit::wait_for;
use crate::editor::{EditorWindow, WindowEvent};

/// How long a unit may take to hand out its view controller.
const VIEW_TIMEOUT: Duration = Duration::from_secs(10);

#[link(name = "CoreAudioKit", kind = "framework")]
unsafe extern "C" {}

/// An open editor: the view in its window.
pub(super) struct Editor {
    view: Retained<NSView>,
    _controller: Retained<NSViewController>,
    window: EditorWindow,
}

/// The unit's view controller; the system's generic parameter view for a unit without one.
fn view_controller(unit: &AUAudioUnit) -> Result<Retained<NSViewController>, String> {
    let (sender, receiver) = mpsc::channel::<usize>();
    let completion = RcBlock::new(move |controller: *mut NSViewController| {
        // SAFETY: null or a view controller; retaining keeps it past the callback.
        let controller = unsafe { Retained::retain(controller) }
            .map_or(0, |controller| Retained::into_raw(controller) as usize);
        if let Err(mpsc::SendError(controller)) = sender.send(controller) {
            // SAFETY: the reference taken above (or null), handed to nobody else.
            drop(unsafe { Retained::from_raw(controller as *mut NSViewController) });
        }
    });
    // SAFETY: `requestViewControllerWithCompletionHandler:` (CoreAudioKit) copies the block.
    unsafe {
        let _: () = msg_send![unit, requestViewControllerWithCompletionHandler: &*completion];
    }
    let controller = wait_for(&receiver, VIEW_TIMEOUT)
        .ok_or("the Audio Unit did not deliver its view in time")?;
    // SAFETY: the reference the completion block sent, or null.
    if let Some(controller) = unsafe { Retained::from_raw(controller as *mut NSViewController) } {
        return Ok(controller);
    }
    let class = AnyClass::get(c"AUGenericViewController")
        .ok_or("the Audio Unit has no view and the system has no generic one")?;
    // SAFETY: `AUGenericViewController` is an NSViewController with an `auAudioUnit` property.
    let controller: Option<Retained<NSViewController>> = unsafe { msg_send![class, new] };
    let controller = controller.ok_or("the generic view could not be made")?;
    let unit: &AnyObject = unit;
    // SAFETY: as above.
    unsafe {
        let _: () = msg_send![&*controller, setAuAudioUnit: unit];
    }
    Ok(controller)
}

impl Editor {
    pub(super) fn open(unit: &AUAudioUnit, title: &str) -> Result<Self, String> {
        MainThreadMarker::new().ok_or("Audio Unit editors need the main thread")?;
        let controller = view_controller(unit)?;
        let view = controller.view();
        let mut size = view.frame().size;
        if size.width < 1.0 || size.height < 1.0 {
            size = controller.preferredContentSize();
        }
        if size.width < 1.0 || size.height < 1.0 {
            size = NSSize::new(600.0, 400.0);
        }
        let window = EditorWindow::create(title, size.width as u32, size.height as u32, false)?;
        // SAFETY: the window's native handle is its content view, alive with the window.
        let parent = unsafe { window.native_handle().cast::<NSView>().as_ref() }
            .ok_or("the editor window has no content view")?;
        view.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), size));
        parent.addSubview(&view);
        window.show();
        Ok(Self {
            view,
            _controller: controller,
            window,
        })
    }

    pub(super) fn show(&self) {
        self.window.show();
    }

    pub(super) fn size(&self) -> (u32, u32) {
        self.window.client_size()
    }

    /// Follows the window. False when the user closed it.
    pub(super) fn poll(&self) -> bool {
        for event in self.window.poll() {
            match event {
                WindowEvent::CloseRequested => return false,
                WindowEvent::Resized { width, height } => self
                    .view
                    .setFrameSize(NSSize::new(f64::from(width), f64::from(height))),
            }
        }
        true
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        // Before the window goes: the view belongs to the unit.
        self.view.removeFromSuperview();
    }
}
