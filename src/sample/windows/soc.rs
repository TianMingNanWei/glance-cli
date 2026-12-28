use super::host::wide;
use crate::sample::SocReading;
use windows_sys::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhOpenQueryW, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_MORE_DATA,
};

pub struct SocSampler {
    query: Option<(isize, isize)>,
}

impl SocSampler {
    pub fn new() -> Self {
        Self {
            query: open_thermal_query(),
        }
    }

    pub fn sample(&mut self) -> SocReading {
        SocReading {
            temperature_c: self.read_temperature(),
            ..SocReading::default()
        }
    }

    fn read_temperature(&self) -> Option<f64> {
        let (query, counter) = self.query?;
        if unsafe { PdhCollectQueryData(query) } != 0 {
            return None;
        }
        let mut buffer_size = 0u32;
        let mut item_count = 0u32;
        let status = unsafe {
            PdhGetFormattedCounterArrayW(
                counter,
                PDH_FMT_DOUBLE,
                &mut buffer_size,
                &mut item_count,
                std::ptr::null_mut(),
            )
        };
        if status as u32 != PDH_MORE_DATA || buffer_size == 0 || item_count == 0 {
            return None;
        }
        let mut buffer = vec![0u8; buffer_size as usize];
        let items_ptr = buffer.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
        if unsafe {
            PdhGetFormattedCounterArrayW(
                counter,
                PDH_FMT_DOUBLE,
                &mut buffer_size,
                &mut item_count,
                items_ptr,
            )
        } != 0
        {
            return None;
        }
        let items = unsafe { std::slice::from_raw_parts(items_ptr, item_count as usize) };
        let mut max_c: Option<f64> = None;
        for item in items {
            if item.FmtValue.CStatus == 0 {
                let kelvin = unsafe { item.FmtValue.Anonymous.doubleValue };
                let celsius = kelvin - 273.15;
                if (5.0..=130.0).contains(&celsius) {
                    max_c = Some(max_c.map_or(celsius, |cur| cur.max(celsius)));
                }
            }
        }
        max_c
    }
}

impl Drop for SocSampler {
    fn drop(&mut self) {
        if let Some((query, _)) = self.query {
            unsafe { PdhCloseQuery(query) };
        }
    }
}

fn open_thermal_query() -> Option<(isize, isize)> {
    let mut query: isize = 0;
    if unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut query) } != 0 {
        return None;
    }
    let path = wide(r"\Thermal Zone Information(*)\Temperature");
    let mut counter: isize = 0;
    if unsafe { PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) } != 0 {
        unsafe { PdhCloseQuery(query) };
        return None;
    }
    Some((query, counter))
}
