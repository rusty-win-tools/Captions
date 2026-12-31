#[path = r"..\..\..\src\audio.rs"]
mod audio;
#[path = r"..\..\..\src\capture.rs"]
pub mod capture;
#[path = r"..\..\..\src\files.rs"]
pub mod files;
#[path = r"..\..\..\src\history.rs"]
pub mod history;
#[path = r"..\..\..\src\sapi.rs"]
mod sapi;
pub mod speech;
pub use sapi::{Engine as Recognizer, engines};

// The capture worker coalesces provisional text and meters between pipe polls.
// Completed phrases and lifecycle events use its separate lossless channel.
mod mailbox {
    use std::sync::{Arc, Mutex};

    pub mod context {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        #[derive(Clone, Default)]
        pub struct Context(Arc<AtomicBool>);

        impl Context {
            pub fn request_repaint(&self) {
                self.0.store(true, Ordering::Release);
            }

            pub fn pending(&self) -> bool {
                self.0.swap(false, Ordering::AcqRel)
            }
        }
    }
    pub use context as egui;

    pub struct Latest<T> {
        value: Mutex<Option<T>>,
        updates: context::Context,
    }

    impl<T> Latest<T> {
        pub fn new(updates: &context::Context) -> Arc<Self> {
            Arc::new(Self {
                value: Mutex::new(None),
                updates: updates.clone(),
            })
        }

        pub fn post(&self, value: T) {
            *self.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(value);
            self.updates.request_repaint();
        }

        pub fn take(&self) -> Option<T> {
            self.value.lock().unwrap_or_else(|e| e.into_inner()).take()
        }
    }
}

pub mod session {
    use crate::mailbox as pulse_ui;
    include!(r"..\..\..\src\session.rs");
}
pub use mailbox::context::Context as Updates;
