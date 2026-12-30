//! The page of the direct path test in `tests/it/browser.rs`: one of two hubs that talk.

#![cfg(target_arch = "wasm32")]

use std::{cell::RefCell, rc::Rc};

use loft_data::SecretKey;
use loft_net::*;
use tokio::sync::mpsc;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub struct Page {
    orders: mpsc::UnboundedSender<Order>,
    state: Rc<RefCell<State>>,
}

enum Order {
    Send { count: u32, size: usize, only_direct: bool },
    Wake,
}

#[derive(Default)]
struct State {
    direct: bool,
    messages: u32,
    bytes: usize,
    /// Each message has the number after the one before it.
    in_order: bool,
}

fn device_key(n: u8) -> SecretKey {
    SecretKey::from_seed([n + 100; 32])
}

#[wasm_bindgen]
pub async fn open(relay: String, me: u8, them: u8) -> Result<Page, String> {
    let relays = Relays::Custom(vec![relay]);
    let connection_key = ConnectionSecret::from_seed([me; 32]);
    let config =
        Config { connection_key, device_key: device_key(me), relays, limits: Limits::default() };
    let mut hub = Hub::start(config).await.map_err(|e| e.to_string())?;
    let them_device = device_key(them).device();
    hub.keep_connected([ConnectionSecret::from_seed([them; 32]).public().into()]);
    hub.allow_direct([them_device].into());
    let (orders, mut take) = mpsc::unbounded_channel();
    let state = Rc::new(RefCell::new(State { in_order: true, ..State::default() }));
    let shown = state.clone();
    wasm_bindgen_futures::spawn_local(async move {
        let mut next = 0_u32;
        loop {
            let order = tokio::select! {
                incoming = hub.next() => {
                    if let Some(Incoming::Message(_, Message::MailboxAppend { blob, .. })) = incoming {
                        let mut state = state.borrow_mut();
                        let number = blob.first_chunk().map(|n| u32::from_be_bytes(*n));
                        state.in_order &= number == Some(state.messages);
                        state.messages += 1;
                        state.bytes += blob.len();
                    }
                    None
                }
                order = take.recv() => order,
                () = n0_future::time::sleep(std::time::Duration::from_millis(50)) => None,
            };
            match order {
                Some(Order::Wake) => hub.net().wake(),
                Some(Order::Send { count, size, only_direct }) => {
                    for _ in 0..count {
                        let blob = [&next.to_be_bytes()[..], &vec![7; size]].concat();
                        next += 1;
                        let message =
                            Message::MailboxAppend { address: MailboxAddress([1; 32]), blob };
                        if only_direct {
                            hub.send_direct(them_device, message);
                        } else {
                            hub.send(them_device, message);
                        }
                    }
                }
                None => {}
            }
            state.borrow_mut().direct = hub.routes().get(&them_device) == Some(&Route::Direct);
        }
    });
    Ok(Page { orders, state: shown })
}

#[wasm_bindgen]
impl Page {
    pub fn send(&self, count: u32, size: usize, only_direct: bool) {
        let _ = self.orders.send(Order::Send { count, size, only_direct });
    }

    pub fn wake(&self) {
        let _ = self.orders.send(Order::Wake);
    }

    #[wasm_bindgen(getter)]
    pub fn direct(&self) -> bool {
        self.state.borrow().direct
    }

    #[wasm_bindgen(getter)]
    pub fn messages(&self) -> u32 {
        self.state.borrow().messages
    }

    #[wasm_bindgen(getter)]
    pub fn bytes(&self) -> usize {
        self.state.borrow().bytes
    }

    #[wasm_bindgen(getter)]
    pub fn in_order(&self) -> bool {
        self.state.borrow().in_order
    }
}
