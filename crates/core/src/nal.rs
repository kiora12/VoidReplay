// Module: void-core::nal
// Purpose: Lightweight Annex-B H.264 NAL unit type detector.
// Key items: has_nal.
// Notes: Scans 3-byte and 4-byte start codes to detect SPS, PPS, and IDR keyframes in encoded video packets.

#[must_use]
pub fn has_nal(bytes: &[u8], nal_type: u8) -> bool {
    bytes.windows(4).any(|window| matches!(window, [0, 0, 1, header] if (header & 31) == nal_type))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_sps_pps_and_idr() {
        let sps_pps = [0, 0, 0, 1, 0x67, 0x42, 0, 0, 0, 1, 0x68, 0xCE];
        assert!(has_nal(&sps_pps, 7));
        assert!(has_nal(&sps_pps, 8));
        assert!(!has_nal(&sps_pps, 5));

        let idr = [0, 0, 1, 0x65, 0x88, 0x84];
        assert!(has_nal(&idr, 5));
        assert!(!has_nal(&[0, 0, 1], 5));
        assert!(!has_nal(&[], 7));
    }
}
