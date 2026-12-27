//! Shared arithmetic for producing and independently verifying a quote.
//! Prices are USD per million units. A missing price is valid only for
//! an unused component. No component or intermediate is rounded to fit.
use crate::{Components, Usage};
use rust_decimal::Decimal;

/// Decimal::checked_mul may silently round at the coefficient or scale
/// limit. Cancel only exact powers of ten before multiplying the integers.
pub fn exact_product(a: Decimal, b: Decimal) -> Option<Decimal> {
    if a.is_zero() || b.is_zero() {
        return Some(Decimal::ZERO);
    }
    let mut scale = a.scale() + b.scale();
    let (mut x, mut y) = (a.mantissa(), b.mantissa());
    while scale > 0 {
        let (left, right) = if x % 10 == 0 {
            (10, 1)
        } else if y % 10 == 0 {
            (1, 10)
        } else if x % 2 == 0 && y % 5 == 0 {
            (2, 5)
        } else if x % 5 == 0 && y % 2 == 0 {
            (5, 2)
        } else {
            break;
        };
        x /= left;
        y /= right;
        scale -= 1;
    }
    Decimal::try_from_i128_with_scale(x.checked_mul(y)?, scale).ok()
}

pub(crate) fn component_amounts(
    row: &Usage,
    units: [Option<Decimal>; 4],
    tier: Decimal,
    provider: Decimal,
) -> Option<[Decimal; 4]> {
    let mut amounts = [Decimal::ZERO; 4];
    let counts = [row.input, row.output, row.cache_read, row.cache_write];
    let per_token = Decimal::new(1, 6);
    for (i, count) in counts.into_iter().enumerate() {
        if count == 0 {
            continue;
        }
        let base = exact_product(units[i]?, Decimal::from(count))?;
        let price = exact_product(exact_product(base, tier)?, provider)?;
        let usd = exact_product(price, per_token)?;
        if usd.scale() > 18 {
            return None;
        }
        amounts[i] = usd;
    }
    Some(amounts)
}

impl Components {
    pub fn charge(
        row: &Usage,
        units: [Option<Decimal>; 4],
        tier: Decimal,
        provider: Decimal,
    ) -> Option<(Self, String)> {
        let [input, output, cache_read, cache_write] =
            component_amounts(row, units, tier, provider)?.map(|v| v.to_string());
        let parts = Self {
            input,
            output,
            cache_read,
            cache_write,
        };
        let total = parts.sum().ok()?.normalize().to_string();
        Some((parts, total))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_products_preserve_trailing_zeros_but_never_round() {
        let tiny = Decimal::new(1, 28);
        let half = Decimal::new(5, 1);
        assert_eq!(exact_product(tiny, half), None);
        assert_eq!(exact_product(Decimal::new(2, 28), half), Some(tiny));
        assert_eq!(exact_product(half, Decimal::new(2, 28)), Some(tiny));
        assert_eq!(exact_product(Decimal::MAX, half), None);
        assert_eq!(
            exact_product(Decimal::MAX, Decimal::new(100, 2)),
            Some(Decimal::MAX)
        );
        assert_eq!(exact_product(Decimal::MAX, Decimal::MAX), None);
        assert_eq!(exact_product(tiny, Decimal::ZERO), Some(Decimal::ZERO));
    }
}
