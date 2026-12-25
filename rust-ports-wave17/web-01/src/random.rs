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
            return usize::try_from(drawn % limit).map_err(|error| error.to_string());
        }
    }
}

/// `count` characters picked from `alphabet`.
pub fn characters(alphabet: &str, count: usize) -> Result<String, String> {
    let letters: Vec<char> = alphabet.chars().collect();
    (0..count).map(|_| below(letters.len()).map(|at| letters[at])).collect()
}

/// Every order is equally likely.
pub fn shuffle<T>(items: &mut [T]) -> Result<(), String> {
    for last in (1..items.len()).rev() {
        items.swap(last, below(last + 1)?);
    }
    Ok(())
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

    #[test]
    fn shuffling_keeps_every_item() {
        let mut items: Vec<u32> = (0..200).collect();
        shuffle(&mut items).unwrap();
        assert!(!items.is_sorted());
        items.sort_unstable();
        assert_eq!(items, (0..200).collect::<Vec<_>>());
        shuffle::<u8>(&mut []).unwrap();
        assert_eq!(characters("я", 3), Ok("яяя".into()));
    }
}
