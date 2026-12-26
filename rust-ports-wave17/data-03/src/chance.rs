//! Random choices from the secure random source of the system, all equally likely.

const NO_SOURCE: &str = "The random source of the system is not available";

pub fn fill(bytes: &mut [u8]) -> Result<(), String> {
    getrandom::fill(bytes).map_err(|_| NO_SOURCE.into())
}

/// A whole number below `limit`.
pub fn below(limit: usize) -> Result<usize, String> {
    let limit = u64::try_from(limit).ok().filter(|n| *n > 0).ok_or("There is nothing to choose from")?;
    // Numbers above the last full multiple of `limit` would favour small results.
    let fair = u64::MAX - u64::MAX % limit;
    loop {
        let mut bytes = [0u8; 8];
        fill(&mut bytes)?;
        let number = u64::from_le_bytes(bytes);
        if number < fair {
            return usize::try_from(number % limit).map_err(|_| NO_SOURCE.into());
        }
    }
}

/// A whole number from `first` to `last`, both included.
pub fn between(first: usize, last: usize) -> Result<usize, String> {
    Ok(first + below(last.saturating_sub(first) + 1)?)
}

pub fn pick<T>(all: &[T]) -> Result<&T, String> {
    all.get(below(all.len())?).ok_or_else(|| NO_SOURCE.into())
}

pub fn digits(count: usize) -> Result<Vec<u8>, String> {
    (0..count).map(|_| u8::try_from(below(10)?).map_err(|_| NO_SOURCE.into())).collect()
}

/// Random bytes as hexadecimal text.
pub fn hex(bytes: usize) -> Result<String, String> {
    let mut raw = vec![0; bytes];
    fill(&mut raw)?;
    Ok(raw.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_value_is_reached_and_no_other() {
        let mut seen = [0; 5];
        for _ in 0..2000 {
            seen[below(5).unwrap()] += 1;
        }
        // Each value is expected 400 times; 250 is more than eight standard deviations away.
        assert!(seen.iter().all(|n| *n > 250), "{seen:?}");
        assert!(below(0).is_err() && pick::<u8>(&[]).is_err());
        assert_eq!((between(7, 7), digits(12).unwrap().len(), hex(16).unwrap().len()), (Ok(7), 12, 32));
        assert!((0..200).all(|_| (3..=5).contains(&between(3, 5).unwrap())));
    }
}
