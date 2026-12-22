//! Decides which background tabs the Unix host may close to save memory.
//!
//! Chromium has no DevTools command to unload a tab and keep it in the strip,
//! so on Linux and macOS "reclaiming" a tab means closing it for good. That is
//! only safe for tabs nobody is using, so a tab is never offered for closing
//! while it is the most recently used one or has a DevTools client attached
//! (every page Playwright, Puppeteer or the MCP server is driving has one).

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tab {
    pub id: String,
    pub url: String,
    /// A DevTools client is connected to this tab.
    pub attached: bool,
}

#[derive(Debug)]
struct Seen {
    url: String,
    last_active: Instant,
}

/// Tracks when each tab was last in use.
#[derive(Debug, Default)]
pub struct TabReaper {
    seen: HashMap<String, Seen>,
}

impl TabReaper {
    /// Records the current tabs, most recently used first.
    pub fn observe(&mut self, tabs: &[Tab], now: Instant) {
        self.seen.retain(|id, _| tabs.iter().any(|t| &t.id == id));
        for (index, tab) in tabs.iter().enumerate() {
            let seen = self.seen.entry(tab.id.clone()).or_insert_with(|| Seen {
                url: tab.url.clone(),
                last_active: now,
            });
            if index == 0 || tab.attached || seen.url != tab.url {
                seen.last_active = now;
            }
            if seen.url != tab.url {
                seen.url.clone_from(&tab.url);
            }
        }
    }

    /// Ids of tabs that have been out of use for at least `idle_for`, longest first.
    pub fn idle_tabs(&self, tabs: &[Tab], idle_for: Duration, now: Instant) -> Vec<String> {
        let mut idle: Vec<(Instant, &str)> = tabs
            .iter()
            .skip(1)
            .filter(|tab| !tab.attached)
            .filter_map(|tab| Some((self.seen.get(&tab.id)?.last_active, tab.id.as_str())))
            .filter(|(last_active, _)| now.duration_since(*last_active) >= idle_for)
            .collect();
        idle.sort_unstable();
        idle.into_iter().map(|(_, id)| id.to_owned()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: Duration = Duration::from_secs(60);

    fn tab(id: &str, attached: bool) -> Tab {
        Tab {
            id: id.to_owned(),
            url: format!("https://{id}.example/"),
            attached,
        }
    }

    fn at(start: Instant, secs: u64) -> Instant {
        start + Duration::from_secs(secs)
    }

    #[test]
    fn tabs_with_a_client_attached_are_never_offered() {
        let start = Instant::now();
        let mut reaper = TabReaper::default();
        let tabs = [tab("front", false), tab("driven", true), tab("left", false)];
        for secs in (0..=600).step_by(5) {
            reaper.observe(&tabs, at(start, secs));
        }
        assert_eq!(reaper.idle_tabs(&tabs, LIMIT, at(start, 600)), ["left"]);
        assert_eq!(
            reaper.idle_tabs(&tabs, Duration::ZERO, at(start, 600)),
            ["left"]
        );
    }

    #[test]
    fn the_idle_clock_starts_when_use_ends_not_when_the_tab_opened() {
        let start = Instant::now();
        let mut reaper = TabReaper::default();
        let driven = [tab("front", false), tab("job", true)];
        reaper.observe(&driven, start);
        reaper.observe(&driven, at(start, 500));
        let released = [tab("front", false), tab("job", false)];
        reaper.observe(&released, at(start, 505));
        assert!(
            reaper
                .idle_tabs(&released, LIMIT, at(start, 555))
                .is_empty()
        );
        assert_eq!(reaper.idle_tabs(&released, LIMIT, at(start, 560)), ["job"]);
    }

    #[test]
    fn using_or_navigating_a_tab_resets_its_clock() {
        let start = Instant::now();
        let mut reaper = TabReaper::default();
        let (a, b) = (tab("a", false), tab("b", false));
        reaper.observe(&[a.clone(), b.clone()], start);
        // The user switches to b, then back to a.
        reaper.observe(&[b.clone(), a.clone()], at(start, 50));
        let mut order = [a, b];
        reaper.observe(&order, at(start, 55));
        assert!(reaper.idle_tabs(&order, LIMIT, at(start, 100)).is_empty());
        order[1].url = "https://b.example/next".to_owned();
        reaper.observe(&order, at(start, 105));
        assert!(reaper.idle_tabs(&order, LIMIT, at(start, 160)).is_empty());
        assert_eq!(reaper.idle_tabs(&order, LIMIT, at(start, 165)), ["b"]);
    }

    #[test]
    fn longest_idle_comes_first_and_closed_tabs_are_forgotten() {
        let start = Instant::now();
        let mut reaper = TabReaper::default();
        let (front, x, y) = (tab("front", false), tab("x", false), tab("y", false));
        reaper.observe(&[front.clone(), y.clone()], start);
        let all = [front.clone(), x, y];
        reaper.observe(&all, at(start, 30));
        assert_eq!(reaper.idle_tabs(&all, LIMIT, at(start, 100)), ["y", "x"]);
        reaper.observe(&[front], at(start, 105));
        assert_eq!(reaper.seen.len(), 1);
    }
}
