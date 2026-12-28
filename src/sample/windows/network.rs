use crate::model::Network;
use std::time::Instant;
use windows_sys::Win32::Foundation::NO_ERROR;
use windows_sys::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetIfTable2, IF_TYPE_SOFTWARE_LOOPBACK, IF_TYPE_TUNNEL, MIB_IF_TABLE2,
};
use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;

pub struct NetworkSampler {
    previous_in: Option<u64>,
    previous_out: Option<u64>,
    previous: Option<Instant>,
}

impl NetworkSampler {
    pub fn new() -> Self {
        Self {
            previous_in: None,
            previous_out: None,
            previous: None,
        }
    }

    pub fn sample(&mut self) -> Network {
        let (inbound, outbound) = counters();
        let now = Instant::now();
        let rates = match (self.previous_in, self.previous_out, self.previous) {
            (Some(before_in), Some(before_out), Some(before)) => {
                let elapsed = now.duration_since(before).as_secs_f64();
                if elapsed > 0.0 {
                    (
                        inbound.saturating_sub(before_in) as f64 / elapsed,
                        outbound.saturating_sub(before_out) as f64 / elapsed,
                    )
                } else {
                    (0.0, 0.0)
                }
            }
            _ => (0.0, 0.0),
        };
        self.previous_in = Some(inbound);
        self.previous_out = Some(outbound);
        self.previous = Some(now);
        Network {
            download_bytes_per_second: rates.0,
            upload_bytes_per_second: rates.1,
        }
    }
}

fn counters() -> (u64, u64) {
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    if unsafe { GetIfTable2(&mut table) } != NO_ERROR || table.is_null() {
        return (0, 0);
    }
    let count = unsafe { (*table).NumEntries as usize };
    let rows = unsafe { std::slice::from_raw_parts((*table).Table.as_ptr(), count) };
    let mut inbound = 0u64;
    let mut outbound = 0u64;
    for row in rows {
        let is_hardware = (row.InterfaceAndOperStatusFlags._bitfield & 0x01) != 0;
        let is_up = row.OperStatus == IfOperStatusUp;
        let is_real = row.Type != IF_TYPE_SOFTWARE_LOOPBACK && row.Type != IF_TYPE_TUNNEL;
        if is_hardware && is_up && is_real {
            inbound = inbound.saturating_add(row.InOctets);
            outbound = outbound.saturating_add(row.OutOctets);
        }
    }
    unsafe { FreeMibTable(table.cast()) };
    (inbound, outbound)
}
