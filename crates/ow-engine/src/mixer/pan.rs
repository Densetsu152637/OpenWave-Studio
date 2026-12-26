//! Pan laws and balance.

use std::f64::consts::FRAC_PI_2;

use ow_model::PanLaw;

/// `pan` limited to -1..1, with non-finite values read as the centre.
fn limit(pan: f64) -> f64 {
    if pan.is_finite() {
        pan.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

/// Left and right gains of a strip's pan stage for `pan` (-1 left to 1 right; out-of-range and
/// non-finite values are limited and read as centre).
///
/// A `mono` source (the same signal on both sides) is split by `law`, with `x = (pan + 1) / 2`
/// running from 0 (hard left) to 1 (hard right):
///
/// | law | left, right | centre |
/// | --- | --- | --- |
/// | [`PanLaw::Linear0Db`] | `min(1, 2(1 - x))`, `min(1, 2x)` | 0 dB |
/// | [`PanLaw::ConstantPower3Db`] | `cos(x pi/2)`, `sin(x pi/2)` | -3.01 dB |
/// | [`PanLaw::Compromise4_5Db`] | `sqrt((1 - x) cos(x pi/2))`, `sqrt(x sin(x pi/2))` | -4.52 dB |
/// | [`PanLaw::Linear6Db`] | `1 - x`, `x` | -6.02 dB |
///
/// Every law is `[1, 0]` hard left and `[0, 1]` hard right. A stereo source gets balance
/// whatever the law: see [`balance_gains`].
pub fn pan_gains(pan: f64, mono: bool, law: PanLaw) -> [f32; 2] {
    if !mono {
        return balance_gains(pan);
    }
    let x = (limit(pan) + 1.0) / 2.0;
    let (left, right) = match law {
        PanLaw::Linear0Db => ((2.0 * (1.0 - x)).min(1.0), (2.0 * x).min(1.0)),
        PanLaw::ConstantPower3Db => ((x * FRAC_PI_2).cos(), (x * FRAC_PI_2).sin()),
        PanLaw::Compromise4_5Db => (
            ((1.0 - x) * (x * FRAC_PI_2).cos()).max(0.0).sqrt(),
            (x * (x * FRAC_PI_2).sin()).max(0.0).sqrt(),
        ),
        PanLaw::Linear6Db => (1.0 - x, x),
    };
    [left as f32, right as f32]
}

/// Balance for a stereo signal: the side away from the pan direction is attenuated by
/// `cos(|pan| pi/2)` (silent at full pan) and the other side stays at unity, so the centre is
/// unity.
pub fn balance_gains(pan: f64) -> [f32; 2] {
    let pan = limit(pan);
    let side = |amount: f64| (amount * FRAC_PI_2).cos().max(0.0) as f32;
    [
        if pan > 0.0 { side(pan) } else { 1.0 },
        if pan < 0.0 { side(-pan) } else { 1.0 },
    ]
}
