//! Which devices a voice call is between. The sound and the rest of the call belong to the program.

use loft_data::{DeviceId, PersonId, RoomId};
use loft_net::{CallId, CallSignal, Message as Wire};

use crate::api::{CallEvent, ConversationId};
use crate::core::Core;

struct Call {
    id: CallId,
    person: PersonId,
    with: With,
}

enum With {
    /// These devices ring. The first one that answers gets the call.
    Ringing(Vec<DeviceId>),
    Device(DeviceId),
}

/// The newest last. A few, because two people can call each other at the same moment.
#[derive(Default)]
pub(crate) struct Calls(Vec<Call>);

const MAX_CALLS: usize = 8;

impl Calls {
    fn add(&mut self, call: Call) {
        self.0.push(call);
        if self.0.len() > MAX_CALLS {
            self.0.remove(0);
        }
    }

    fn device(&self, frame: &[u8]) -> Option<DeviceId> {
        self.0.iter().rev().find_map(|call| match call.with {
            With::Device(device) if frame.starts_with(&call.id[..4]) => Some(device),
            _ => None,
        })
    }
}

fn end(reason: &str) -> CallSignal {
    CallSignal::End(reason.into())
}

impl Core {
    pub(crate) fn ring(&mut self, room: RoomId, id: CallId) {
        let Some(person) = self.rooms.get(&room).and_then(|room| room.with) else { return };
        let theirs = self.peers.iter().filter(|(_, peer)| peer.person == Some(person));
        let devices: Vec<_> = theirs.map(|(device, _)| *device).collect();
        if devices.is_empty() {
            return self.tell_call(id, end("not here"));
        }
        for device in &devices {
            self.send(*device, Wire::Call { call: id, signal: CallSignal::Ring });
        }
        self.calls.add(Call { id, person, with: With::Ringing(devices) });
    }

    /// From this side of the call.
    pub(crate) fn call_signal(&mut self, id: CallId, signal: CallSignal) {
        let Some(at) = self.calls.0.iter().position(|call| call.id == id) else { return };
        let to = match &self.calls.0[at].with {
            With::Device(device) => vec![*device],
            With::Ringing(devices) => devices.clone(),
        };
        if matches!(signal, CallSignal::End(_)) {
            self.calls.0.remove(at);
        }
        for device in to {
            self.send(device, Wire::Call { call: id, signal: signal.clone() });
        }
    }

    /// From a device of the other side.
    /// Its person removed the device.
    pub(crate) fn end_calls_with(&mut self, device: DeviceId) {
        let with = |call: &&Call| match &call.with {
            With::Device(other) => *other == device,
            With::Ringing(others) => others.contains(&device),
        };
        for id in self.calls.0.iter().filter(with).map(|call| call.id).collect::<Vec<_>>() {
            self.called(device, id, end("lost"));
        }
    }

    pub(crate) fn called(&mut self, from: DeviceId, id: CallId, signal: CallSignal) {
        let Some(person) = self.peers.get(&from).and_then(|peer| peer.person) else { return };
        let known = self.calls.0.iter().position(|call| call.id == id);
        let Some(at) = known else {
            match signal {
                CallSignal::Ring => self.rung(from, person, id),
                CallSignal::End(_) => {}
                // It slept through the end, or this side started again.
                _ => self.send(from, Wire::Call { call: id, signal: end("lost") }),
            }
            return;
        };
        let call = &mut self.calls.0[at];
        if call.person != person {
            return;
        }
        match &mut call.with {
            With::Device(device) if *device != from => return,
            With::Device(_) => {
                if matches!(signal, CallSignal::End(_)) {
                    self.calls.0.remove(at);
                }
            }
            With::Ringing(devices) => {
                if !devices.contains(&from) {
                    return;
                }
                devices.retain(|device| *device != from);
                let others = std::mem::take(devices);
                match &signal {
                    CallSignal::Offer(_) => {
                        call.with = With::Device(from);
                        self.stop_ringing(others, id, "elsewhere");
                    }
                    CallSignal::End(why) => {
                        // A device that cannot take calls says nothing about the person.
                        let personal = why == "declined" || why == "busy";
                        if !others.is_empty() && !personal {
                            call.with = With::Ringing(others);
                            return;
                        }
                        self.calls.0.remove(at);
                        self.stop_ringing(others, id, "elsewhere");
                    }
                    _ => {
                        call.with = With::Ringing([others, vec![from]].concat());
                        return;
                    }
                }
            }
        }
        self.tell_call(id, signal);
    }

    fn rung(&mut self, from: DeviceId, person: PersonId, id: CallId) {
        // Only friends may ring.
        let Some(room) = self.rooms.values().find(|room| room.with == Some(person)) else { return };
        let conversation = ConversationId(room.id().0);
        let card = self.card_names.get(&person).map(String::as_str);
        let name = room.chat.name(person).or(card).unwrap_or_default().to_string();
        if !self.config.calls {
            return self.send(from, Wire::Call { call: id, signal: end("no calls") });
        }
        self.calls.add(Call { id, person, with: With::Device(from) });
        self.out.calls.push(CallEvent::Rings { conversation, name, call: id });
    }

    fn stop_ringing(&mut self, devices: Vec<DeviceId>, id: CallId, why: &str) {
        for device in devices {
            self.send(device, Wire::Call { call: id, signal: end(why) });
        }
    }

    fn tell_call(&mut self, call: CallId, signal: CallSignal) {
        self.out.calls.push(CallEvent::Signal { call, signal });
    }

    /// The device that a frame of this side is for.
    pub fn voice_to(&self, frame: &[u8]) -> Option<DeviceId> {
        self.calls.device(frame)
    }

    /// Whether a frame belongs to a call with this device.
    pub fn hears(&self, from: DeviceId, frame: &[u8]) -> bool {
        self.calls.device(frame) == Some(from)
    }
}
