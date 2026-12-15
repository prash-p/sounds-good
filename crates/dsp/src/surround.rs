//! Mixing 5.1 and 7.1 sound down to stereo, dialogue first.
//!
//! Films carry their dialogue in the centre channel. The usual down-mix
//! (ITU-R BS.775, and what players and sound servers do) adds the centre to
//! both sides 3 dB down, as it does the surround channels, so dialogue
//! competes with effects and music on equal terms. Here the centre goes in at
//! full level: dialogue comes out 3 dB clearer against everything else
//! before any processing.
//!
//! The LFE channel goes in 6 dB down, so that bass effects are not lost on
//! headphones; nothing is normalised, as the processing that follows sets
//! the level and keeps the peaks in check.

/// Channel layouts the mix-down knows, by channel count:
///
/// | channels | order                                   |
/// |----------|-----------------------------------------|
/// | 6        | FL FR FC LFE SL SR (or RL RR)           |
/// | 8        | FL FR FC LFE RL RR SL SR                |
///
/// Other counts are taken as stereo pairs (1 and 2 to left and right, 3 and
/// 4 too, and so on); mono goes to both sides.
pub fn mix_down(input: &[f32], channels: usize, output: &mut [f32]) {
    let gains = gains(channels);
    for (frame, out) in input.chunks_exact(channels).zip(output.chunks_exact_mut(2)) {
        let mut left = 0.0;
        let mut right = 0.0;
        for (s, (l, r)) in frame.iter().zip(gains.iter().copied()) {
            left += s * l;
            right += s * r;
        }
        out[0] = left;
        out[1] = right;
    }
}

const CENTRE: f32 = 1.0;
const SURROUND: f32 = std::f32::consts::FRAC_1_SQRT_2;
const LFE: f32 = 0.5;

/// What each channel adds to the left and the right output.
fn gains(channels: usize) -> [(f32, f32); crate::MAX_CHANNELS] {
    let mut g = [(0.0, 0.0); crate::MAX_CHANNELS];
    match channels {
        1 => g[0] = (1.0, 1.0),
        6 | 8 => {
            g[0] = (1.0, 0.0);
            g[1] = (0.0, 1.0);
            g[2] = (CENTRE, CENTRE);
            g[3] = (LFE, LFE);
            for (i, gain) in g.iter_mut().enumerate().take(channels).skip(4) {
                *gain = if i % 2 == 0 { (SURROUND, 0.0) } else { (0.0, SURROUND) };
            }
        }
        _ => {
            for (i, gain) in g.iter_mut().enumerate().take(channels.min(crate::MAX_CHANNELS)) {
                *gain = if i % 2 == 0 { (1.0, 0.0) } else { (0.0, 1.0) };
            }
        }
    }
    g
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one_frame(channels: usize, channel: usize) -> [f32; 2] {
        let mut input = vec![0.0; channels];
        input[channel] = 1.0;
        let mut out = [0.0; 2];
        mix_down(&input, channels, &mut out);
        out
    }

    #[test]
    fn stereo_in_the_front_comes_out_unchanged() {
        for channels in [2, 6, 8] {
            let mut input = vec![0.0; channels * 3];
            for (i, frame) in input.chunks_exact_mut(channels).enumerate() {
                frame[0] = 0.1 * i as f32;
                frame[1] = -0.2 * i as f32;
            }
            let mut out = [9.0; 6];
            mix_down(&input, channels, &mut out);
            assert_eq!(out, [0.0, -0.0, 0.1, -0.2, 0.2, -0.4], "{channels} channels");
        }
    }

    #[test]
    fn the_centre_goes_in_louder_than_the_surrounds() {
        for channels in [6, 8] {
            assert_eq!(one_frame(channels, 2), [1.0, 1.0]);
            assert_eq!(one_frame(channels, 3), [0.5, 0.5]);
            for ch in 4..channels {
                let expected = if ch % 2 == 0 { [SURROUND, 0.0] } else { [0.0, SURROUND] };
                assert_eq!(one_frame(channels, ch), expected, "channel {ch} of {channels}");
            }
        }
        // Against the usual mix-down, dialogue gains 3 dB on the rest.
        let raised = 20.0 * (CENTRE / SURROUND).log10();
        assert!((raised - 3.01).abs() < 0.01);
    }

    #[test]
    fn other_layouts_go_to_the_sides_in_pairs() {
        assert_eq!(one_frame(1, 0), [1.0, 1.0]);
        assert_eq!(one_frame(4, 2), [1.0, 0.0]);
        assert_eq!(one_frame(4, 3), [0.0, 1.0]);
    }
}
