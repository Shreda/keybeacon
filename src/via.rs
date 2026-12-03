//! Minimal VIA (v3 custom-value API) client for driving QMK RGB Matrix lighting
//! over raw HID.
//!
//! Packet layout (32 bytes, no report id):
//!   set: [0x07, channel, value_id, data...]
//!   get: [0x08, channel, value_id] -> device echoes with data filled in
//!
//! The Q0 Mini 8K VIA definition exposes channel 3 (`qmk_rgb_matrix`) with
//! value ids brightness=1, effect=2, speed=3, color=4 (hue, sat).
//!
//! We never send `id_custom_save` (0x09): every change stays in RAM so we do
//! not wear the EEPROM, and a replug restores the user's own lighting.

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

pub const REPORT_LEN: usize = 32;

pub const CMD_GET_PROTOCOL_VERSION: u8 = 0x01;
pub const CMD_CUSTOM_SET_VALUE: u8 = 0x07;
pub const CMD_CUSTOM_GET_VALUE: u8 = 0x08;
pub const CMD_UNHANDLED: u8 = 0xFF;

pub const CHANNEL_RGB_MATRIX: u8 = 3;
pub const VAL_BRIGHTNESS: u8 = 1;
pub const VAL_EFFECT: u8 = 2;
pub const VAL_SPEED: u8 = 3;
pub const VAL_COLOR: u8 = 4;

/// Effect ids from the Q0 Mini 8K VIA json.
pub const EFFECT_SOLID: u8 = 1;
pub const EFFECT_BREATHING: u8 = 2;

/// Sends one 32-byte request and returns the device's 32-byte reply.
pub trait Transport: Send {
    fn exchange(&mut self, req: &[u8; REPORT_LEN]) -> Result<[u8; REPORT_LEN]>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lighting {
    pub brightness: u8,
    pub effect: u8,
    pub speed: u8,
    pub hue: u8,
    pub sat: u8,
}

pub struct Via {
    t: Box<dyn Transport>,
}

impl Via {
    pub fn new(t: Box<dyn Transport>) -> Self {
        Self { t }
    }

    fn call(&mut self, bytes: &[u8]) -> Result<[u8; REPORT_LEN]> {
        let mut req = [0u8; REPORT_LEN];
        req[..bytes.len()].copy_from_slice(bytes);
        let resp = self.t.exchange(&req)?;
        if resp[0] == CMD_UNHANDLED {
            bail!("device does not handle VIA command {:#04x}", bytes[0]);
        }
        Ok(resp)
    }

    pub fn protocol_version(&mut self) -> Result<u16> {
        let r = self.call(&[CMD_GET_PROTOCOL_VERSION])?;
        Ok(u16::from_be_bytes([r[1], r[2]]))
    }

    fn get(&mut self, id: u8) -> Result<[u8; 2]> {
        let r = self.call(&[CMD_CUSTOM_GET_VALUE, CHANNEL_RGB_MATRIX, id])?;
        Ok([r[3], r[4]])
    }

    fn set(&mut self, id: u8, data: &[u8]) -> Result<()> {
        let mut b = vec![CMD_CUSTOM_SET_VALUE, CHANNEL_RGB_MATRIX, id];
        b.extend_from_slice(data);
        self.call(&b)?;
        Ok(())
    }

    pub fn get_lighting(&mut self) -> Result<Lighting> {
        let [brightness, _] = self.get(VAL_BRIGHTNESS)?;
        let [effect, _] = self.get(VAL_EFFECT)?;
        let [speed, _] = self.get(VAL_SPEED)?;
        let [hue, sat] = self.get(VAL_COLOR)?;
        Ok(Lighting {
            brightness,
            effect,
            speed,
            hue,
            sat,
        })
    }

