use super::*;
use std::collections::HashSet;

#[test]
fn catalog_filters_before_capping_and_requires_canonical_keys() {
    assert_eq!(autocomplete("").len(), 25);
    assert!(autocomplete(" OREGON ").iter().any(|t| t.key == "oregon"));
    assert!(autocomplete("texas").iter().any(|t| t.key == "texas"));
    assert!(autocomplete("no-such-team").is_empty());
    assert!(find_team("texas").is_some());
    assert!(find_team("Texas").is_none());
    assert!(find_team("teambuilder-custom-team").is_none());
    assert!(find_team("florida-am").is_none());
}

#[test]
fn catalog_keys_are_unique_and_discord_choices_round_trip() {
    let mut seen = HashSet::new();
    for team in TEAMS {
        assert!(seen.insert(team.key), "duplicate key: {}", team.key);
        assert!((1..=100).contains(&team.name.chars().count()));
        assert!((1..=100).contains(&team.key.len()));
        assert_eq!(find_team(team.key).map(|t| t.name), Some(team.name));
    }
}
