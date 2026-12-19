//! The queue carries native bytes. Only the DSP consumer expands them to complex floats.
use rustfft::num_complex::Complex32 as C;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Iq {
    Cs8,
    Cu8,

    Cs16(f32),
    Cf32,
}

impl Iq {
    pub fn width(self) -> usize {
        match self {
            Self::Cs8 | Self::Cu8 => 2,
            Self::Cs16(_) => 4,
            Self::Cf32 => 8,
        }
    }

    pub fn append(self, bytes: &[u8], out: &mut Vec<C>) {
        // A full-scale carrier has amplitude 128 in the scanner and spectrum view.
        match self {
            Self::Cs8 => out.extend(
                bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|p| C::new(p[0] as i8 as f32, p[1] as i8 as f32)),
            ),
            Self::Cu8 => out.extend(
                bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|p| C::new(p[0] as f32 - 128., p[1] as f32 - 128.)),
            ),
            Self::Cs16(full) => {
                let gain = 128. / full;
                out.extend(bytes.as_chunks::<4>().0.iter().map(|&[a, b, c, d]| {
                    C::new(
                        i16::from_le_bytes([a, b]) as f32 * gain,
                        i16::from_le_bytes([c, d]) as f32 * gain,
                    )
                }));
            }
            Self::Cf32 => out.extend(bytes.as_chunks::<8>().0.iter().map(
                |&[a, b, c, d, e, f, g, h]| {
                    C::new(
                        f32::from_le_bytes([a, b, c, d]) * 128.,
                        f32::from_le_bytes([e, f, g, h]) * 128.,
                    )
                },
            )),
        }
    }
}
