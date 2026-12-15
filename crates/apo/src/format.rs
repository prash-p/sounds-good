//! Audio formats, as the audio engine describes them, and which ones the
//! APO takes.

/// `KSDATAFORMAT_SUBTYPE_IEEE_FLOAT`.
pub(crate) const IEEE_FLOAT: u128 = 0x00000003_0000_0010_8000_00aa00389b71;
/// `KSDATAFORMAT_SUBTYPE_PCM`.
const PCM: u128 = 0x00000001_0000_0010_8000_00aa00389b71;

/// An uncompressed format (`UNCOMPRESSEDAUDIOFORMAT`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Format {
    /// `KSDATAFORMAT_SUBTYPE_…`.
    pub kind: u128,
    pub channels: u32,
    /// Bytes per sample, padding included.
    pub container_bytes: u32,
    pub valid_bits: u32,
    pub rate: f32,
    pub channel_mask: u32,
}

impl Format {
    /// Checks the numbers make sense; `None` otherwise.
    pub fn checked(self) -> Option<Self> {
        let sane = (1..=64).contains(&self.channels)
            && (1..=8).contains(&self.container_bytes)
            && self.valid_bits <= self.container_bytes * 8
            && self.rate.is_finite()
            && self.rate > 0.0;
        sane.then_some(self)
    }

    /// Bytes per frame.
    pub fn frame_bytes(&self) -> usize {
        self.channels as usize * self.container_bytes as usize
    }

    /// 32-bit floating point samples: the only kind that is processed.
    pub fn is_float32(&self) -> bool {
        self.kind == IEEE_FLOAT && self.container_bytes == 4 && self.valid_bits == 32
    }
}

/// For the diagnostic log: "48000 Hz, 2 channels, 32-bit float".
impl std::fmt::Display for Format {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} Hz, {} channels, ", self.rate, self.channels)?;
        if self.is_float32() {
            f.write_str("32-bit float")
        } else if self.kind == PCM {
            write!(f, "{}-bit integer in {} bytes", self.valid_bits, self.container_bytes)
        } else {
            write!(
                f,
                "{} bits in {} bytes, of kind {:032x}",
                self.valid_bits, self.container_bytes, self.kind
            )
        }
    }
}

/// The answer to "is this format supported?" for the APO on its own, whose
/// output is always in the format of its input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// Yes (`S_OK`).
    Accept,
    /// No, but the format on the other side would be (`S_FALSE`).
    SuggestOpposite,
    /// No (`APOERR_FORMAT_NOT_SUPPORTED`).
    Refuse,
}

/// Whether `requested` is supported on one side, given `opposite`, the
/// format on the other side if one was given at all (`None`), and if so,
/// whether it could be read (`Some(None)` when it is compressed or
/// unreadable).
///
/// Any uncompressed format is taken, even one that is not processed: the
/// sound then passes through untouched rather than not at all.
pub(crate) fn verdict(requested: Option<Format>, opposite: Option<Option<Format>>) -> Verdict {
    let Some(requested) = requested else {
        return Verdict::Refuse;
    };
    match opposite {
        None => Verdict::Accept,
        Some(None) => Verdict::Refuse,
        Some(Some(opposite)) if opposite == requested => Verdict::Accept,
        Some(Some(_)) => Verdict::SuggestOpposite,
    }
}

#[cfg(windows)]
mod read {
    use std::ffi::c_void;

    use windows::core::Interface;
    use windows::Win32::Media::Audio::Apo::{IAudioMediaType, UNCOMPRESSEDAUDIOFORMAT};

    use super::Format;

    impl Format {
        /// The format of an `IAudioMediaType`; `None` when it is
        /// compressed, cannot be read or makes no sense.
        ///
        /// # Safety
        /// `media` is null or points to a live `IAudioMediaType`.
        pub unsafe fn read(media: *mut c_void) -> Option<Format> {
            // SAFETY: as the caller promises.
            let media = unsafe { IAudioMediaType::from_raw_borrowed(&media) }?;
            Format::of(media)
        }

