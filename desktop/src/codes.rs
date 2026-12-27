//! Spotting a login code in a notification, so one press copies it.

const HINTS: &[&str] = &["code", "otp", "passcode", "verification", "verify", "one-time", "one time", "2fa", "pin", "log in", "login", "sign in"];

pub fn find(title: &str, text: &str) -> Option<String> {
    let all = format!("{title} {text}");
    let low = all.to_lowercase();
    let hinted = HINTS.iter().any(|h| {
        low.match_indices(h).any(|(i, _)| {
            // Whole words only, or "shopping" would count as "pin".
            let before = low[..i].chars().next_back();
            let after = low[i + h.len()..].chars().next();
            !before.is_some_and(char::is_alphabetic) && !after.is_some_and(char::is_alphabetic)
        })
    });
    if !hinted {
        return None;
    }
    let c: Vec<char> = all.chars().collect();
    let mut best: Option<(i32, String)> = None;
    let mut i = 0;
    while i < c.len() {
        if !c[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        let mut digits = String::new();
        while i < c.len() && (c[i].is_ascii_digit() || (matches!(c[i], '-' | ' ') && digits.len() == 3 && c.len() > i + 3 && c[i + 1..=i + 3].iter().all(|x| x.is_ascii_digit()))) {
            if c[i].is_ascii_digit() {
                digits.push(c[i]);
            }
            i += 1;
        }
        let before = start.checked_sub(1).map(|j| c[j]);
        let before2 = start.checked_sub(2).map(|j| c[j]);
        let after = c.get(i).copied();
        let after2 = c.get(i + 1).copied();
        let part_of_more = before.is_some_and(|b| b.is_alphabetic() && b != 'G' || matches!(b, '+' | '$' | '€' | '£' | '*' | '/' | '#'))
            || (matches!(before, Some('.' | ',' | ':' | '-')) && before2.is_some_and(|x| x.is_ascii_alphanumeric()) && before != Some(':') && before2 != Some('G'))
            || (before == Some(':') && before2.is_some_and(|x| x.is_ascii_digit()))
            || after.is_some_and(|a| a.is_alphabetic() || matches!(a, '%' | '/'))
            || (matches!(after, Some('.' | ',' | ':' | '-')) && after2.is_some_and(|x| x.is_ascii_digit()));
        if part_of_more || !(4..=8).contains(&digits.len()) {
            continue;
        }
        let year = digits.len() == 4 && (digits.starts_with("19") || digits.starts_with("20"));
        let score = match digits.len() { 6 => 3, 4 | 5 | 8 => 2, _ => 1 } - if year { 2 } else { 0 };
        if best.as_ref().is_none_or(|b| score > b.0) {
            best = Some((score, digits));
        }
    }
    best.map(|b| b.1)
}

#[cfg(test)]
mod tests {
    use super::find;
    #[test]
    fn finds_codes() {
        for (t, want) in [
            ("Your verification code is 482913", "482913"),
            ("G-482913 is your Google verification code.", "482913"),
            ("Your code: 123-456. Don't share it.", "123456"),
            ("OTP 4821 for LKR 2500.00 at Keells", "4821"),
            ("Use 77120 to log in", "77120"),
        ] {
            assert_eq!(find("Msg", t).as_deref(), Some(want), "{t}");
        }
    }
    #[test]
    fn ignores_the_rest() {
        for t in ["See you at 1830", "Shopping list 4821", "Call +94771234567 to verify", "Meeting code moved to 10:30", "Your order 48291 shipped"] {
            assert_eq!(find("Msg", t), None, "{t}");
        }
    }
}
