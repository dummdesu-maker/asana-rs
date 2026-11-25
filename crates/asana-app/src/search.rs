//! Ranking for the command palette.
//!
//! A small subsequence matcher: it scores matches so that prefix and word-start
//! hits rank above scattered ones. It is deliberately dependency-free and
//! deterministic, which keeps the palette testable; swapping in
//! `nucleo-matcher` later only changes `score`.

/// Scores `candidate` against `query`. `None` means "no match".
pub fn score(query: &str, candidate: &str) -> Option<u32> {
    let query = query.trim();
    if query.is_empty() {
        return Some(0);
    }

    let query_chars: Vec<char> = query.to_lowercase().chars().collect();
    let candidate_chars: Vec<char> = candidate.chars().collect();
    let lowered: Vec<char> = candidate.to_lowercase().chars().collect();
    if lowered.len() != candidate_chars.len() {
        // Non-ASCII case folding changed the length; fall back to a plain match.
        return score_ascii(&query_chars, &candidate.to_lowercase());
    }

    let mut score = 0u32;
    let mut candidate_index = 0usize;
    let mut previous_match: Option<usize> = None;

    for wanted in &query_chars {
        let mut found = None;
        while candidate_index < lowered.len() {
            let current = candidate_index;
            candidate_index += 1;
            if &lowered[current] == wanted {
                found = Some(current);
                break;
            }
        }
        let matched_at = found?;

        score += 10;
        if matched_at == 0 {
            score += 40; // match at the start of the title
        } else {
            let previous = lowered[matched_at - 1];
            if previous == ' ' || previous == '-' || previous == '_' || previous == '/' {
                score += 25; // word start
            }
        }
        if let Some(previous) = previous_match
            && matched_at == previous + 1
        {
            score += 15; // consecutive characters
        }
        previous_match = Some(matched_at);
    }

    // Prefer shorter candidates when the score ties.
    Some(score + (100u32.saturating_sub(candidate_chars.len() as u32)) / 10)
}

fn score_ascii(query: &[char], candidate: &str) -> Option<u32> {
    let mut score = 0u32;
    let mut rest = candidate;
    for wanted in query {
        let position = rest.find(*wanted)?;
        score += 10;
        if position == 0 {
            score += 40;
        }
        rest = &rest[position + wanted.len_utf8()..];
    }
    Some(score)
}

/// Indices of `candidates` that match `query`, best first.
pub fn rank<T: AsRef<str>>(query: &str, candidates: &[T]) -> Vec<usize> {
    let mut matches: Vec<(u32, usize)> = candidates
        .iter()
        .enumerate()
        .filter_map(|(index, candidate)| {
            score(query, candidate.as_ref()).map(|score| (score, index))
        })
        .collect();
    matches.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    matches.into_iter().map(|(_, index)| index).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn empty_query_matches_everything_in_order() {
        let candidates = names(&["Alpha", "Beta"]);
        assert_eq!(rank("", &candidates), vec![0, 1]);
    }

    #[test]
    fn subsequence_matches_are_accepted() {
        assert!(score("sht", "Ship it").is_some());
        assert!(score("zzz", "Ship it").is_none());
    }

    #[test]
    fn word_starts_outrank_scattered_matches() {
        let candidates = names(&["Fix the ship", "Ship it", "Unshipped"]);
        let ranked = rank("ship", &candidates);
        assert_eq!(ranked[0], 1, "the title that starts with the query wins");
        assert!(ranked.contains(&0));
    }

    #[test]
    fn shorter_candidates_win_ties() {
        let candidates = names(&["Task 1", "Task 1 with a much longer name"]);
        assert_eq!(rank("task 1", &candidates)[0], 0);
    }
}
