//! ADAU1701 parameter-RAM fixed-point format: 5.23 two's-complement (28-bit value
//! stored in a 32-bit / 4-byte big-endian word). value = raw / 2^23; 1.0 = 0x00800000.

/// A 5.23 fixed-point parameter value.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Q5_23(pub i32);

impl Q5_23 {
    pub const ONE: Q5_23 = Q5_23(0x0080_0000);
    pub const FRAC_BITS: u32 = 23;

    /// Convert a real number to 5.23 (rounded), saturating to the representable range.
    pub fn from_f64(x: f64) -> Q5_23 {
        let scaled = (x * (1i64 << Self::FRAC_BITS) as f64).round() as i64;
        // 28-bit signed range: [-2^27, 2^27 - 1]
        let min = -(1i64 << 27);
        let max = (1i64 << 27) - 1;
        Q5_23(scaled.clamp(min, max) as i32)
    }

    pub fn to_f64(self) -> f64 {
        self.0 as f64 / (1i64 << Self::FRAC_BITS) as f64
    }

    /// 4-byte big-endian encoding as written to param RAM / EEPROM.
    /// The ADAU1701 stores a 28-bit two's-complement value with the top 4 bits = 0
    /// (verified against real EEPROM: -1.0 -> 0x0F800000, +1.0 -> 0x00800000).
    pub fn to_be_bytes(self) -> [u8; 4] {
        ((self.0 & 0x0FFF_FFFF) as u32).to_be_bytes()
    }

    pub fn from_be_bytes(b: [u8; 4]) -> Q5_23 {
        let raw = i32::from_be_bytes(b) & 0x0FFF_FFFF;
        // sign-extend from bit 27
        let v = (raw << 4) >> 4;
        Q5_23(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_is_0x00800000() {
        assert_eq!(Q5_23::from_f64(1.0), Q5_23::ONE);
        assert_eq!(Q5_23::ONE.to_be_bytes(), [0x00, 0x80, 0x00, 0x00]);
    }
    #[test]
    fn minus_one_matches_real_eeprom() {
        // Verified against real E2Prom (EQ1940Invert gain): -1.0 -> 0x0F800000 (28-bit).
        let m = Q5_23::from_f64(-1.0);
        assert_eq!(m.0, -0x0080_0000);
        assert_eq!(m.to_be_bytes(), [0x0F, 0x80, 0x00, 0x00]);
        assert_eq!(Q5_23::from_be_bytes([0x0F, 0x80, 0x00, 0x00]).to_f64(), -1.0);
    }

    #[test]
    fn real_biquad_coeffs_from_eeprom() {
        // Values pulled from the 2.1 reference board's EEPROM param RAM (addr 104..108).
        assert!((Q5_23::from_be_bytes([0x00, 0x7E, 0x3C, 0x31]).to_f64() - 0.986212).abs() < 1e-5);
        assert!((Q5_23::from_be_bytes([0x0F, 0x03, 0x87, 0x9E]).to_f64() - -1.972424).abs() < 1e-5);
        assert!((Q5_23::from_be_bytes([0x00, 0xFC, 0x72, 0x28]).to_f64() - 1.972234).abs() < 1e-5);
        assert!((Q5_23::from_be_bytes([0x0F, 0x83, 0x81, 0x63]).to_f64() - -0.972614).abs() < 1e-5);
    }
    #[test]
    fn roundtrip_values() {
        for &x in &[0.0, 0.5, -0.5, 0.25, 1.999, -2.0, 3.1] {
            let q = Q5_23::from_f64(x);
            assert!((q.to_f64() - x).abs() < 1e-6, "{x}");
            assert_eq!(Q5_23::from_be_bytes(q.to_be_bytes()), q);
        }
    }
}
