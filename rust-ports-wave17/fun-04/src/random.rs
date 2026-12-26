//! Uniform random numbers from the operating system's secure source.

/// A uniform number in `0..limit`. Draws that would favour small results are thrown away.
pub fn below(limit: usize) -> Result<usize, String> {
    let limit = u64::try_from(limit).ok().filter(|limit| *limit > 0).ok_or("There is nothing to choose from")?;
    let last_fair = u64::MAX - (u64::MAX % limit + 1) % limit;
    loop {
        let mut bytes = [0u8; 8];
        getrandom::fill(&mut bytes).map_err(|_| "The system could not produce random numbers")?;
        let drawn = u64::from_le_bytes(bytes);
        if drawn <= last_fair {
            return usize::try_from(drawn % limit).map_err(|_| "That is too much to choose from".into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_value_appears_and_none_is_out_of_range() {
        let mut seen = [0u32; 6];
        for _ in 0..6000 {
            seen[below(6).unwrap()] += 1;
        }
        // Six standard deviations around the expected 1000.
        assert!(seen.iter().all(|n| (820..1180).contains(n)), "{seen:?}");
        assert_eq!(below(1), Ok(0));
        assert!(below(0).is_err());
    }
}
