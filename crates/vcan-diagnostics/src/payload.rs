//! Purpose: Test payload that exposes loss, corruption, duplicates and stale frames.
//! Reference: plans/20261226_152912_vcan-rs-v0-1-0-windows.md
//!
//! | Byte | Contents |
//! |---:|---|
//! | 0 | Source identifier |
//! | 1 | Test run identifier |
//! | 2-5 | Sequence counter, big-endian |
//! | 6-7 | CRC-16/CCITT-FALSE of bytes 0-5, big-endian |

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    pub source: u8,
    pub run: u8,
    pub sequence: u32,
}

impl Stamp {
    pub fn encode(self) -> [u8; 8] {
        let [a, b, c, d] = self.sequence.to_be_bytes();
        let body = [self.source, self.run, a, b, c, d];
        let [high, low] = crc16(&body).to_be_bytes();
        [self.source, self.run, a, b, c, d, high, low]
    }

    /// Returns `None` for a damaged payload.
    pub fn decode(payload: &[u8]) -> Option<Self> {
        let &[source, run, a, b, c, d, high, low] = payload else {
            return None;
        };
        let intact = crc16(&payload[..6]) == u16::from_be_bytes([high, low]);
        intact.then_some(Self {
            source,
            run,
            sequence: u32::from_be_bytes([a, b, c, d]),
        })
    }
}

fn crc16(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0xFFFF, |crc, byte| {
        (0..8).fold(crc ^ (u16::from(*byte) << 8), |crc, _| {
            if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_matches_the_published_check_value() {
        assert_eq!(crc16(b"123456789"), 0x29B1);
    }

    #[test]
    fn every_single_bit_error_is_detected() {
        let stamp = Stamp {
            source: 1,
            run: 0xA5,
            sequence: 0x0102_0304,
        };
        let good = stamp.encode();
        assert_eq!(Stamp::decode(&good), Some(stamp));
        for bit in 0..64 {
            let mut bad = good;
            bad[bit / 8] ^= 1 << (bit % 8);
            assert_eq!(Stamp::decode(&bad), None, "bit {bit}");
        }
        assert_eq!(Stamp::decode(&good[..7]), None);
    }
}
