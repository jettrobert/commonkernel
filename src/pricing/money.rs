//! Money as integers: picodollars (1 pUSD = $0.000000000001). No floats in the money path.
//!
//! A price of $X per million tokens is X × 10⁶ pUSD per token ($0.006/M = 6,000 pUSD/token), so
//! any price with up to six decimals is exact. Token counts are integers; costs are summed in
//! `i128` and only rounded for display.

/// Picodollars.
pub type Pusd = i128;

pub const PUSD_PER_USD: Pusd = 1_000_000_000_000;

/// A decimal string (as written in the price data, e.g. `0.0028`, `1.32`, `5e-05`) times
/// `10^scale`, as an integer. Returns the value and whether it was exact (false means digits
/// beyond the scale were rounded half-up).
pub fn scaled(decimal: &str, scale: u32) -> Option<(Pusd, bool)> {
    let s = decimal.trim();
    let (neg, s) = s.strip_prefix('-').map_or((false, s), |r| (true, r));
    let (mantissa, exp) = match s.split_once(['e', 'E']) {
        Some((m, e)) => (m, e.parse::<i32>().ok()?),
        None => (s, 0),
    };
    let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if int.is_empty() && frac.is_empty() {
        return None;
    }
    let digits: String = format!("{int}{frac}");
    if !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    // value = digits × 10^(exp − len(frac)); we want value × 10^scale.
    let shift = exp - frac.len() as i32 + scale as i32;
    let mut n: Pusd = digits.trim_start_matches('0').parse().unwrap_or(0);
    let mut exact = true;
    if shift >= 0 {
        n = n.checked_mul(10i128.checked_pow(shift as u32)?)?;
    } else {
        let div = 10i128.checked_pow((-shift) as u32)?;
        let rem = n % div;
        n /= div;
        if rem != 0 {
            exact = false;
            if rem * 2 >= div {
                n += 1;
            }
        }
    }
    Some((if neg { -n } else { n }, exact))
}

/// Exact dollars from picodollars, trailing zeros trimmed: `$0.0001548`.
pub fn usd_exact(p: Pusd) -> String {
    let sign = if p < 0 { "-" } else { "" };
    let p = p.abs();
    let whole = p / PUSD_PER_USD;
    let frac = format!("{:012}", p % PUSD_PER_USD);
    let frac = frac.trim_end_matches('0');
    if frac.is_empty() {
        format!("{sign}${whole}")
    } else {
        format!("{sign}${whole}.{frac}")
    }
}

/// Short dollars for tables: four significant digits below $1 (so a single cheap call reads
/// `$0.0001548`, never `$0.0000`), cents from $1 up.
pub fn usd_short(p: Pusd) -> String {
    let sign = if p < 0 { "-" } else { "" };
    let a = p.abs();
    if a >= PUSD_PER_USD {
        let cents = (a + PUSD_PER_USD / 200) / (PUSD_PER_USD / 100);
        return format!("{sign}${}.{:02}", cents / 100, cents % 100);
    }
    if a == 0 {
        return "$0".into();
    }
    let digits = a.to_string().len() as u32;
    let unit = 10i128.pow(digits.saturating_sub(4));
    let rounded = (a + unit / 2) / unit * unit;
    format!("{sign}{}", usd_exact(rounded))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimals_to_picodollars_per_token() {
        // $/Mtok × 10^6 = pUSD/token.
        assert_eq!(scaled("0.006", 6), Some((6_000, true)));
        assert_eq!(scaled("0.0028", 6), Some((2_800, true)));
        assert_eq!(scaled("1.32", 6), Some((1_320_000, true)));
        assert_eq!(scaled("0.003625", 6), Some((3_625, true)));
        assert_eq!(scaled("5e-05", 6), Some((50, true)));
        assert_eq!(scaled("3", 6), Some((3_000_000, true)));
        assert_eq!(scaled("0.041666666666666664", 6), Some((41_667, false)));
    }

    #[test]
    fn display() {
        assert_eq!(usd_exact(154_800_000), "$0.0001548");
        assert_eq!(usd_exact(5 * PUSD_PER_USD), "$5");
        assert_eq!(usd_short(154_800_000), "$0.0001548");
        assert_eq!(usd_short(70_200_000), "$0.0000702");
        assert_eq!(usd_short(123_456_789_000), "$0.1235");
        assert_eq!(usd_short(5 * PUSD_PER_USD + 4_999_000_000), "$5.00");
        assert_eq!(usd_short(0), "$0");
    }
}