    /// Push `target`, only sending the fields that differ from `prev`.
    pub fn apply(&mut self, target: &Lighting, prev: Option<&Lighting>) -> Result<()> {
        let differs = |f: fn(&Lighting) -> (u8, u8)| prev.is_none_or(|p| f(p) != f(target));
        if differs(|l| (l.effect, 0)) {
            self.set(VAL_EFFECT, &[target.effect])?;
        }
        if differs(|l| (l.speed, 0)) {
            self.set(VAL_SPEED, &[target.speed])?;
        }
        if differs(|l| (l.hue, l.sat)) {
            self.set(VAL_COLOR, &[target.hue, target.sat])?;
        }
        if differs(|l| (l.brightness, 0)) {
            self.set(VAL_BRIGHTNESS, &[target.brightness])?;
        }
        Ok(())
    }
}

/// In-memory stand-in for the keyboard. Speaks the same VIA protocol so the
/// whole stack can be exercised without hardware (`daemon --fake`, tests).
pub struct FakeDevice {
    pub state: Lighting,
    pub log_changes: bool,
}

impl FakeDevice {
    pub fn new() -> Self {
        Self {
            // Looks like a user's own config: white, solid.
            state: Lighting {
                brightness: 128,
                effect: EFFECT_SOLID,
                speed: 128,
                hue: 0,
                sat: 0,
            },
            log_changes: true,
        }
    }
}

impl Transport for FakeDevice {
    fn exchange(&mut self, req: &[u8; REPORT_LEN]) -> Result<[u8; REPORT_LEN]> {
        let mut r = *req;
        match (req[0], req[1], req[2]) {
            (CMD_GET_PROTOCOL_VERSION, _, _) => {
                r[1] = 0x00;
                r[2] = 0x0C;
            }
            (CMD_CUSTOM_GET_VALUE, CHANNEL_RGB_MATRIX, id) => match id {
                VAL_BRIGHTNESS => r[3] = self.state.brightness,
                VAL_EFFECT => r[3] = self.state.effect,
                VAL_SPEED => r[3] = self.state.speed,
                VAL_COLOR => {
                    r[3] = self.state.hue;
                    r[4] = self.state.sat;
                }
                _ => r[0] = CMD_UNHANDLED,
            },
            (CMD_CUSTOM_SET_VALUE, CHANNEL_RGB_MATRIX, id) => {
                match id {
                    VAL_BRIGHTNESS => self.state.brightness = req[3],
                    VAL_EFFECT => self.state.effect = req[3],
                    VAL_SPEED => self.state.speed = req[3],
                    VAL_COLOR => {
                        self.state.hue = req[3];
                        self.state.sat = req[4];
                    }
                    _ => r[0] = CMD_UNHANDLED,
                }
                if self.log_changes && r[0] != CMD_UNHANDLED {
                    log::info!("[fake] lighting now {:?}", self.state);
                }
            }
            _ => r[0] = CMD_UNHANDLED,
        }
        Ok(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// Records every request so tests can assert exact wire bytes.
    struct Recorder(Arc<Mutex<Vec<[u8; REPORT_LEN]>>>, FakeDevice);
    impl Transport for Recorder {
        fn exchange(&mut self, req: &[u8; REPORT_LEN]) -> Result<[u8; REPORT_LEN]> {
            self.0.lock().unwrap().push(*req);
            self.1.exchange(req)
        }
    }

    fn rec() -> (Via, Arc<Mutex<Vec<[u8; REPORT_LEN]>>>) {
        let log = Arc::new(Mutex::new(vec![]));
        let mut fake = FakeDevice::new();
        fake.log_changes = false;
        (Via::new(Box::new(Recorder(log.clone(), fake))), log)
    }

    #[test]
    fn set_wire_format() {
        let (mut via, log) = rec();
        let t = Lighting {
            brightness: 200,
            effect: 1,
            speed: 9,
            hue: 85,
            sat: 255,
        };
        via.apply(&t, None).unwrap();
        let sent = log.lock().unwrap();
        assert_eq!(&sent[0][..4], &[0x07, 3, 2, 1]);
        assert_eq!(&sent[1][..4], &[0x07, 3, 3, 9]);
        assert_eq!(&sent[2][..5], &[0x07, 3, 4, 85, 255]);
        assert_eq!(&sent[3][..4], &[0x07, 3, 1, 200]);
        assert!(sent.iter().all(|p| p[5..].iter().all(|&b| b == 0)));
    }

    #[test]
    fn apply_sends_only_diffs() {
        let (mut via, log) = rec();
        let a = Lighting {
            brightness: 200,
            effect: 1,
            speed: 9,
            hue: 0,
            sat: 255,
        };
        let b = Lighting { brightness: 0, ..a };
        via.apply(&b, Some(&a)).unwrap();
        let sent = log.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert_eq!(&sent[0][..4], &[0x07, 3, 1, 0]);
    }

    #[test]
    fn roundtrip_get() {
        let (mut via, _) = rec();
        let t = Lighting {
            brightness: 10,
            effect: 2,
            speed: 30,
            hue: 40,
            sat: 50,
        };
        via.apply(&t, None).unwrap();
        assert_eq!(via.get_lighting().unwrap(), t);
        assert_eq!(via.protocol_version().unwrap(), 12);
    }
}
