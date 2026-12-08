// SPDX-License-Identifier: GPL-2.0-or-later
//! In-memory devices for tests: Xvfb has no identified input devices to apply a choice to.
use crate::preferences::*;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::rc::Rc;

pub struct Fake {
    pub list: Vec<Device>,
    pub session: String,
    /// Simulates a replacement device appearing between inspection and marking.
    pub replace_on_mark: bool,
    pub writes: usize,
}
impl Fake {
    pub fn new(list: Vec<Device>) -> Fake {
        Fake { list, session: "c".repeat(32), replace_on_mark: false, writes: 0 }
    }
}
impl Backend for Fake {
    fn devices(&mut self) -> Result<Vec<Device>> {
        Ok(self.list.clone())
    }
    fn token(&mut self) -> Result<String> {
        Ok(self.session.clone())
    }
    fn mark(&mut self, device: &Device, marker: &str) -> Result<()> {
        for actual in self.list.iter_mut().filter(|d| d.key == device.key) {
            actual.props.insert(MARKER_PROP.into(), value(31, 8, marker.bytes().collect()));
            if self.replace_on_mark {
                actual.props.insert(LIBINPUT_PROP.into(), value(19, 8, json!([0, 1, 0])));
            }
        }
        Ok(())
    }
    fn write(&mut self, device: &Device, prop: &str, target: &Value) -> Result<()> {
        for actual in self.list.iter_mut().filter(|d| d.key == device.key) {
            actual.props.insert(prop.into(), target.clone());
            self.writes += 1;
        }
        Ok(())
    }
}
/// Lets a window keep using the same fake devices across refreshes.
impl Backend for Rc<RefCell<Fake>> {
    fn devices(&mut self) -> Result<Vec<Device>> {
        self.borrow_mut().devices()
    }
    fn token(&mut self) -> Result<String> {
        self.borrow_mut().token()
    }
    fn mark(&mut self, device: &Device, marker: &str) -> Result<()> {
        self.borrow_mut().mark(device, marker)
    }
    fn write(&mut self, device: &Device, prop: &str, target: &Value) -> Result<()> {
        self.borrow_mut().write(device, prop, target)
    }
}

/// A libinput mouse on its adaptive profile, as the driver presents a freshly connected one.
pub fn mouse() -> Device {
    let mut d = Device { key: "a".repeat(64), name: "Mouse".into(), node: "/dev/input/event4".into(), kind: "mouse".into(), driver: "libinput".into(), id: 12, enabled: true, usable_mouse: true, ..Default::default() };
    d.props.insert(ENABLED_PROP.into(), value(19, 8, json!([1])));
    d.props.insert(LIBINPUT_PROP.into(), value(19, 8, json!([0, 0, 1])));
    d.props.insert(AVAILABLE_PROP.into(), value(19, 8, json!([1, 1, 1])));
    d
}
