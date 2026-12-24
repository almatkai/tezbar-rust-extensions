//! Unbiased numbers from the operating system's secure random source.

fn system() -> Result<u64, String> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes)
        .map_err(|_| "Your system's secure random source is not available. Try again.")?;
    Ok(u64::from_ne_bytes(bytes))
}

/// A whole number from 0 to `last`, both included. Values above the largest even multiple of
/// the range are drawn again, because folding them in would favour the low results.
fn up_to(last: u64, mut draw: impl FnMut() -> Result<u64, String>) -> Result<u64, String> {
    let Some(size) = last.checked_add(1) else {
        return draw();
    };
    let excess = (u64::MAX % size + 1) % size;
    loop {
        let value = draw()?;
        if value <= u64::MAX - excess {
            return Ok(value % size);
        }
    }
}

/// A whole number from `min` to `max`, both included. `min` must not be above `max`.
pub fn between(min: i64, max: i64) -> Result<i64, String> {
    let offset = up_to(max.wrapping_sub(min) as u64, system)?;
    Ok(min.wrapping_add(offset as i64))
}

pub fn pick<T: Copy>(items: &[T]) -> Result<T, String> {
    let last = items.len().checked_sub(1).ok_or("Nothing to choose from")?;
    let index = up_to(last as u64, system)? as usize;
    items.get(index).copied().ok_or_else(|| "Nothing to choose from".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_that_would_bias_the_result_are_drawn_again() {
        // 2^64 is 4 more than a multiple of 6, so the top four values are not usable.
        let mut draws = [u64::MAX, u64::MAX - 3, u64::MAX - 4].into_iter();
        let value = up_to(5, || draws.next().ok_or_else(|| "too many draws".into()));
        assert_eq!(value, Ok(5));
        assert_eq!(draws.next(), None);
        // A power of two divides the space evenly: nothing is rejected.
        assert_eq!(up_to(1, || Ok(u64::MAX)), Ok(1));
        assert_eq!(up_to(u64::MAX, || Ok(u64::MAX)), Ok(u64::MAX));
    }

    #[test]
    fn every_result_is_reachable_and_in_range() {
        let mut seen = [0u32; 6];
        for _ in 0..6000 {
            seen[(between(-2, 3).unwrap() + 2) as usize] += 1;
        }
        // Expected 1000 each; the chance of leaving this band is below one in a billion.
        assert!(seen.iter().all(|n| (750..1250).contains(n)), "{seen:?}");
        assert_eq!(between(7, 7), Ok(7));
        between(i64::MIN, i64::MAX).unwrap();
        assert!((i64::MAX - 1..=i64::MAX).contains(&between(i64::MAX - 1, i64::MAX).unwrap()));
    }

    #[test]
    fn a_failing_source_is_an_error() {
        assert!(up_to(5, || Err("broken".into())).is_err());
        assert!(pick::<u8>(&[]).is_err());
    }
}