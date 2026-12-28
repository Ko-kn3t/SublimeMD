//! Dropping files on the window, and the text view that accepts them.

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{ClassType, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;

/// The files being dragged, or `None` when the drag holds something else.
pub fn files(info: &ProtocolObject<dyn NSDraggingInfo>) -> Option<Retained<NSArray<NSURL>>> {
    let options = NSMutableDictionary::<NSString, AnyObject>::new();
    let objects = unsafe {
        options.insert(NSPasteboardURLReadingFileURLsOnlyKey, &NSNumber::new_bool(true));
        info.draggingPasteboard()
            .readObjectsForClasses_options(&NSArray::from_slice(&[NSURL::class()]), Some(&options))?
    };
    let urls: Vec<_> = objects.iter().filter_map(|o| o.downcast::<NSURL>().ok()).collect();
    (!urls.is_empty()).then(|| NSArray::from_retained_slice(&urls))
}

/// The operation to answer with when a drop would open files. Never `Move`, so the
/// app a file came from has no reason to remove it.
pub fn open_operation(info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
    let allowed = info.draggingSourceOperationMask();
    [NSDragOperation::Generic, NSDragOperation::Copy, NSDragOperation::Link]
        .into_iter()
        .find(|op| allowed.contains(*op))
        .unwrap_or(NSDragOperation::None)
}

/// Whether a dialog is up, which must be answered before anything else happens.
pub fn blocked(mtm: MainThreadMarker) -> bool {
    NSApplication::sharedApplication(mtm).modalWindow().is_some()
}

define_class!(
    /// A text view that opens dropped files. Plain ones insert the path as text.
    #[unsafe(super(NSTextView))]
    #[name = "SMDTextView"]
    pub struct TextView;

    impl TextView {
        // Read-only text views accept no drops unless told to.
        #[unsafe(method(updateDragTypeRegistration))]
        fn update_drag_types(&self) {
            let _: () = unsafe { msg_send![super(self), updateDragTypeRegistration] };
            self.registerForDraggedTypes(&NSArray::from_slice(&[unsafe { NSPasteboardTypeFileURL }]));
        }
    }

    unsafe impl NSObjectProtocol for TextView {}

    unsafe impl NSDraggingDestination for TextView {
        #[unsafe(method(draggingEntered:))]
        fn entered(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            match self.answer(info) {
                Some(operation) => operation,
                None => unsafe { msg_send![super(self), draggingEntered: info] },
            }
        }

        #[unsafe(method(draggingUpdated:))]
        fn updated(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            match self.answer(info) {
                Some(operation) => operation,
                None => unsafe { msg_send![super(self), draggingUpdated: info] },
            }
        }

        #[unsafe(method(prepareForDragOperation:))]
        fn prepare(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            files(info).is_some() || unsafe { msg_send![super(self), prepareForDragOperation: info] }
        }

        #[unsafe(method(performDragOperation:))]
        fn perform(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            match files(info) {
                Some(urls) => self.open(&urls),
                None => unsafe { msg_send![super(self), performDragOperation: info] },
            }
        }

        #[unsafe(method(concludeDragOperation:))]
        fn conclude(&self, info: Option<&ProtocolObject<dyn NSDraggingInfo>>) {
            if info.is_none_or(|i| files(i).is_none()) {
                unsafe { msg_send![super(self), concludeDragOperation: info] }
            }
        }
    }
);

impl TextView {
    /// TextKit 1, because the preview's tables and blocks need it.
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let _ = mtm; // Proof that this is the main thread.
        unsafe { msg_send![Self::class(), textViewUsingTextLayoutManager: false] }
    }

    /// The answer to a drag of files, or `None` to treat it as text.
    fn answer(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> Option<NSDragOperation> {
        files(info)?;
        Some(if blocked(self.mtm()) { NSDragOperation::None } else { open_operation(info) })
    }

    fn open(&self, urls: &NSArray<NSURL>) -> bool {
        let Some(delegate) = self.delegate() else { return false };
        // Later, so that an alert can't hold up the app the files came from.
        let _: () = unsafe {
            msg_send![&*delegate, performSelector: sel!(openDropped:), withObject: urls, afterDelay: 0.0f64]
        };
        true
    }
}
