//! A breakpoint's hit condition: the second gate on a stop, after the condition.
//!
//! The forms are the ones VS Code's editor and vsdbg accept: a bare `N` (the Nth hit),
//! `== N`, `>= N`, `> N`, `< N`, `<= N`, and `% N` (every Nth). `= N` is read as `== N`,
//! since the two spellings are both in circulation and neither can mean anything else
//! here. The count a condition is tested against is the breakpoint's own, kept by
//! `breakpoints.rs`, and a hit counts only once the breakpoint's condition has passed,
//! which is how VS Code documents the two composing.
//!
//! A hit condition is parsed when the breakpoint is set, so a bad one is reported on the
//! breakpoint at once rather than when it first fails to stop.

use crate::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitCondition {
    Eq(u64),
    Ge(u64),
    Gt(u64),
    Lt(u64),
    Le(u64),
    /// Every Nth hit.
    Mod(u64),
}

impl HitCondition {
    pub fn parse(text: &str) -> Result<Self> {
        let refuse = || {
            Error::Message(format!(
                "'{text}' is not a hit condition this debugger supports: expected N, == N, >= N, > N, < N, <= N or % N, with N a whole number"
            ))
        };
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(Error::Message("the hit condition is empty".into()));
        }
        // The operator is whatever precedes the first digit; ordering matters only in
        // that `==` and `>=`/`<=` are tried before their one-character prefixes.
        let (op, number) = ["==", ">=", "<=", "=", ">", "<", "%"]
            .iter()
            .find_map(|op| trimmed.strip_prefix(op).map(|rest| (*op, rest)))
            .unwrap_or(("==", trimmed));
        let number = number.trim();
        if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
            return Err(refuse());
        }
        let n: u64 = number.parse().map_err(|_| refuse())?;
        Ok(match op {
            "==" | "=" => HitCondition::Eq(n),
            ">=" => HitCondition::Ge(n),
            ">" => HitCondition::Gt(n),
            "<" => HitCondition::Lt(n),
            "<=" => HitCondition::Le(n),
            "%" => {
                if n == 0 {
                    return Err(Error::Message(format!("'{text}': a hit condition cannot be a multiple of zero")));
                }
                HitCondition::Mod(n)
            }
            _ => unreachable!(),
        })
    }

    /// Whether the breakpoint stops on its `hits`th hit (counted from 1).
    pub fn holds(self, hits: u64) -> bool {
        match self {
            HitCondition::Eq(n) => hits == n,
            HitCondition::Ge(n) => hits >= n,
            HitCondition::Gt(n) => hits > n,
            HitCondition::Lt(n) => hits < n,
            HitCondition::Le(n) => hits <= n,
            HitCondition::Mod(n) => hits % n == 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::HitCondition;

    fn stops(text: &str, upto: u64) -> Vec<u64> {
        let condition = HitCondition::parse(text).unwrap();
        (1..=upto).filter(|&hit| condition.holds(hit)).collect()
    }

    #[test]
    fn every_form_is_read_and_tested_against_the_count() {
        assert_eq!(stops("3", 6), vec![3]);
        assert_eq!(stops("== 3", 6), vec![3]);
        assert_eq!(stops("=3", 6), vec![3]);
        assert_eq!(stops(">= 3", 6), vec![3, 4, 5, 6]);
        assert_eq!(stops("> 3", 6), vec![4, 5, 6]);
        assert_eq!(stops("< 3", 6), vec![1, 2]);
        assert_eq!(stops("<= 3", 6), vec![1, 2, 3]);
        assert_eq!(stops("% 2", 6), vec![2, 4, 6]);
        assert_eq!(stops("  %3  ", 7), vec![3, 6]);
        assert_eq!(stops("0", 3), Vec::<u64>::new());
    }

    #[test]
    fn what_is_not_a_hit_condition_is_refused_by_name() {
        let err = |t: &str| HitCondition::parse(t).unwrap_err().to_string();
        assert!(err("").contains("empty"));
        assert!(err("i == 3").contains("not a hit condition"));
        assert!(err("3 == ").contains("not a hit condition"));
        assert!(err("-1").contains("not a hit condition"));
        assert!(err("!= 2").contains("not a hit condition"));
        assert!(err("3.5").contains("not a hit condition"));
        assert!(err("% 0").contains("multiple of zero"));
        assert!(err("99999999999999999999999").contains("not a hit condition"));
    }
}
