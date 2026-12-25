//! Finding the name that a misspelt one was probably meant to be.

/// Puts the names with the fewest [`slips`] first. Names with equally many keep their order.
pub(crate) fn nearest_first(mut choices: Vec<(String, usize)>) -> Vec<String> {
    choices.sort_by_key(|(_, slips)| *slips);
    choices.into_iter().map(|(name, _)| name).collect()
}

/// How many slips lead from `wrong` to `right`: a letter too many, too few, wrong, or two
/// swapped. `usize::MAX` if there are too many for a typing mistake.
pub(crate) fn slips(wrong: &str, right: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (wrong.chars().collect(), right.chars().collect());
    let mut rows = vec![vec![0; b.len() + 1]; a.len() + 1];
    for i in 0..=a.len() {
        for j in 0..=b.len() {
            rows[i][j] = if i == 0 || j == 0 {
                i + j
            } else {
                let wrong_letter = rows[i - 1][j - 1] + usize::from(a[i - 1] != b[j - 1]);
                let swapped = if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                    rows[i - 2][j - 2] + 1
                } else {
                    usize::MAX
                };
                wrong_letter
                    .min(swapped)
                    .min(rows[i - 1][j] + 1)
                    .min(rows[i][j - 1] + 1)
            };
        }
    }
    let slips = rows[a.len()][b.len()];
    if slips <= (b.len() / 3).max(1) {
        slips
    } else {
        usize::MAX
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_few_slips_count_as_a_typing_mistake() {
        assert_eq!(slips("prot", "port"), 1, "swapped");
        assert_eq!(slips("databse", "database"), 1, "too few");
        assert_eq!(slips("urll", "url"), 1, "too many");
        assert_eq!(slips("poolsize", "pool_size"), 1);
        assert_eq!(slips("host", "port"), usize::MAX);
        assert_eq!(slips("", "url"), usize::MAX);
    }
}
