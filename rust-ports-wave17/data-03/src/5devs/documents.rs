//! Brazilian document numbers with their published check digits.
use crate::chance;

fn weighted(digits: &[u8], weights: &[u32]) -> u32 {
    digits.iter().zip(weights).map(|(digit, weight)| u32::from(*digit) * weight).sum()
}

fn digit(number: u32) -> u8 {
    u8::try_from(number % 10).unwrap_or_default()
}

/// The usual check digit: 11 minus the rest of a division by 11, and 0 where that has two digits.
fn eleven(digits: &[u8], weights: &[u32]) -> u8 {
    match 11 - weighted(digits, weights) % 11 {
        10 | 11 => 0,
        check => digit(check),
    }
}

/// Puts digits (or a check letter) in place of each `#`.
fn shape(pattern: &str, digits: &[u8]) -> String {
    let mut digits = digits.iter();
    pattern.chars().filter_map(|c| if c == '#' { digits.next().map(|d| char::from(b'0' + d)) } else { Some(c) }).collect()
}

/// Appends a check digit for each row of weights, each over all digits before it.
fn close(mut digits: Vec<u8>, rows: &[&[u32]]) -> Vec<u8> {
    for weights in rows {
        let check = eleven(&digits, weights);
        digits.push(check);
    }
    digits
}

fn close_cpf(base: Vec<u8>) -> Vec<u8> {
    close(base, &[&[10, 9, 8, 7, 6, 5, 4, 3, 2], &[11, 10, 9, 8, 7, 6, 5, 4, 3, 2]])
}

fn close_cnpj(base: Vec<u8>) -> Vec<u8> {
    close(base, &[&[5, 4, 3, 2, 9, 8, 7, 6, 5, 4, 3, 2], &[6, 5, 4, 3, 2, 9, 8, 7, 6, 5, 4, 3, 2]])
}

pub fn cpf() -> Result<String, String> {
    Ok(shape("###.###.###-##", &close_cpf(chance::digits(9)?)))
}

/// A company number of the head office, branch 0001.
pub fn cnpj() -> Result<String, String> {
    let mut base = chance::digits(8)?;
    base.extend([0, 0, 0, 1]);
    Ok(shape("##.###.###/####-##", &close_cnpj(base)))
}

/// The check character of an identity card of São Paulo.
fn rg_check(base: &[u8]) -> char {
    match 11 - weighted(base, &[2, 3, 4, 5, 6, 7, 8, 9]) % 11 {
        10 => 'X',
        11 => '0',
        check => char::from(b'0' + digit(check)),
    }
}

pub fn rg() -> Result<String, String> {
    let base = chance::digits(8)?;
    Ok(format!("{}-{}", shape("##.###.###", &base), rg_check(&base)))
}

fn renavam_check(base: &[u8]) -> u8 {
    digit(weighted(base, &[3, 2, 9, 8, 7, 6, 5, 4, 3, 2]) * 10 % 11 % 10)
}

pub fn renavam() -> Result<String, String> {
    let mut digits = chance::digits(10)?;
    digits.push(renavam_check(&digits));
    Ok(shape("##########-#", &digits))
}

/// A plate of the Mercosul pattern, LLLNLNN.
pub fn plate() -> Result<String, String> {
    let letter = || Ok::<_, String>(char::from(*chance::pick(b"ABCDEFGHIJKLMNOPQRSTUVWXYZ")?));
    let number = || Ok::<_, String>(char::from(*chance::pick(b"0123456789")?));
    Ok(format!("{}{}{}-{}{}{}{}", letter()?, letter()?, letter()?, number()?, letter()?, number()?, number()?))
}

fn luhn_check(base: &[u8]) -> u8 {
    let sum: u32 = base
        .iter()
        .rev()
        .enumerate()
        .map(|(index, digit)| match u32::from(*digit) * if index % 2 == 0 { 2 } else { 1 } {
            double if double > 9 => double - 9,
            single => single,
        })
        .sum();
    digit((10 - sum % 10) % 10)
}

/// A made-up card number: 4 for Visa, 51 to 55 for MasterCard, 16 digits.
pub fn card(visa: bool) -> Result<String, String> {
    let mut digits = if visa { vec![4] } else { vec![5, *chance::pick(&[1, 2, 3, 4, 5])?] };
    digits.extend(chance::digits(15 - digits.len())?);
    digits.push(luhn_check(&digits));
    Ok(shape("####-####-####-####", &digits))
}

/// The states whose registration numbers are made here.
const STATES: [&str; 7] = ["SP", "RJ", "PR", "RS", "SC", "CE", "MG"];

