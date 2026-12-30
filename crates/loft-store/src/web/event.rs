use wasm_bindgen::prelude::*;
use web_sys::{Event, EventTarget};

/// Listens until it is dropped. Dropping only the closure would leave a listener that throws.
pub(super) struct Events {
    target: EventTarget,
    names: Vec<&'static str>,
    handler: Closure<dyn FnMut(Event)>,
}

impl Events {
    pub(super) fn listen(
        target: &EventTarget,
        names: &[&'static str],
        handle: impl FnMut(Event) + 'static,
    ) -> Self {
        let handler = Closure::<dyn FnMut(Event)>::new(handle);
        for name in names {
            // It can fail only for an invalid target.
            drop(target.add_event_listener_with_callback(name, handler.as_ref().unchecked_ref()));
        }
        Self { target: target.clone(), names: names.to_vec(), handler }
    }
}

impl Drop for Events {
    fn drop(&mut self) {
        let handler = self.handler.as_ref().unchecked_ref();
        for name in &self.names {
            drop(self.target.remove_event_listener_with_callback(name, handler));
        }
    }
}
