use crate::model::Network;
use std::fs;
use std::time::Instant;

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
    let Ok(content) = fs::read_to_string("/proc/net/dev") else {
        return (0, 0);
    };
    parse_net_dev(&content)
}

fn parse_net_dev(content: &str) -> (u64, u64) {
    let mut inbound = 0u64;
    let mut outbound = 0u64;
    for line in content.lines().skip(2) {
        let Some((iface, rest)) = line.split_once(':') else {
            continue;
        };
        if iface.trim() == "lo" {
            continue;
        }
        let fields: Vec<u64> = rest
            .split_whitespace()
            .filter_map(|token| token.parse::<u64>().ok())
            .collect();
        if fields.len() >= 9 {
            inbound = inbound.saturating_add(fields[0]);
            outbound = outbound.saturating_add(fields[8]);
        }
    }
    (inbound, outbound)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_non_loopback_net_dev() {
        let sample = "\
Inter-|   Receive                                                |  Transmit
 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed
    lo: 999999 10 0 0 0 0 0 0 999999 10 0 0 0 0 0 0
  eth0:   1000  5 0 0 0 0 0 0   2000  8 0 0 0 0 0 0
 wlan0:    500  2 0 0 0 0 0 0    250  1 0 0 0 0 0 0
";
        assert_eq!(parse_net_dev(sample), (1500, 2250));
    }
}