/// Completes the registration number of a state from its free digits. `free` says how many it takes.
fn registration(state: &str, mut base: Vec<u8>) -> String {
    match state {
        // Two check digits, at the ninth and the twelfth place, each the last digit of the rest.
        "SP" => {
            let last = base.split_off(8);
            base.push(digit(weighted(&base, &[1, 3, 4, 5, 6, 7, 8, 10]) % 11));
            base.extend(last);
            base.push(digit(weighted(&base, &[3, 2, 10, 9, 8, 7, 6, 5, 4, 3, 2]) % 11));
            shape("###.###.###.###", &base)
        }
        "RJ" => shape("##.###.##-#", &close(base, &[&[2, 7, 6, 5, 4, 3, 2]])),
        "PR" => shape("###.#####-##", &close(base, &[&[3, 2, 7, 6, 5, 4, 3, 2], &[4, 3, 2, 7, 6, 5, 4, 3, 2]])),
        "RS" => shape("###/#######", &close(base, &[&[2, 9, 8, 7, 6, 5, 4, 3, 2]])),
        "SC" => shape("###.###.###", &close(base, &[&[9, 8, 7, 6, 5, 4, 3, 2]])),
        "CE" => shape("########-#", &close(base, &[&[9, 8, 7, 6, 5, 4, 3, 2]])),
        // The first check digit counts a zero after the town and adds the digits of the products.
        _ => {
            let mut wide = base.clone();
            wide.insert(3.min(wide.len()), 0);
            let sum: u32 = wide.iter().enumerate().map(|(index, d)| u32::from(*d) * if index % 2 == 0 { 1 } else { 2 }).map(|n| n / 10 + n % 10).sum();
            base.push(digit((10 - sum % 10) % 10));
            shape("###.###.###/####", &close(base, &[&[3, 2, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2]]))
        }
    }
}

/// How many digits are free, and the digits every number of the state begins with.
fn free(state: &str) -> (&'static [u8], usize) {
    match state {
        "SP" => (&[1], 9),
        "RJ" => (&[], 7),
        "PR" => (&[], 8),
        "RS" => (&[2], 8),
        "SC" => (&[2, 5], 6),
        "CE" => (&[0, 6], 6),
        _ => (&[0, 6, 2], 8),
    }
}

/// A state registration number of one of the states.
pub fn state_registration() -> Result<String, String> {
    let state = chance::pick(&STATES)?;
    let (start, count) = free(state);
    let mut base = start.to_vec();
    base.extend(chance::digits(count)?);
    Ok(registration(state, base))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn digits(text: &str) -> Vec<u8> {
        text.bytes().filter(u8::is_ascii_digit).map(|c| c - b'0').collect()
    }

    fn base(text: &str, count: usize) -> Vec<u8> {
        digits(text)[..count].to_vec()
    }

    #[test]
    fn published_example_numbers() {
        for known in ["529.982.247-25", "111.444.777-35"] {
            assert_eq!(shape("###.###.###-##", &close_cpf(base(known, 9))), known);
        }
        assert_eq!(shape("##.###.###/####-##", &close_cnpj(base("11.222.333/0001-81", 12))), "11.222.333/0001-81");
        assert_eq!(renavam_check(&base("00639884962", 10)), 2);
        assert_eq!(luhn_check(&base("4111111111111111", 15)), 1);
        assert_eq!(luhn_check(&base("5555555555554444", 15)), 4);
    }

    #[test]
    fn published_example_numbers_of_the_states() {
        for (state, known, count) in [
            ("RJ", "99.999.99-3", 7),
            ("PR", "123.45678-50", 8),
            ("RS", "224/3658792", 9),
            ("SC", "251.040.852", 8),
            ("CE", "06000001-5", 8),
            ("MG", "062.307.904/0081", 11),
        ] {
            assert_eq!(registration(state, base(known, count)), known, "{state}");
        }
        let mut sao_paulo = base("110.042.490.114", 11);
        sao_paulo.remove(8);
        assert_eq!(registration("SP", sao_paulo), "110.042.490.114");
        for state in STATES {
            let (start, count) = free(state);
            let free = [start.to_vec(), chance::digits(count).unwrap()].concat();
            assert!(!registration(state, free).contains('#'), "{state}");
        }
    }

    /// No independent example was found, so this only follows the rule by hand:
    /// 1*2 = 2, 11 - 2 = 9; 1*2 + 8*... = 1 leaves 10, an X; a sum of 0 leaves 11, a 0.
    #[test]
    fn identity_cards_follow_the_rule_of_sao_paulo() {
        assert_eq!(rg_check(&[1, 0, 0, 0, 0, 0, 0, 0]), '9');
        assert_eq!(rg_check(&[6, 0, 0, 0, 0, 0, 0, 0]), 'X');
        assert_eq!(rg_check(&[0; 8]), '0');
    }

    #[test]
    fn made_up_numbers_check_out() {
        for _ in 0..300 {
            let (cpf, cnpj, renavam) = (digits(&cpf().unwrap()), digits(&cnpj().unwrap()), digits(&renavam().unwrap()));
            assert_eq!(close_cpf(cpf[..9].to_vec()), cpf);
            assert_eq!((close_cnpj(cnpj[..12].to_vec()), &cnpj[8..12]), (cnpj.clone(), &[0, 0, 0, 1][..]));
            assert_eq!(renavam_check(&renavam[..10]), renavam[10]);
            let (visa, master) = (digits(&card(true).unwrap()), digits(&card(false).unwrap()));
            assert!(visa.len() == 16 && visa[0] == 4 && luhn_check(&visa[..15]) == visa[15]);
            assert!(master.len() == 16 && master[0] == 5 && (1..=5).contains(&master[1]) && luhn_check(&master[..15]) == master[15]);
            let plate = plate().unwrap();
            let kinds: String = plate.chars().map(|c| if c.is_ascii_uppercase() { 'L' } else if c.is_ascii_digit() { 'N' } else { c }).collect();
            assert_eq!(kinds, "LLL-NLNN");
            assert_eq!(rg().unwrap().len(), 12);
            assert!(!state_registration().unwrap().contains('#'));
        }
    }
}