        /// The format of an `IAudioMediaType`, as [`Format::read`].
        pub fn of(media: &IAudioMediaType) -> Option<Format> {
            // SAFETY: plain COM calls on a live object, with a local to
            // write into.
            unsafe {
                if media.IsCompressedFormat().ok()?.as_bool() {
                    return None;
                }
                let mut f = UNCOMPRESSEDAUDIOFORMAT::default();
                media.GetUncompressedAudioFormat(&mut f).ok()?;
                Format {
                    kind: f.guidFormatType.to_u128(),
                    channels: f.dwSamplesPerFrame,
                    container_bytes: f.dwBytesPerSampleContainer,
                    valid_bits: f.dwValidBitsPerSample,
                    rate: f.fFramesPerSecond,
                    channel_mask: f.dwChannelMask,
                }
                .checked()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn float(channels: u32, rate: f32) -> Format {
        Format {
            kind: IEEE_FLOAT,
            channels,
            container_bytes: 4,
            valid_bits: 32,
            rate,
            channel_mask: if channels == 2 { 3 } else { 0 },
        }
    }

    #[test]
    fn formats_are_checked() {
        let f = float(2, 48_000.0);
        assert_eq!(f.checked(), Some(f));
        assert!(f.is_float32());
        assert_eq!(f.frame_bytes(), 8);
        for bad in [
            Format { channels: 0, ..f },
            Format { channels: 65, ..f },
            Format {
                container_bytes: 0,
                ..f
            },
            Format { valid_bits: 33, ..f },
            Format { rate: 0.0, ..f },
            Format { rate: f32::NAN, ..f },
        ] {
            assert_eq!(bad.checked(), None, "{bad:?}");
        }
        let pcm16 = Format {
            kind: PCM,
            container_bytes: 2,
            valid_bits: 16,
            ..f
        };
        assert!(!pcm16.is_float32());
        assert_eq!(pcm16.frame_bytes(), 4);
        // 24 bits in 32: not float either.
        assert!(!Format { valid_bits: 24, ..f }.is_float32());
    }

    #[test]
    fn formats_read_well_in_the_log() {
        let f = float(2, 48_000.0);
        assert_eq!(f.to_string(), "48000 Hz, 2 channels, 32-bit float");
        let pcm24 = Format {
            kind: PCM,
            valid_bits: 24,
            ..float(6, 44_100.0)
        };
        assert_eq!(pcm24.to_string(), "44100 Hz, 6 channels, 24-bit integer in 4 bytes");
        let odd = Format { kind: 7, ..f };
        assert_eq!(
            odd.to_string(),
            "48000 Hz, 2 channels, 32 bits in 4 bytes, of kind 00000000000000000000000000000007"
        );
    }

    #[test]
    fn the_output_follows_the_input() {
        let a = float(2, 48_000.0);
        let b = float(2, 44_100.0);
        assert_eq!(verdict(Some(a), None), Verdict::Accept);
        assert_eq!(verdict(Some(a), Some(Some(a))), Verdict::Accept);
        assert_eq!(verdict(Some(a), Some(Some(b))), Verdict::SuggestOpposite);
        assert_eq!(
            verdict(Some(a), Some(Some(float(6, 48_000.0)))),
            Verdict::SuggestOpposite
        );
        // Compressed or unreadable, on either side.
        assert_eq!(verdict(None, None), Verdict::Refuse);
        assert_eq!(verdict(None, Some(Some(a))), Verdict::Refuse);
        assert_eq!(verdict(Some(a), Some(None)), Verdict::Refuse);
        // Formats that are not processed still pass.
        let pcm = Format {
            kind: 1,
            container_bytes: 2,
            valid_bits: 16,
            ..a
        };
        assert_eq!(verdict(Some(pcm), Some(Some(pcm))), Verdict::Accept);
    }
}
