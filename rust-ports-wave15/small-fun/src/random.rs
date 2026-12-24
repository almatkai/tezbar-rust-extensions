//! Uniform random numbers from the operating system's secure source.

/// Gives a number from 0 up to, but not including, its argument. Tests pass a scripted one.
pub type Source<'a> = &'a mut dyn FnMut(u64) -> Result<u64, String>;

/// A uniform number in `0..limit`. Draws that would favour small results are thrown away.
pub fn below(limit: u64) -> Result<u64, String> {
    if limit == 0 {
        return Err("Nothing to choose from".into());
    }
    let last_fair = u64::MAX - (u64::MAX % limit + 1) % limit;
    loop {
        let mut bytes = [0u8; 8];
        getrandom::fill(&mut bytes).map_err(|_| "The system could not produce random numbers")?;
        let drawn = u64::from_le_bytes(bytes);
        if drawn <= last_fair {
            return Ok(drawn % limit);
        }
    }
}

pub fn pick<'t, T>(items: &'t [T], random: Source) -> Result<&'t T, String> {
    let index = random(items.len() as u64)?;
    items.get(index as usize).ok_or_else(|| "Nothing to choose from".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_value_appears_and_none_is_out_of_range() {
        let mut seen = [0u32; 6];
        for _ in 0..6000 {
            seen[below(6).unwrap() as usize] += 1;
        }
        // Six standard deviations around the expected 1000.
        assert!(seen.iter().all(|n| (820..1180).contains(n)), "{seen:?}");
        assert_eq!(below(1), Ok(0));
        assert!(below(0).is_err() && below(u64::MAX).is_ok());
        assert!(pick::<u8>(&[], &mut below).is_err());
    }
}
