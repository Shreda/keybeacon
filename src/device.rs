//! Real hardware transport: the keyboard's VIA raw HID interface.

use crate::via::{Transport, CMD_GET_PROTOCOL_VERSION, CMD_UNHANDLED, REPORT_LEN};
use anyhow::{anyhow, bail, Context, Result};
use hidapi::{HidApi, HidDevice};

pub const KEYCHRON_VID: u16 = 0x3434;
/// QMK raw HID interface.
pub const RAW_USAGE_PAGE: u16 = 0xFF60;
pub const RAW_USAGE: u16 = 0x61;

const READ_TIMEOUT_MS: i32 = 300;

pub struct HidTransport {
    dev: HidDevice,
}

impl HidTransport {
    pub fn open(vid: u16, pid: u16) -> Result<Self> {
        let api = HidApi::new().context("init hidapi")?;
        let info = api
            .device_list()
            .find(|d| {
                d.vendor_id() == vid
                    && d.product_id() == pid
                    && d.usage_page() == RAW_USAGE_PAGE
                    && d.usage() == RAW_USAGE
            })
            .ok_or_else(|| anyhow!("no raw HID interface for {vid:04x}:{pid:04x} found"))?;
        let dev = info
            .open_device(&api)
            .with_context(|| format!("open {:?}", info.path()))?;
        Ok(Self { dev })
    }
}

impl Transport for HidTransport {
    fn exchange(&mut self, req: &[u8; REPORT_LEN]) -> Result<[u8; REPORT_LEN]> {
        // Report id 0 prefix (QMK raw HID uses unnumbered reports).
        let mut out = [0u8; REPORT_LEN + 1];
        out[1..].copy_from_slice(req);
        self.dev.write(&out).context("hid write")?;

        // Firmware echoes the request with data filled in. Skip stray replies
        // (e.g. a late answer to an earlier request that timed out).
        for _ in 0..4 {
            let mut buf = [0u8; REPORT_LEN];
            let n = self
                .dev
                .read_timeout(&mut buf, READ_TIMEOUT_MS)
                .context("hid read")?;
            if n == 0 {
                bail!("timed out waiting for reply to {:#04x}", req[0]);
            }
            // Version replies overwrite bytes 1-2, so match on the command
            // byte alone; get/set replies echo command, channel and value id.
            let matches = if req[0] == CMD_GET_PROTOCOL_VERSION {
                buf[0] == req[0]
            } else {
                buf[..3] == req[..3]
            };
            if matches || buf[0] == CMD_UNHANDLED {
                return Ok(buf);
            }
        }
        bail!("no matching reply to {:#04x}", req[0])
    }
}

/// Human-readable listing of HID interfaces, for `keybeacon devices`.
pub fn list(all: bool) -> Result<Vec<String>> {
    let api = HidApi::new().context("init hidapi")?;
    Ok(api
        .device_list()
        .filter(|d| all || d.vendor_id() == KEYCHRON_VID)
        .map(|d| {
            let raw = d.usage_page() == RAW_USAGE_PAGE && d.usage() == RAW_USAGE;
            format!(
                "{:04x}:{:04x} usage_page={:#06x} usage={:#04x} iface={} {}{}\n    {}",
                d.vendor_id(),
                d.product_id(),
                d.usage_page(),
                d.usage(),
                d.interface_number(),
                d.product_string().unwrap_or("?"),
                if raw { "  <-- VIA raw HID" } else { "" },
                d.path().to_string_lossy(),
            )
        })
        .collect())
}
