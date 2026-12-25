//! Name ordering for folder cards and left/right stepping.
//!
//! Plain string order puts `file10` before `file2`, which is never what a
//! person clicking through files expects. Digit runs are compared by value
//! instead, everything else case-insensitively; the case-sensitive spelling is
//! only a tie-breaker so `A.txt` and `a.txt` keep a stable order.

use std::cmp::Ordering;

/// Case-insensitive natural order: `img2` before `img10`.
pub fn natural_cmp(left: &str, right: &str) -> Ordering {
    let a: Vec<char> = left.chars().flat_map(|ch| ch.to_lowercase()).collect();
    let b: Vec<char> = right.chars().flat_map(|ch| ch.to_lowercase()).collect();

    let mut i = 0;
    let mut j = 0;

    while i < a.len() && j < b.len() {
        if a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            let start_a = i;
            let start_b = j;
            while i < a.len() && a[i].is_ascii_digit() {
                i += 1;
            }
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }

            let digits_a = &a[start_a..i];
            let digits_b = &b[start_b..j];
            let trimmed_a = trim_zeros(digits_a);
            let trimmed_b = trim_zeros(digits_b);

            // Longer significant run means a larger number (no leading zeros).
            match trimmed_a.len().cmp(&trimmed_b.len()) {
                Ordering::Equal => {}
                other => return other,
            }
            match trimmed_a.cmp(trimmed_b) {
                Ordering::Equal => {}
                other => return other,
            }
            // Same value: fewer leading zeros first, so `1` precedes `01`.
            match digits_a.len().cmp(&digits_b.len()) {
                Ordering::Equal => {}
                other => return other,
            }
            continue;
        }

        match a[i].cmp(&b[j]) {
            Ordering::Equal => {
                i += 1;
                j += 1;
            }
            other => return other,
        }
    }

    a.len().cmp(&b.len()).then_with(|| {
        // Same when folded; fall back to the exact spelling for stability.
        left.cmp(right)
    })
}

fn trim_zeros(digits: &[char]) -> &[char] {
    let first = digits
        .iter()
        .position(|digit| *digit != '0')
        .unwrap_or(digits.len());
    &digits[first..]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sorted(names: &[&str]) -> Vec<String> {
        let mut owned: Vec<String> = names.iter().map(|name| name.to_string()).collect();
        owned.sort_by(|a, b| natural_cmp(a, b));
        owned
    }

    #[test]
    fn numbers_compare_by_value() {
        assert_eq!(
            sorted(&["img10.png", "img2.png", "img1.png", "img20.png"]),
            vec!["img1.png", "img2.png", "img10.png", "img20.png"]
        );
    }

    #[test]
    fn case_is_ignored_first() {
        assert_eq!(
            sorted(&["b.txt", "A.txt", "a.txt", "C.txt"]),
            vec!["A.txt", "a.txt", "b.txt", "C.txt"]
        );
    }

    #[test]
    fn leading_zeros_do_not_break_the_value() {
        let order = sorted(&["1.txt", "01.txt", "001.txt", "2.txt"]);
        assert_eq!(order, vec!["1.txt", "01.txt", "001.txt", "2.txt"]);
    }

    #[test]
    fn embedded_numbers_in_mixed_names() {
        assert_eq!(
            sorted(&["第10章.md", "第2章.md", "第1章.md"]),
            vec!["第1章.md", "第2章.md", "第10章.md"]
        );
    }

    #[test]
    fn empty_and_equal_names() {
        assert_eq!(natural_cmp("", ""), Ordering::Equal);
        assert_eq!(natural_cmp("same", "same"), Ordering::Equal);
        assert_eq!(natural_cmp("", "a"), Ordering::Less);
    }
}
